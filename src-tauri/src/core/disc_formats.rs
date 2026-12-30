use regex::Regex;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Standard 12-byte CD sync pattern
const CD_SYNC: [u8; 12] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
];

/// Build ECM EDC lookup table (identical polynomial to Neill Corlett's unecm.c)
struct EcmTables {
    ecc_f: [u8; 256],
    ecc_b: [u8; 256],
    edc: [u32; 256],
}

fn ecm_tables() -> &'static EcmTables {
    use once_cell::sync::Lazy;
    static TABLES: Lazy<EcmTables> = Lazy::new(|| {
        let mut ecc_f = [0u8; 256];
        let mut ecc_b = [0u8; 256];
        let mut edc = [0u32; 256];
        for i in 0..256u32 {
            let j = (i << 1) ^ if (i & 0x80) != 0 { 0x11D } else { 0 };
            ecc_f[i as usize] = j as u8;
            ecc_b[(i ^ j) as usize] = i as u8;
            let mut e = i;
            for _ in 0..8 {
                e = (e >> 1) ^ if (e & 1) != 0 { 0xD801_8001 } else { 0 };
            }
            edc[i as usize] = e;
        }
        EcmTables { ecc_f, ecc_b, edc }
    });
    &TABLES
}

pub fn edc_compute(mut edc: u32, src: &[u8]) -> u32 {
    let lut = &ecm_tables().edc;
    for &b in src {
        edc = (edc >> 8) ^ lut[((edc ^ b as u32) & 0xFF) as usize];
    }
    edc
}

fn ecc_write_block(
    src: &[u8],
    major_count: usize,
    minor_count: usize,
    major_mult: usize,
    minor_inc: usize,
    dest: &mut [u8],
) {
    let t = ecm_tables();
    let size = major_count * minor_count;
    for major in 0..major_count {
        let mut index = (major >> 1) * major_mult + (major & 1);
        let mut ecc_a = 0u8;
        let mut ecc_b = 0u8;
        for _ in 0..minor_count {
            let temp = src[index];
            index += minor_inc;
            if index >= size {
                index -= size;
            }
            ecc_a ^= temp;
            ecc_b ^= temp;
            ecc_a = t.ecc_f[ecc_a as usize];
        }
        ecc_a = t.ecc_b[(t.ecc_f[ecc_a as usize] ^ ecc_b) as usize];
        dest[major] = ecc_a;
        dest[major + major_count] = ecc_a ^ ecc_b;
    }
}

fn ecc_write_sector(sector: &mut [u8; 2352], zero_header: bool) {
    let saved = [sector[12], sector[13], sector[14], sector[15]];
    if zero_header {
        sector[12..16].fill(0);
    }
    // P-parity: 86, 24, 2, 86 -> offset 2076 (len 172)
    let mut p_out = [0u8; 172];
    ecc_write_block(&sector[12..], 86, 24, 2, 86, &mut p_out);
    sector[2076..2248].copy_from_slice(&p_out);
    // Q-parity: 52, 43, 86, 88 -> offset 2248 (len 104)
    let mut q_out = [0u8; 104];
    ecc_write_block(&sector[12..], 52, 43, 86, 88, &mut q_out);
    sector[2248..2352].copy_from_slice(&q_out);
    if zero_header {
        sector[12..16].copy_from_slice(&saved);
    }
}

fn reconstruct_ecm_sector(sector: &mut [u8; 2352], typ: u8) {
    sector[0..12].copy_from_slice(&CD_SYNC);
    match typ {
        1 => {
            sector[15] = 0x01;
            sector[2068..2076].fill(0);
            let e = edc_compute(0, &sector[0..2064]);
            sector[2064..2068].copy_from_slice(&e.to_le_bytes());
            ecc_write_sector(sector, false);
        }
        2 => {
            // Mode 2 Form 1: 2336 bytes (from offset 16)
            sector[12..16].fill(0);
            sector[15] = 0x02;
            let e = edc_compute(0, &sector[16..2072]);
            sector[2072..2076].copy_from_slice(&e.to_le_bytes());
            ecc_write_sector(sector, true);
        }
        3 => {
            // Mode 2 Form 2: 2336 bytes (from offset 16)
            let e = edc_compute(0, &sector[16..2348]);
            sector[2348..2352].copy_from_slice(&e.to_le_bytes());
        }
        _ => {}
    }
}

fn read_ecm_header(r: &mut impl Read) -> Result<(u8, u64), String> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b).map_err(|e| format!("ECM 读取头失败: {e}"))?;
    let c = b[0];
    let typ = c & 3;
    let mut num = ((c >> 2) & 0x1F) as u64;
    let mut bits = 5u32;
    let mut cur = c;
    while (cur & 0x80) != 0 {
        r.read_exact(&mut b).map_err(|e| format!("ECM 读取计数失败: {e}"))?;
        cur = b[0];
        if bits >= 64 {
            return Err("ECM 计数器溢出，文件可能已损坏。".to_string());
        }
        num |= ((cur & 0x7F) as u64) << bits;
        bits += 7;
    }
    Ok((typ, num))
}

/// Pure-Rust in-memory ECM prefix decoder for instant zero-disk platform probing.
pub fn probe_ecm_prefix(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut reader = BufReader::with_capacity(64 * 1024, File::open(path).map_err(|e| e.to_string())?);
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(|e| format!("读取 ECM 魔数失败: {e}"))?;
    if &magic != b"ECM\0" {
        return Err("不是有效的 ECM 压缩镜像。".to_string());
    }
    let mut out = Vec::with_capacity(max_bytes.min(512 * 1024));
    let mut sector = [0u8; 2352];
    while out.len() < max_bytes {
        let (typ, mut num) = read_ecm_header(&mut reader)?;
        if typ == 0 && num == 0xFFFF_FFFF {
            break;
        }
        num += 1;
        if typ == 0 {
            let need = (num as usize).min(max_bytes - out.len());
            let mut buf = vec![0u8; need];
            reader.read_exact(&mut buf).map_err(|e| format!("ECM 解包数据段失败: {e}"))?;
            out.extend_from_slice(&buf);
            if (need as u64) < num {
                break;
            }
        } else {
            for _ in 0..num {
                sector.fill(0);
                match typ {
                    1 => {
                        reader.read_exact(&mut sector[12..15]).map_err(|e| e.to_string())?;
                        reader.read_exact(&mut sector[16..2064]).map_err(|e| e.to_string())?;
                        reconstruct_ecm_sector(&mut sector, 1);
                        out.extend_from_slice(&sector);
                    }
                    2 => {
                        reader.read_exact(&mut sector[20..2072]).map_err(|e| e.to_string())?;
                        let sub = [sector[20], sector[21], sector[22], sector[23]];
                        sector[16..20].copy_from_slice(&sub);
                        reconstruct_ecm_sector(&mut sector, 2);
                        out.extend_from_slice(&sector[16..2352]);
                    }
                    3 => {
                        reader.read_exact(&mut sector[20..2348]).map_err(|e| e.to_string())?;
                        let sub = [sector[20], sector[21], sector[22], sector[23]];
                        sector[16..20].copy_from_slice(&sub);
                        reconstruct_ecm_sector(&mut sector, 3);
                        out.extend_from_slice(&sector[16..2352]);
                    }
                    _ => return Err(format!("未知 ECM 扇区类型: {typ}")),
                }
                if out.len() >= max_bytes {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// Full streaming unECM decoder with EDC verification, progress callback and cancellation.
pub fn decompress_ecm<F>(
    src: &Path,
    dst: &Path,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<u64, String>
where
    F: FnMut(f32),
{
    let total_in = fs::metadata(src).map_err(|e| format!("无法读取 ECM 大小: {e}"))?.len().max(1);
    let mut reader = BufReader::with_capacity(2 * 1024 * 1024, File::open(src).map_err(|e| e.to_string())?);
    let mut writer = BufWriter::with_capacity(2 * 1024 * 1024, File::create(dst).map_err(|e| e.to_string())?);

    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(|e| format!("读取 ECM 魔数失败: {e}"))?;
    if &magic != b"ECM\0" {
        return Err("不是有效的 ECM 压缩镜像（缺少 ECM\\0 魔数）。".to_string());
    }

    let mut out_edc = 0u32;
    let mut written = 0u64;
    let mut sector = [0u8; 2352];
    let mut copy_buf = vec![0u8; 256 * 1024];
    let mut last_pct = -1i32;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消 ECM 解包".to_string());
        }
        let (typ, mut num) = read_ecm_header(&mut reader)?;
        if typ == 0 && num == 0xFFFF_FFFF {
            break;
        }
        num += 1;

        if typ == 0 {
            let mut rem = num;
            while rem > 0 {
                if cancel.load(Ordering::Relaxed) {
                    return Err("已取消 ECM 解包".to_string());
                }
                let chunk = (rem as usize).min(copy_buf.len());
                reader.read_exact(&mut copy_buf[..chunk]).map_err(|e| format!("ECM 读取原样数据失败: {e}"))?;
                writer.write_all(&copy_buf[..chunk]).map_err(|e| format!("写入解包文件失败: {e}"))?;
                out_edc = edc_compute(out_edc, &copy_buf[..chunk]);
                written += chunk as u64;
                rem -= chunk as u64;
            }
        } else {
            for _ in 0..num {
                sector.fill(0);
                let slice: &[u8] = match typ {
                    1 => {
                        reader.read_exact(&mut sector[12..15]).map_err(|e| e.to_string())?;
                        reader.read_exact(&mut sector[16..2064]).map_err(|e| e.to_string())?;
                        reconstruct_ecm_sector(&mut sector, 1);
                        &sector[..2352]
                    }
                    2 => {
                        reader.read_exact(&mut sector[20..2072]).map_err(|e| e.to_string())?;
                        let sub = [sector[20], sector[21], sector[22], sector[23]];
                        sector[16..20].copy_from_slice(&sub);
                        reconstruct_ecm_sector(&mut sector, 2);
                        &sector[16..2352]
                    }
                    3 => {
                        reader.read_exact(&mut sector[20..2348]).map_err(|e| e.to_string())?;
                        let sub = [sector[20], sector[21], sector[22], sector[23]];
                        sector[16..20].copy_from_slice(&sub);
                        reconstruct_ecm_sector(&mut sector, 3);
                        &sector[16..2352]
                    }
                    _ => return Err(format!("未知 ECM 扇区类型: {typ}")),
                };
                writer.write_all(slice).map_err(|e| format!("写入解包文件失败: {e}"))?;
                out_edc = edc_compute(out_edc, slice);
                written += slice.len() as u64;
            }
        }

        if let Ok(pos) = reader.stream_position() {
            let pct = ((pos as f64 / total_in as f64) * 100.0).min(99.0) as i32;
            if pct != last_pct {
                last_pct = pct;
                on_progress(pct as f32);
            }
        }
    }

    let mut expected_bytes = [0u8; 4];
    reader.read_exact(&mut expected_bytes).map_err(|e| format!("读取 ECM 尾部校验和失败: {e}"))?;
    let expected_edc = u32::from_le_bytes(expected_bytes);
    if expected_edc != out_edc {
        return Err(format!(
            "ECM 解包 EDC 校验失败（期望 {:08X}，实际 {:08X}），源文件可能已损坏。",
            expected_edc, out_edc
        ));
    }

    writer.flush().map_err(|e| e.to_string())?;
    on_progress(100.0);
    Ok(written)
}

/// Simple streaming encoder used exclusively by unit tests to verify ECM round-trip fidelity.
#[cfg(test)]
pub fn encode_ecm_raw_only(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + 16);
    out.extend_from_slice(b"ECM\0");
    if !src.is_empty() {
        let mut n = (src.len() - 1) as u64;
        let mut first = ((n & 0x1F) << 2) as u8;
        n >>= 5;
        if n > 0 {
            first |= 0x80;
        }
        out.push(first);
        while n > 0 {
            let mut b = (n & 0x7F) as u8;
            n >>= 7;
            if n > 0 {
                b |= 0x80;
            }
            out.push(b);
        }
        out.extend_from_slice(src);
    }
    // End marker: typ=0, num=0xFFFFFFFF
    let mut n = 0xFFFF_FFFFu64;
    let mut first = ((n & 0x1F) << 2) as u8;
    n >>= 5;
    if n > 0 {
        first |= 0x80;
    }
    out.push(first);
    while n > 0 {
        let mut b = (n & 0x7F) as u8;
        n >>= 7;
        if n > 0 {
            b |= 0x80;
        }
        out.push(b);
    }
    let edc = edc_compute(0, src);
    out.extend_from_slice(&edc.to_le_bytes());
    out
}

/// Strip 96-byte subchannel data from Alcohol 120% 2448-byte MDF sectors to standard 2352-byte BIN.
pub fn strip_mdf_2448_to_2352<F>(
    src: &Path,
    dst: &Path,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<u64, String>
where
    F: FnMut(f32),
{
    let total_size = fs::metadata(src).map_err(|e| e.to_string())?.len();
    if total_size == 0 || total_size % 2448 != 0 {
        return Err("不是标准 2448 字节扇区的 MDF 文件。".to_string());
    }
    let sectors = total_size / 2448;
    let mut reader = BufReader::with_capacity(4 * 1024 * 1024, File::open(src).map_err(|e| e.to_string())?);
    let mut writer = BufWriter::with_capacity(4 * 1024 * 1024, File::create(dst).map_err(|e| e.to_string())?);
    let batch_sectors = 512usize;
    let mut in_buf = vec![0u8; batch_sectors * 2448];
    let mut out_buf = vec![0u8; batch_sectors * 2352];
    let mut done = 0u64;
    let mut last_pct = -1i32;

    while done < sectors {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消 MDF 子通道剥离".to_string());
        }
        let n = (sectors - done).min(batch_sectors as u64) as usize;
        reader
            .read_exact(&mut in_buf[..n * 2448])
            .map_err(|e| format!("读取 MDF 扇区失败: {e}"))?;
        for i in 0..n {
            out_buf[i * 2352..(i + 1) * 2352]
                .copy_from_slice(&in_buf[i * 2448..i * 2448 + 2352]);
        }
        writer
            .write_all(&out_buf[..n * 2352])
            .map_err(|e| format!("写入 BIN 扇区失败: {e}"))?;
        done += n as u64;
        let pct = ((done as f64 / sectors as f64) * 100.0).min(99.0) as i32;
        if pct != last_pct {
            last_pct = pct;
            on_progress(pct as f32);
        }
    }
    writer.flush().map_err(|e| e.to_string())?;
    on_progress(100.0);
    Ok(sectors * 2352)
}

#[derive(Debug, Clone)]
pub struct NrgLayout {
    pub data_offset: u64,
    pub data_length: u64,
    pub sector_size: u32,
}

/// Inspect Nero NRG footer (`NER5` / `NERO`) or classic 300KB DAO header.
pub fn parse_nrg_layout(path: &Path) -> Result<NrgLayout, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < 16 {
        return Err("NRG 文件过小。".to_string());
    }

    // Try NER5 (v2): last 12 bytes = "NER5" + u64 BE footer offset
    let mut footer_offset: Option<u64> = None;
    let mut tail12 = [0u8; 12];
    f.seek(SeekFrom::End(-12)).map_err(|e| e.to_string())?;
    f.read_exact(&mut tail12).map_err(|e| e.to_string())?;
    if &tail12[0..4] == b"NER5" {
        let off = u64::from_be_bytes(tail12[4..12].try_into().unwrap());
        if off < len {
            footer_offset = Some(off);
        }
    } else if &tail12[4..8] == b"NERO" {
        let off = u32::from_be_bytes(tail12[8..12].try_into().unwrap()) as u64;
        if off < len {
            footer_offset = Some(off);
        }
    }

    if let Some(off) = footer_offset {
        f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        let mut cursor = off;
        while cursor + 8 <= len {
            let mut hdr = [0u8; 8];
            if f.read_exact(&mut hdr).is_err() {
                break;
            }
            let chunk_id = &hdr[0..4];
            let chunk_len = u32::from_be_bytes(hdr[4..8].try_into().unwrap()) as u64;
            cursor += 8;
            if chunk_id == b"END!" || chunk_len == 0 || cursor + chunk_len > len {
                break;
            }
            let mut data = vec![0u8; chunk_len as usize];
            if f.read_exact(&mut data).is_err() {
                break;
            }
            cursor += chunk_len;

            // DAOX (v2 track table): 22-byte header, then 42-byte entries
            if chunk_id == b"DAOX" && data.len() >= 22 + 42 {
                let entry = &data[22..22 + 42];
                let sector_size = u16::from_be_bytes(entry[12..14].try_into().unwrap()) as u32;
                let mode = entry[14];
                let start = u64::from_be_bytes(entry[26..34].try_into().unwrap());
                let end = u64::from_be_bytes(entry[34..42].try_into().unwrap());
                let valid_ss = if sector_size == 2048 || sector_size == 2352 || sector_size == 2336 {
                    sector_size
                } else if mode == 0x03 || mode == 0x06 {
                    2352
                } else {
                    2048
                };
                if end > start && end <= len {
                    return Ok(NrgLayout {
                        data_offset: start,
                        data_length: end - start,
                        sector_size: valid_ss,
                    });
                }
            }
            // DAOI (v1 track table): 22-byte header, then 30-byte entries
            if chunk_id == b"DAOI" && data.len() >= 22 + 30 {
                let entry = &data[22..22 + 30];
                let sector_size = u16::from_be_bytes(entry[12..14].try_into().unwrap()) as u32;
                let start = u32::from_be_bytes(entry[22..26].try_into().unwrap()) as u64;
                let end = u32::from_be_bytes(entry[26..30].try_into().unwrap()) as u64;
                let valid_ss = if sector_size == 2048 || sector_size == 2352 || sector_size == 2336 {
                    sector_size
                } else {
                    2048
                };
                if end > start && end <= len {
                    return Ok(NrgLayout {
                        data_offset: start,
                        data_length: end - start,
                        sector_size: valid_ss,
                    });
                }
            }
            // ETN2 (v2 track list): 32-byte entries
            if chunk_id == b"ETN2" && data.len() >= 32 {
                let start = u64::from_be_bytes(data[0..8].try_into().unwrap());
                let size = u64::from_be_bytes(data[8..16].try_into().unwrap());
                let mode = u32::from_be_bytes(data[16..20].try_into().unwrap());
                let ss = if mode == 0x03 || mode == 0x06 { 2352 } else { 2048 };
                if size > 0 && start + size <= len {
                    return Ok(NrgLayout {
                        data_offset: start,
                        data_length: size,
                        sector_size: ss,
                    });
                }
            }
            // ETNF (v1 track list): 20-byte entries
            if chunk_id == b"ETNF" && data.len() >= 20 {
                let start = u32::from_be_bytes(data[0..4].try_into().unwrap()) as u64;
                let size = u32::from_be_bytes(data[4..8].try_into().unwrap()) as u64;
                let mode = u32::from_be_bytes(data[8..12].try_into().unwrap());
                let ss = if mode == 0x03 || mode == 0x06 { 2352 } else { 2048 };
                if size > 0 && start + size <= len {
                    return Ok(NrgLayout {
                        data_offset: start,
                        data_length: size,
                        sector_size: ss,
                    });
                }
            }
        }
    }

    // Fallback: classic Nero DAO 300KB (307200 bytes) header
    const DAO_HEADER: u64 = 307_200;
    if len > DAO_HEADER + 17 * 2048 {
        let mut pvd = [0u8; 6];
        f.seek(SeekFrom::Start(DAO_HEADER + 16 * 2048)).ok();
        if f.read_exact(&mut pvd).is_ok() && &pvd[1..6] == b"CD001" {
            return Ok(NrgLayout {
                data_offset: DAO_HEADER,
                data_length: len - DAO_HEADER,
                sector_size: 2048,
            });
        }
        f.seek(SeekFrom::Start(DAO_HEADER + 16 * 2352 + 24)).ok();
        if f.read_exact(&mut pvd).is_ok() && &pvd[1..6] == b"CD001" {
            return Ok(NrgLayout {
                data_offset: DAO_HEADER,
                data_length: len - DAO_HEADER,
                sector_size: 2352,
            });
        }
    }

    Err("未能识别该 NRG 镜像的轨道偏移，文件可能为不支持的多区段格式或已损坏。".to_string())
}

pub fn extract_nrg<F>(
    src: &Path,
    dst: &Path,
    mut on_progress: F,
    cancel: &AtomicBool,
) -> Result<NrgLayout, String>
where
    F: FnMut(f32),
{
    let layout = parse_nrg_layout(src)?;
    let mut reader = File::open(src).map_err(|e| e.to_string())?;
    reader.seek(SeekFrom::Start(layout.data_offset)).map_err(|e| e.to_string())?;
    let mut writer = BufWriter::with_capacity(4 * 1024 * 1024, File::create(dst).map_err(|e| e.to_string())?);
    let mut buf = vec![0u8; 2 * 1024 * 1024];
    let mut rem = layout.data_length;
    let total = layout.data_length.max(1);
    let mut last_pct = -1i32;

    while rem > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消 NRG 提取".to_string());
        }
        let n = (rem as usize).min(buf.len());
        reader.read_exact(&mut buf[..n]).map_err(|e| format!("读取 NRG 数据轨失败: {e}"))?;
        writer.write_all(&buf[..n]).map_err(|e| format!("写入提取镜像失败: {e}"))?;
        rem -= n as u64;
        let pct = (((total - rem) as f64 / total as f64) * 100.0).min(99.0) as i32;
        if pct != last_pct {
            last_pct = pct;
            on_progress(pct as f32);
        }
    }
    writer.flush().map_err(|e| e.to_string())?;
    on_progress(100.0);
    Ok(layout)
}

fn lba_to_msf(lba: i64) -> String {
    let lba = lba.max(0);
    let frames = lba % 75;
    let total_secs = lba / 75;
    let secs = total_secs % 60;
    let mins = total_secs / 60;
    format!("{mins:02}:{secs:02}:{frames:02}")
}

/// Convert CloneCD `.ccd` descriptor to a standard `.cue` referencing `img_file_name`.
pub fn ccd_to_cue(
    ccd_path: &Path,
    img_file_name: &str,
    data_mode: &str,
    out_cue_path: &Path,
) -> Result<(), String> {
    let text = fs::read_to_string(ccd_path)
        .or_else(|_| {
            let bytes = fs::read(ccd_path)?;
            Ok::<String, std::io::Error>(String::from_utf8_lossy(&bytes).into_owned())
        })
        .map_err(|e| format!("读取 CCD 文件失败: {e}"))?;

    struct Entry {
        point: Option<u32>,
        control: u32,
        plba: Option<i64>,
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut in_entry = false;
    let mut cur = Entry {
        point: None,
        control: 0x04,
        plba: None,
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            if in_entry {
                entries.push(cur);
                cur = Entry {
                    point: None,
                    control: 0x04,
                    plba: None,
                };
            }
            let sec = line[1..line.len() - 1].to_ascii_lowercase();
            in_entry = sec.starts_with("entry ");
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "point" => {
                    let parsed = if let Some(h) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
                        u32::from_str_radix(h, 16).ok()
                    } else {
                        val.parse::<u32>().ok()
                    };
                    cur.point = parsed;
                }
                "control" => {
                    let parsed = if let Some(h) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
                        u32::from_str_radix(h, 16).ok()
                    } else {
                        val.parse::<u32>().ok()
                    };
                    if let Some(c) = parsed {
                        cur.control = c;
                    }
                }
                "plba" => {
                    cur.plba = val.parse::<i64>().ok();
                }
                _ => {}
            }
        }
    }
    if in_entry {
        entries.push(cur);
    }

    let mut tracks: Vec<(u32, bool, i64)> = Vec::new();
    for e in entries {
        if let (Some(pt), Some(plba)) = (e.point, e.plba) {
            // Valid CD track numbers in CCD Point field: 1..=99 (0x01..=0x63)
            if (1..=99).contains(&pt) {
                let is_data = (e.control & 0x04) != 0;
                tracks.push((pt, is_data, plba));
            }
        }
    }
    tracks.sort_by_key(|t| t.0);

    let mut cue = format!("FILE \"{img_file_name}\" BINARY\r\n");
    if tracks.is_empty() {
        cue.push_str(&format!("  TRACK 01 {data_mode}\r\n    INDEX 01 00:00:00\r\n"));
    } else {
        for (idx, (num, is_data, plba)) in tracks.iter().enumerate() {
            let mode = if *is_data { data_mode } else { "AUDIO" };
            let start_lba = if idx == 0 { 0 } else { *plba };
            cue.push_str(&format!("  TRACK {num:02} {mode}\r\n"));
            if idx > 0 && *plba >= 150 && !*is_data {
                cue.push_str(&format!("    INDEX 00 {}\r\n", lba_to_msf(*plba - 150)));
            }
            cue.push_str(&format!("    INDEX 01 {}\r\n", lba_to_msf(start_lba)));
        }
    }

    fs::write(out_cue_path, cue.as_bytes()).map_err(|e| format!("写入临时 CUE 失败: {e}"))?;
    Ok(())
}

/// Write a single-track ASCII `.cue` pointing at `data_file_name`.
pub fn write_single_track_cue(
    data_file_name: &str,
    sector_mode: &str,
    out_cue_path: &Path,
) -> Result<(), String> {
    let cue = format!(
        "FILE \"{data_file_name}\" BINARY\r\n  TRACK 01 {sector_mode}\r\n    INDEX 01 00:00:00\r\n"
    );
    fs::write(out_cue_path, cue.as_bytes()).map_err(|e| format!("写入临时 CUE 失败: {e}"))
}

/// Parse all track files referenced by `FILE "..."` directives in a CUE sheet.
pub fn parse_cue_referenced_files(cue_path: &Path) -> Vec<PathBuf> {
    let re = Regex::new(r#"(?i)^\s*FILE\s+(?:"([^"]+)"|(\S+))"#).unwrap();
    let dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    let content = fs::read(cue_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut files = Vec::new();
    for line in content.lines() {
        if let Some(cap) = re.captures(line) {
            let rel = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str()).unwrap_or("");
            if !rel.is_empty() {
                let p = Path::new(rel);
                let resolved = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    dir.join(p)
                };
                if !files.contains(&resolved) {
                    files.push(resolved);
                }
            }
        }
    }
    files
}

/// Parse companion files belonging to a CloneCD `.ccd` / `.img` / `.sub` set.
pub fn find_ccd_companions(path: &Path) -> Vec<PathBuf> {
    let stem = match path.file_stem() {
        Some(s) => s,
        None => return Vec::new(),
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    for ext in ["ccd", "img", "sub", "CCD", "IMG", "SUB"] {
        let cand = dir.join(format!("{}.{ext}", stem.to_string_lossy()));
        if cand.is_file() && cand != path && !out.iter().any(|x: &PathBuf| x.to_string_lossy().eq_ignore_ascii_case(&cand.to_string_lossy())) {
            out.push(cand);
        }
    }
    out
}

/// Find companion `.mds` / `.mdf` file in the same directory.
pub fn find_mds_companions(path: &Path) -> Vec<PathBuf> {
    let stem = match path.file_stem() {
        Some(s) => s,
        None => return Vec::new(),
    };
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut out = Vec::new();
    for ext in ["mds", "mdf", "MDS", "MDF"] {
        let cand = dir.join(format!("{}.{ext}", stem.to_string_lossy()));
        if cand.is_file() && cand != path && !out.iter().any(|x: &PathBuf| x.to_string_lossy().eq_ignore_ascii_case(&cand.to_string_lossy())) {
            out.push(cand);
        }
    }
    out
}

/// Detect whether a path string contains non-ASCII characters (for chdman 0.289 ANSI open bug).
pub fn has_non_ascii(path: &Path) -> bool {
    path.to_string_lossy().chars().any(|c| !c.is_ascii())
}

/// Create a hardlink (zero disk copy) or fallback copy of a data file at an ASCII temp path.
pub fn alias_or_copy_ascii(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        fs::remove_file(dst).ok();
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| format!("无法创建临时 ASCII 别名: {e}"))?;
    Ok(())
}

/// Rewrite a multi-file CUE into an ASCII-safe CUE inside `work_dir` using zero-copy hardlinks.
pub fn make_ascii_cue_in_dir(cue_path: &Path, work_dir: &Path) -> Result<PathBuf, String> {
    let re = Regex::new(r#"(?i)^(\s*FILE\s+)(?:"([^"]+)"|(\S+))(.*)$"#).unwrap();
    let src_dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    let content = fs::read(cue_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("读取 CUE 失败: {e}"))?;
    let mut new_lines = Vec::new();
    let mut track_idx = 0usize;
    let mut linked_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    for line in content.lines() {
        if let Some(cap) = re.captures(line) {
            let prefix = cap.get(1).unwrap().as_str();
            let rel = cap.get(2).or_else(|| cap.get(3)).map(|m| m.as_str()).unwrap_or("");
            let suffix = cap.get(4).unwrap().as_str();
            let src_file = if Path::new(rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                src_dir.join(rel)
            };
            if !src_file.is_file() {
                return Err(format!("CUE 引用的音轨文件不存在: {}", src_file.display()));
            }
            let key = src_file.to_string_lossy().to_lowercase();
            let ascii_name = if let Some(existing) = linked_map.get(&key) {
                existing.clone()
            } else {
                track_idx += 1;
                let ext = src_file.extension().and_then(|e| e.to_str()).unwrap_or("bin").to_ascii_lowercase();
                let name = format!("track_{track_idx:02}.{ext}");
                let dst = work_dir.join(&name);
                alias_or_copy_ascii(&src_file, &dst)?;
                linked_map.insert(key, name.clone());
                name
            };
            new_lines.push(format!("{prefix}\"{ascii_name}\"{suffix}"));
        } else {
            new_lines.push(line.to_string());
        }
    }
    let out_cue = work_dir.join("input_disc.cue");
    fs::write(&out_cue, new_lines.join("\r\n").as_bytes())
        .map_err(|e| format!("写入 ASCII 临时 CUE 失败: {e}"))?;
    Ok(out_cue)
}

/// Create a zero-copy NTFS directory junction at an ASCII path (no admin rights needed on Windows,
/// works across volumes and with non-ASCII target paths).
pub fn create_dir_junction_ascii(src_dir: &Path, dst_junction: &Path) -> Result<(), String> {
    if !src_dir.is_dir() {
        return Err(format!("源文件夹不存在: {}", src_dir.display()));
    }
    if let Some(parent) = dst_junction.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建临时父目录失败: {e}"))?;
    }
    remove_dir_junction_safe(dst_junction);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("cmd.exe")
            .args([
                "/C",
                "mklink",
                "/J",
                &dst_junction.to_string_lossy(),
                &src_dir.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("创建目录联接失败: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return Err(format!(
                "创建目录联接失败 ({})",
                if !err.is_empty() { err } else { msg }
            ));
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        std::os::unix::fs::symlink(src_dir, dst_junction)
            .map_err(|e| format!("创建目录符号链接失败: {e}"))
    }
}

/// Safely remove only the junction/symlink reparse point itself without touching the target directory's files.
pub fn remove_dir_junction_safe(junction: &Path) {
    if let Ok(meta) = fs::symlink_metadata(junction) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            // `fs::remove_dir` calls RemoveDirectoryW on Windows, which strictly unlinks a junction
            // without recursing into its target contents.
            let _ = fs::remove_dir(junction);
        }
    }
}
