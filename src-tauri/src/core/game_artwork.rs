use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const SECTOR_SIZE: u64 = 2048;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameArtworkInfo {
    pub path: String,
    pub container: String, // "iso" | "pbp"
    pub title: Option<String>,
    pub disc_id: Option<String>,
    pub icon_base64: Option<String>,
    pub background_base64: Option<String>,
    pub has_animation: bool,
}

#[derive(Debug, Clone)]
struct IsoEntry {
    record_offset: u64,
    data_offset: u64,
    length: u32,
    name: String,
    is_dir: bool,
    raw: Vec<u8>,
}

struct ParsedIso {
    pvd_offset: u64,
    game_dir: IsoEntry,
    entries: Vec<IsoEntry>,
}

fn read_exact_at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>, String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if offset > file_len || (len as u64) > file_len - offset {
        return Err("文件长度或资源偏移无效。".to_string());
    }
    let mut buf = vec![0u8; len];
    file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

fn parse_pbp_offsets(file: &mut File) -> Result<[u64; 9], String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    let header = read_exact_at(file, 0, 40)?;
    if &header[0..4] != b"\0PBP" {
        return Err("不是有效的 EBOOT.PBP 文件。".to_string());
    }
    let mut offsets = [0u64; 9];
    offsets[8] = file_len;
    for i in 0..8 {
        offsets[i] = u32::from_le_bytes(header[8 + i * 4..12 + i * 4].try_into().unwrap()) as u64;
    }
    if offsets[0] < 40 || (1..=8).any(|i| offsets[i] < offsets[i - 1]) {
        return Err("PBP 资源偏移表无效或已损坏。".to_string());
    }
    Ok(offsets)
}

fn read_resource(file: &mut File, offset: u64, size: u64) -> Result<Option<Vec<u8>>, String> {
    if size == 0 {
        return Ok(None);
    }
    if size > 16 * 1024 * 1024 {
        return Err("图片资源异常大（超过 16 MB），已停止读取。".to_string());
    }
    Ok(Some(read_exact_at(file, offset, size as usize)?))
}

fn parse_iso_record(data: &[u8], start: usize, abs_offset: u64) -> Result<IsoEntry, String> {
    if start + 34 > data.len() {
        return Err("ISO 目录记录越界。".to_string());
    }
    let length = data[start] as usize;
    let name_len = data[start + 32] as usize;
    if length < 34 || start + length > data.len() || 33 + name_len > length {
        return Err("ISO 目录记录损坏。".to_string());
    }
    let lba = u32::from_le_bytes(data[start + 2..start + 6].try_into().unwrap()) as u64;
    let size = u32::from_le_bytes(data[start + 10..start + 14].try_into().unwrap());
    let flags = data[start + 25];
    if data[start + 1] != 0 || (flags & 0x80) != 0 || data[start + 26] != 0 || data[start + 27] != 0 {
        return Err("暂不支持分段、交错或扩展属性的 ISO 资源。".to_string());
    }
    let raw_name = String::from_utf8_lossy(&data[start + 33..start + 33 + name_len]);
    let name = raw_name.split(';').next().unwrap_or("").to_string();
    Ok(IsoEntry {
        record_offset: abs_offset,
        data_offset: lba * SECTOR_SIZE,
        length: size,
        name,
        is_dir: (flags & 2) != 0,
        raw: data[start..start + length].to_vec(),
    })
}

fn list_iso_dir(file: &mut File, dir: &IsoEntry) -> Result<Vec<IsoEntry>, String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if !dir.is_dir || dir.length as u64 > 16 * 1024 * 1024 {
        return Err("ISO 目录无效。".to_string());
    }
    let data = read_exact_at(file, dir.data_offset, dir.length as usize)?;
    let mut entries = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if data[i] == 0 {
            i = (i / SECTOR_SIZE as usize + 1) * SECTOR_SIZE as usize;
            continue;
        }
        if i + 34 > data.len() || (i % SECTOR_SIZE as usize) + (data[i] as usize) > SECTOR_SIZE as usize {
            return Err("ISO 目录记录跨扇区越界。".to_string());
        }
        let e = parse_iso_record(&data, i, dir.data_offset + i as u64)?;
        if e.data_offset > file_len || (e.length as u64) > file_len - e.data_offset {
            return Err("ISO 资源超出文件范围。".to_string());
        }
        i += data[i] as usize;
        entries.push(e);
    }
    Ok(entries)
}

fn parse_psp_iso(file: &mut File) -> Result<ParsedIso, String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if file_len == 0 || file_len % SECTOR_SIZE != 0 {
        return Err("请选择标准 2048 字节扇区的 PSP ISO。".to_string());
    }
    let mut root: Option<IsoEntry> = None;
    let mut pvd_offset = 0u64;
    for s in 16u64..80 {
        let data = read_exact_at(file, s * SECTOR_SIZE, SECTOR_SIZE as usize)?;
        if &data[1..6] != b"CD001" {
            return Err("不是受支持的 ISO9660 镜像。".to_string());
        }
        if data[0] == 255 {
            break;
        }
        if data[0] == 2 {
            return Err("该镜像包含额外 Joliet 目录树，暂不直接写入；请导出 PNG 后使用镜像工具导入。".to_string());
        }
        if data[0] == 1 {
            let block_size = u16::from_le_bytes(data[128..130].try_into().unwrap()) as u64;
            if block_size != SECTOR_SIZE {
                return Err("ISO 扇区大小不受支持（仅支持 2048 字节）。".to_string());
            }
            pvd_offset = s * SECTOR_SIZE;
            root = Some(parse_iso_record(&data, 156, pvd_offset + 156)?);
        }
    }
    let root = root.ok_or_else(|| "ISO 缺少主卷描述符。".to_string())?;
    let game_dir = list_iso_dir(file, &root)?
        .into_iter()
        .find(|e| e.is_dir && e.name == "PSP_GAME")
        .ok_or_else(|| "镜像中没有 PSP_GAME 目录，请选择 PSP 游戏 ISO。".to_string())?;
    let entries = list_iso_dir(file, &game_dir)?;
    Ok(ParsedIso {
        pvd_offset,
        game_dir,
        entries,
    })
}

/// Lightweight PARAM.SFO binary parser returning (TITLE, DISC_ID).
pub fn parse_param_sfo(data: &[u8]) -> (Option<String>, Option<String>) {
    if data.len() < 20 || &data[0..4] != b"\0PSF" {
        return (None, None);
    }
    let key_table_start = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let data_table_start = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    let count = u32::from_le_bytes(data[16..20].try_into().unwrap()) as usize;
    let mut title = None;
    let mut disc_id = None;

    for i in 0..count {
        let entry_off = 20 + i * 16;
        if entry_off + 16 > data.len() {
            break;
        }
        let key_off = u16::from_le_bytes(data[entry_off..entry_off + 2].try_into().unwrap()) as usize;
        let data_len = u32::from_le_bytes(data[entry_off + 4..entry_off + 8].try_into().unwrap()) as usize;
        let data_off = u32::from_le_bytes(data[entry_off + 12..entry_off + 16].try_into().unwrap()) as usize;

        let k_start = key_table_start.saturating_add(key_off);
        if k_start >= data.len() {
            continue;
        }
        let k_end = data[k_start..].iter().position(|&b| b == 0).map(|p| k_start + p).unwrap_or(data.len());
        let key = String::from_utf8_lossy(&data[k_start..k_end]);

        let v_start = data_table_start.saturating_add(data_off);
        let v_end = v_start.saturating_add(data_len).min(data.len());
        if v_start >= v_end {
            continue;
        }
        let val = String::from_utf8_lossy(&data[v_start..v_end])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if val.is_empty() {
            continue;
        }
        match key.as_ref() {
            "TITLE" => title = Some(val),
            "DISC_ID" | "TITLE_ID" => disc_id = Some(val),
            _ => {}
        }
    }
    (title, disc_id)
}

pub fn open_game_artwork(path: &Path) -> Result<GameArtworkInfo, String> {
    use base64::Engine;
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut file = File::open(&abs).map_err(|e| format!("无法打开游戏文件: {e}"))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|e| format!("读取文件头失败: {e}"))?;
    file.seek(SeekFrom::Start(0)).ok();

    let (container, title, disc_id, icon, background, has_anim) = if &magic == b"\0PBP" {
        let offsets = parse_pbp_offsets(&mut file)?;
        let sfo = read_resource(&mut file, offsets[0], offsets[1] - offsets[0])?;
        let (t, id) = sfo.as_deref().map(parse_param_sfo).unwrap_or((None, None));
        let icon = read_resource(&mut file, offsets[1], offsets[2] - offsets[1])?;
        let bg = read_resource(&mut file, offsets[4], offsets[5] - offsets[4])?;
        let has_anim = offsets[3] > offsets[2];
        ("pbp", t, id, icon, bg, has_anim)
    } else {
        let iso = parse_psp_iso(&mut file)?;
        let mut icon = None;
        let mut bg = None;
        let mut sfo = None;
        let mut has_anim = false;
        for e in &iso.entries {
            if e.is_dir {
                continue;
            }
            match e.name.as_str() {
                "PARAM.SFO" => sfo = read_resource(&mut file, e.data_offset, e.length as u64)?,
                "ICON0.PNG" => icon = read_resource(&mut file, e.data_offset, e.length as u64)?,
                "PIC1.PNG" => bg = read_resource(&mut file, e.data_offset, e.length as u64)?,
                "ICON1.PMF" if e.length > 0 => has_anim = true,
                _ => {}
            }
        }
        let (t, id) = sfo.as_deref().map(parse_param_sfo).unwrap_or((None, None));
        ("iso", t, id, icon, bg, has_anim)
    };

    let b64 = base64::engine::general_purpose::STANDARD;
    Ok(GameArtworkInfo {
        path: abs.to_string_lossy().to_string(),
        container: container.to_string(),
        title,
        disc_id,
        icon_base64: icon.map(|b| b64.encode(b)),
        background_base64: background.map(|b| b64.encode(b)),
        has_animation: has_anim,
    })
}

fn write_both_endian_u32(buf: &mut [u8], pos: usize, val: u32) {
    buf[pos..pos + 4].copy_from_slice(&val.to_le_bytes());
    buf[pos + 4..pos + 8].copy_from_slice(&val.to_be_bytes());
}

fn ordered_iso_directory(directory: &[u8]) -> Result<Vec<u8>, String> {
    let sec = SECTOR_SIZE as usize;
    let mut records: Vec<Vec<u8>> = Vec::new();
    let mut i = 0usize;
    while i < directory.len() {
        let len = directory[i] as usize;
        if len == 0 {
            i = (i / sec + 1) * sec;
            continue;
        }
        if i + len > directory.len() {
            return Err("ISO 目录结构异常。".to_string());
        }
        records.push(directory[i..i + len].to_vec());
        i += len;
    }
    records.sort_by(|a, b| {
        let na = &a[33..33 + a[32] as usize];
        let nb = &b[33..33 + b[32] as usize];
        na.cmp(nb)
    });
    let mut result = vec![0u8; directory.len()];
    let mut cursor = 0usize;
    for rec in records {
        if (cursor % sec) + rec.len() > sec {
            cursor = (cursor / sec + 1) * sec;
        }
        if cursor + rec.len() > result.len() {
            return Err("PSP_GAME 目录空间不足，请导出 PNG 后使用镜像编辑工具导入。".to_string());
        }
        result[cursor..cursor + rec.len()].copy_from_slice(&rec);
        cursor += rec.len();
    }
    Ok(result)
}

fn copy_range<F>(
    input: &mut File,
    output: &mut File,
    total_file_len: u64,
    size: u64,
    on_progress: &mut F,
    last_pct: &mut i32,
) -> Result<(), String>
where
    F: FnMut(f32),
{
    let mut buf = vec![0u8; 1024 * 1024];
    let mut rem = size;
    while rem > 0 {
        let n = (rem as usize).min(buf.len());
        input.read_exact(&mut buf[..n]).map_err(|e| format!("读取原文件失败: {e}"))?;
        output.write_all(&buf[..n]).map_err(|e| format!("写入新文件失败: {e}"))?;
        rem -= n as u64;
        if let Ok(pos) = input.stream_position() {
            let pct = ((pos as f64 / total_file_len.max(1) as f64) * 95.0).min(95.0) as i32;
            if pct != *last_pct {
                *last_pct = pct;
                on_progress(pct as f32);
            }
        }
    }
    Ok(())
}

/// Lossless artwork saver for PSP ISO and EBOOT.PBP with strict post-write byte-for-byte verification.
pub fn save_game_artwork<F>(
    src: &Path,
    dst: &Path,
    icon_png: Option<&[u8]>,
    background_png: Option<&[u8]>,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(f32),
{
    if icon_png.is_none() && background_png.is_none() {
        return Err("没有需要写入的图片修改。".to_string());
    }
    let src_abs = fs::canonicalize(src).map_err(|e| format!("无法定位原文件: {e}"))?;
    let dst_parent = dst.parent().ok_or_else(|| "输出路径无效。".to_string())?;
    fs::create_dir_all(dst_parent).ok();
    if src_abs.to_string_lossy().eq_ignore_ascii_case(&dst.to_string_lossy()) {
        return Err("为保护原文件，请另存到新的文件名，不要覆盖原游戏。".to_string());
    }
    if dst.exists() {
        return Err("输出文件已存在，请换一个新的文件名。".to_string());
    }

    let tmp_path: PathBuf = dst_parent.join(format!(
        "{}.{}.tmp",
        dst.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));

    let write_res = (|| -> Result<(), String> {
        let mut input = File::open(&src_abs).map_err(|e| format!("打开原文件失败: {e}"))?;
        let total_len = input.metadata().map_err(|e| e.to_string())?.len();
        let mut magic = [0u8; 4];
        input.read_exact(&mut magic).map_err(|e| e.to_string())?;
        input.seek(SeekFrom::Start(0)).ok();

        let is_pbp = &magic == b"\0PBP";
        let mut output = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|e| format!("创建临时输出文件失败: {e}"))?;
        let mut last_pct = -1i32;

        if is_pbp {
            let offsets = parse_pbp_offsets(&mut input)?;
            let mut header = read_exact_at(&mut input, 0, 40)?;
            output.write_all(&header).map_err(|e| e.to_string())?;
            for i in 0..8 {
                let cur_pos = output.stream_position().map_err(|e| e.to_string())?;
                if cur_pos > u32::MAX as u64 {
                    return Err("PBP 文件大小超过 4 GiB 格式上限。".to_string());
                }
                header[8 + i * 4..12 + i * 4].copy_from_slice(&(cur_pos as u32).to_le_bytes());
                let rep = match i {
                    1 => icon_png,
                    4 => background_png,
                    _ => None,
                };
                if let Some(bytes) = rep {
                    output.write_all(bytes).map_err(|e| e.to_string())?;
                } else {
                    input.seek(SeekFrom::Start(offsets[i])).map_err(|e| e.to_string())?;
                    copy_range(
                        &mut input,
                        &mut output,
                        total_len,
                        offsets[i + 1] - offsets[i],
                        &mut on_progress,
                        &mut last_pct,
                    )?;
                }
            }
            output.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            output.write_all(&header).map_err(|e| e.to_string())?;
        } else {
            let iso = parse_psp_iso(&mut input)?;
            let mut directory =
                read_exact_at(&mut input, iso.game_dir.data_offset, iso.game_dir.length as usize)?;
            let sec = SECTOR_SIZE as usize;
            let mut updates: Vec<(usize, &[u8])> = Vec::new();
            for (name, payload) in [("ICON0.PNG", icon_png), ("PIC1.PNG", background_png)] {
                let Some(bytes) = payload else { continue };
                let pos = if let Some(existing) = iso.entries.iter().find(|e| e.name == name && !e.is_dir) {
                    (existing.record_offset - iso.game_dir.data_offset) as usize
                } else {
                    let fname = format!("{name};1");
                    let fname_bytes = fname.as_bytes();
                    let rec_len = 33 + fname_bytes.len() + if fname_bytes.len() % 2 == 0 { 1 } else { 0 };
                    let mut found = None;
                    let mut i = 0usize;
                    while i < directory.len() {
                        if directory[i] > 0 {
                            i += directory[i] as usize;
                            continue;
                        }
                        let end = directory.len().min((i / sec + 1) * sec);
                        if end - i >= rec_len && directory[i..end].iter().all(|&b| b == 0) {
                            found = Some(i);
                            break;
                        }
                        i = end;
                    }
                    let slot = found.ok_or_else(|| {
                        "PSP_GAME 目录没有多余记录空间，无法新增图片；请先导出 PNG 再用镜像工具导入。".to_string()
                    })?;
                    let mut rec = vec![0u8; rec_len];
                    rec[0] = rec_len as u8;
                    rec[18..25].copy_from_slice(&iso.game_dir.raw[18..25]);
                    rec[28] = 1;
                    rec[31] = 1;
                    rec[32] = fname_bytes.len() as u8;
                    rec[33..33 + fname_bytes.len()].copy_from_slice(fname_bytes);
                    directory[slot..slot + rec_len].copy_from_slice(&rec);
                    slot
                };
                updates.push((pos, bytes));
            }

            input.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            copy_range(&mut input, &mut output, total_len, total_len, &mut on_progress, &mut last_pct)?;

            let mut cur_len = output.metadata().map_err(|e| e.to_string())?.len();
            for (pos, bytes) in updates {
                let aligned = ((cur_len + SECTOR_SIZE - 1) / SECTOR_SIZE) * SECTOR_SIZE;
                output.set_len(aligned).map_err(|e| e.to_string())?;
                output.seek(SeekFrom::Start(aligned)).map_err(|e| e.to_string())?;
                output.write_all(bytes).map_err(|e| e.to_string())?;
                let lba = u32::try_from(aligned / SECTOR_SIZE)
                    .map_err(|_| "ISO 大小超出 32 位扇区索引上限。".to_string())?;
                write_both_endian_u32(&mut directory, pos + 2, lba);
                write_both_endian_u32(&mut directory, pos + 10, bytes.len() as u32);
                cur_len = aligned + bytes.len() as u64;
            }
            let final_len = ((cur_len + SECTOR_SIZE - 1) / SECTOR_SIZE) * SECTOR_SIZE;
            output.set_len(final_len).map_err(|e| e.to_string())?;
            let sorted = ordered_iso_directory(&directory)?;
            output.seek(SeekFrom::Start(iso.game_dir.data_offset)).map_err(|e| e.to_string())?;
            output.write_all(&sorted).map_err(|e| e.to_string())?;

            let mut vol_sectors = [0u8; 8];
            let total_sec = u32::try_from(final_len / SECTOR_SIZE)
                .map_err(|_| "ISO 扇区数超出上限。".to_string())?;
            write_both_endian_u32(&mut vol_sectors, 0, total_sec);
            output.seek(SeekFrom::Start(iso.pvd_offset + 80)).map_err(|e| e.to_string())?;
            output.write_all(&vol_sectors).map_err(|e| e.to_string())?;
        }
        output.flush().map_err(|e| e.to_string())?;
        output.sync_all().ok();
        drop(output);

        // Strict post-write byte-for-byte readback verification
        let mut check = File::open(&tmp_path).map_err(|e| format!("回读校验打开失败: {e}"))?;
        if is_pbp {
            let o = parse_pbp_offsets(&mut check)?;
            if let Some(expected) = icon_png {
                let got = read_resource(&mut check, o[1], o[2] - o[1])?.unwrap_or_default();
                if got != expected {
                    return Err("PBP 写入后 ICON0.PNG 逐字节校验失败。".to_string());
                }
            }
            if let Some(expected) = background_png {
                let got = read_resource(&mut check, o[4], o[5] - o[4])?.unwrap_or_default();
                if got != expected {
                    return Err("PBP 写入后 PIC1.PNG 逐字节校验失败。".to_string());
                }
            }
        } else {
            let iso = parse_psp_iso(&mut check)?;
            for (name, expected_opt) in [("ICON0.PNG", icon_png), ("PIC1.PNG", background_png)] {
                let Some(expected) = expected_opt else { continue };
                let e = iso
                    .entries
                    .iter()
                    .find(|x| x.name == name && !x.is_dir)
                    .ok_or_else(|| format!("ISO 校验失败：找不到 {name}"))?;
                let got = read_resource(&mut check, e.data_offset, e.length as u64)?.unwrap_or_default();
                if got != expected {
                    return Err(format!("ISO 写入后 {name} 逐字节校验失败。"));
                }
            }
        }
        drop(check);

        fs::rename(&tmp_path, dst).map_err(|e| format!("保存最终文件失败: {e}"))?;
        on_progress(100.0);
        Ok(())
    })();

    if write_res.is_err() && tmp_path.exists() {
        fs::remove_file(&tmp_path).ok();
    }
    write_res
}
