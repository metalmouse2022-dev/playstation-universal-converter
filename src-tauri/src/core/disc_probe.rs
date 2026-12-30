use crate::core::disc_formats::{
    alias_or_copy_ascii, find_ccd_companions, find_mds_companions, parse_cue_referenced_files,
    parse_nrg_layout, probe_ecm_prefix,
};
use crate::core::game_artwork::parse_param_sfo;
use crate::core::runtime::resolve_tool;
use flate2::read::DeflateDecoder;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    Ps1,
    Ps2Cd,
    Ps2Dvd,
    Psp,
    Ps3,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContainerFormat {
    Iso,
    BinCue,
    ImgCcd,
    RawImg,
    MdfMds,
    Nrg,
    Ecm,
    Chd,
    Cso,
    Zso,
    Dax,
    PbpPs1,
    PbpPsp,
    PkgPsp,
    Ps3Folder,
    TocGdi,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscInfo {
    pub id: String,
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub platform: Platform,
    pub format: ContainerFormat,
    pub title: Option<String>,
    pub disc_id: Option<String>,
    pub sector_size: Option<u32>,
    pub sector_mode: Option<String>,
    pub data_offset: u64,
    pub track_count: u32,
    pub bin_count: u32,
    pub is_mode2_form2: bool,
    pub is_encrypted: bool,
    pub is_multi_track: bool,
    pub companion_files: Vec<String>,
    pub available_targets: Vec<String>,
    pub recommended_target: Option<String>,
    pub disc_group_id: Option<String>,
    pub disc_number: Option<u32>,
    pub disc_total: Option<u32>,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

/// Abstract 2048-byte logical sector reader supporting files, memory buffers,
/// on-demand CSO/ZSO block decoding, and on-demand CHD 64-sector window extraction.
trait LogicalSectorSource {
    fn read_sector(&mut self, lba: u64) -> Option<[u8; 2048]>;
    fn is_flat_2048(&self) -> bool;
}

fn read_extent_from_source(src: &mut dyn LogicalSectorSource, lba: u64, size: usize) -> Option<Vec<u8>> {
    if size == 0 || size > 2 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    let mut rem = size;
    let mut cur_lba = lba;
    while rem > 0 {
        let sec = src.read_sector(cur_lba)?;
        let take = rem.min(2048);
        out.extend_from_slice(&sec[..take]);
        rem -= take;
        cur_lba += 1;
    }
    Some(out)
}

struct FileSectorSource<'a> {
    file: &'a mut File,
    base_offset: u64,
    first_sector: u64,
    sector_size: usize,
    data_off: usize,
    total_len: u64,
}

impl<'a> LogicalSectorSource for FileSectorSource<'a> {
    fn read_sector(&mut self, lba: u64) -> Option<[u8; 2048]> {
        let phys_lba = self.first_sector.checked_add(lba)?;
        let off = self
            .base_offset
            .checked_add(phys_lba.checked_mul(self.sector_size as u64)?)?;
        let start = off.checked_add(self.data_off as u64)?;
        if start.checked_add(2048)? > self.total_len {
            return None;
        }
        let mut out = [0u8; 2048];
        self.file.seek(SeekFrom::Start(start)).ok()?;
        self.file.read_exact(&mut out).ok()?;
        Some(out)
    }

    fn is_flat_2048(&self) -> bool {
        self.sector_size == 2048
    }
}

struct MemSectorSource<'a> {
    mem: &'a [u8],
    sector_size: usize,
    data_off: usize,
}

impl<'a> LogicalSectorSource for MemSectorSource<'a> {
    fn read_sector(&mut self, lba: u64) -> Option<[u8; 2048]> {
        let start = (lba as usize)
            .checked_mul(self.sector_size)?
            .checked_add(self.data_off)?;
        if start.checked_add(2048)? > self.mem.len() {
            return None;
        }
        let mut out = [0u8; 2048];
        out.copy_from_slice(&self.mem[start..start + 2048]);
        Some(out)
    }

    fn is_flat_2048(&self) -> bool {
        self.sector_size == 2048
    }
}

/// On-demand random-access block decoder for CSO (DEFLATE) and ZSO (LZ4).
/// Works for arbitrarily high LBAs (e.g. `SYSTEM.CNF` or `PARAM.SFO` deep inside a DVD).
struct CisoSectorSource {
    file: File,
    is_zso: bool,
    total_bytes: u64,
    block_size: usize,
    align: u8,
    total_blocks: usize,
    index_base: u64,
}

impl CisoSectorSource {
    fn open(path: &Path, is_zso: bool) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let mut hdr = [0u8; 24];
        file.read_exact(&mut hdr).map_err(|e| e.to_string())?;
        let magic = &hdr[0..4];
        if (is_zso && magic != b"ZISO") || (!is_zso && magic != b"CISO") {
            return Err("CSO/ZSO 魔数不匹配。".to_string());
        }
        let total_bytes = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        let block_size = u32::from_le_bytes(hdr[16..20].try_into().unwrap()) as usize;
        let align = hdr[21];
        if block_size == 0 || block_size % 2048 != 0 || block_size > 128 * 1024 {
            return Err("无效的 CSO/ZSO 块大小。".to_string());
        }
        let total_blocks = ((total_bytes + block_size as u64 - 1) / block_size as u64) as usize;
        Ok(Self {
            file,
            is_zso,
            total_bytes,
            block_size,
            align,
            total_blocks,
            index_base: 24,
        })
    }

    fn read_block(&mut self, block_idx: usize) -> Option<Vec<u8>> {
        if block_idx >= self.total_blocks {
            return None;
        }
        let mut idx_buf = [0u8; 8];
        self.file
            .seek(SeekFrom::Start(self.index_base + (block_idx as u64) * 4))
            .ok()?;
        self.file.read_exact(&mut idx_buf).ok()?;
        let cur = u32::from_le_bytes(idx_buf[0..4].try_into().unwrap());
        let next = u32::from_le_bytes(idx_buf[4..8].try_into().unwrap());
        let uncompressed = (cur & 0x8000_0000) != 0;
        let start = ((cur & 0x7FFF_FFFF) as u64) << self.align;
        let end = ((next & 0x7FFF_FFFF) as u64) << self.align;
        if end <= start {
            return Some(vec![0u8; self.block_size]);
        }
        let read_len = (end - start) as usize;
        if read_len > 2 * 1024 * 1024 {
            return None;
        }
        let mut comp = vec![0u8; read_len];
        self.file.seek(SeekFrom::Start(start)).ok()?;
        self.file.read_exact(&mut comp).ok()?;
        if uncompressed {
            comp.resize(self.block_size, 0);
            return Some(comp);
        }
        if self.is_zso {
            if let Ok(mut dec) = lz4_flex::block::decompress(&comp, self.block_size) {
                dec.resize(self.block_size, 0);
                return Some(dec);
            }
            let mut dec = vec![0u8; self.block_size];
            lz4_flex::block::decompress_into(&comp, &mut dec).ok()?;
            Some(dec)
        } else {
            let mut decoder = DeflateDecoder::new(Cursor::new(&comp));
            let mut dec = Vec::with_capacity(self.block_size);
            decoder.read_to_end(&mut dec).ok()?;
            dec.resize(self.block_size, 0);
            Some(dec)
        }
    }
}

impl LogicalSectorSource for CisoSectorSource {
    fn read_sector(&mut self, lba: u64) -> Option<[u8; 2048]> {
        let byte_off = lba.checked_mul(2048)?;
        if byte_off.checked_add(2048)? > self.total_bytes {
            return None;
        }
        let block_idx = (byte_off / self.block_size as u64) as usize;
        let inner_off = (byte_off % self.block_size as u64) as usize;
        let block = self.read_block(block_idx)?;
        if inner_off + 2048 > block.len() {
            return None;
        }
        let mut out = [0u8; 2048];
        out.copy_from_slice(&block[inner_off..inner_off + 2048]);
        Some(out)
    }

    fn is_flat_2048(&self) -> bool {
        true
    }
}

/// 1.0 `DiscProbe.cs`-style on-demand 64-sector window reader for CHD images.
/// Reads only the exact 64-sector chunk containing each requested LBA (never extracts the full disc).
struct ChdWindowSource {
    chdman: PathBuf,
    work_dir: PathBuf,
    chd_rel: String,
    chunk_file: PathBuf,
    stride: u64,
    total_units: u64,
    is_mode2_hint: bool,
    chunk_first: Option<u64>,
    chunk_data: Vec<u8>,
}

impl ChdWindowSource {
    fn new(
        chdman: PathBuf,
        work_dir: PathBuf,
        chd_rel: String,
        stride: u64,
        total_units: u64,
        is_mode2_hint: bool,
    ) -> Self {
        let chunk_file = work_dir.join("chunk.bin");
        Self {
            chdman,
            work_dir,
            chd_rel,
            chunk_file,
            stride,
            total_units,
            is_mode2_hint,
            chunk_first: None,
            chunk_data: Vec::new(),
        }
    }
}

impl LogicalSectorSource for ChdWindowSource {
    fn read_sector(&mut self, lba: u64) -> Option<[u8; 2048]> {
        const CHUNK_SECTORS: u64 = 64;
        if lba >= self.total_units || (self.stride != 2048 && self.stride != 2448) {
            return None;
        }
        let need_fetch = match self.chunk_first {
            Some(first) => lba < first || lba >= first + CHUNK_SECTORS,
            None => true,
        };
        if need_fetch {
            let first = (lba / CHUNK_SECTORS) * CHUNK_SECTORS;
            let count = CHUNK_SECTORS.min(self.total_units - first);
            let start_byte = first * self.stride;
            let len_byte = count * self.stride;
            let mut cmd = Command::new(&self.chdman);
            cmd.current_dir(&self.work_dir).args([
                "extractraw",
                "-f",
                "-i",
                &self.chd_rel,
                "-o",
                "chunk.bin",
                "-isb",
                &start_byte.to_string(),
                "-ib",
                &len_byte.to_string(),
            ]);
            #[cfg(target_os = "windows")]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let out = cmd.output().ok()?;
            if !out.status.success() {
                return None;
            }
            self.chunk_data = fs::read(&self.chunk_file).ok()?;
            self.chunk_first = Some(first);
        }
        let first = self.chunk_first?;
        let mut off = ((lba - first) * self.stride) as usize;
        if off + 2048 > self.chunk_data.len() {
            return None;
        }
        if self.stride == 2448 {
            if off + 24 + 2048 <= self.chunk_data.len()
                && self.chunk_data[off] == 0x00
                && self.chunk_data[off + 1] == 0xFF
                && self.chunk_data[off + 10] == 0xFF
                && self.chunk_data[off + 11] == 0x00
            {
                off += if self.chunk_data[off + 15] == 2 { 24 } else { 16 };
            } else if self.is_mode2_hint && off + 8 + 2048 <= self.chunk_data.len() {
                off += 8;
            }
        }
        if off + 2048 > self.chunk_data.len() {
            return None;
        }
        let mut out = [0u8; 2048];
        out.copy_from_slice(&self.chunk_data[off..off + 2048]);
        Some(out)
    }

    fn is_flat_2048(&self) -> bool {
        self.stride == 2048
    }
}

#[derive(Debug, Clone)]
struct DirItem {
    name: String,
    lba: u64,
    size: usize,
    is_dir: bool,
}

fn parse_dir_items(data: &[u8]) -> Vec<DirItem> {
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let len = data[i] as usize;
        if len == 0 {
            i = (i / 2048 + 1) * 2048;
            continue;
        }
        if i + len > data.len() || len < 34 {
            break;
        }
        let name_len = data[i + 32] as usize;
        if 33 + name_len > len {
            break;
        }
        let lba = u32::from_le_bytes(data[i + 2..i + 6].try_into().unwrap()) as u64;
        let size = u32::from_le_bytes(data[i + 10..i + 14].try_into().unwrap()) as usize;
        let is_dir = (data[i + 25] & 2) != 0;
        let raw_name = String::from_utf8_lossy(&data[i + 33..i + 33 + name_len]);
        let clean = raw_name.split(';').next().unwrap_or("").to_ascii_uppercase();
        if !clean.is_empty() && clean != "\0" && clean != "\x01" {
            items.push(DirItem {
                name: clean,
                lba,
                size,
                is_dir,
            });
        }
        i += len;
    }
    items
}

pub(crate) struct IsoProbeResult {
    pub(crate) platform: Platform,
    pub(crate) title: Option<String>,
    pub(crate) disc_id: Option<String>,
    #[allow(dead_code)]
    pub(crate) volume_sectors: u64,
}

static SERIAL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)([A-Z]{4})[_-]?(\d{3})\.?(\d{2})").unwrap());
static BOOT2_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?im)^\s*BOOT2\s*=").unwrap());
static BOOT1_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?im)^\s*BOOT\s*=").unwrap());

fn extract_serial(text: &str) -> Option<String> {
    let cap = SERIAL_RE.captures(text)?;
    Some(format!(
        "{}-{}{}",
        cap[1].to_ascii_uppercase(),
        &cap[2],
        &cap[3]
    ))
}

/// 1.0-aligned ISO9660 volume reader: scans descriptors 16..32, checks PSP_GAME/PARAM.SFO,
/// PS3_DISC.SFB/PS3_GAME, SYSTEM.CNF (`BOOT2=` vs `BOOT=`), and `PSX.EXE`.
fn probe_iso9660(src: &mut dyn LogicalSectorSource) -> Option<IsoProbeResult> {
    let mut pvd: Option<[u8; 2048]> = None;
    for s in 16u64..32 {
        let desc = src.read_sector(s)?;
        if &desc[1..6] != b"CD001" || desc[0] == 255 {
            return None;
        }
        if desc[0] == 1 {
            pvd = Some(desc);
            break;
        }
    }
    let pvd = pvd?;
    let vol_sectors = u32::from_le_bytes(pvd[80..84].try_into().unwrap()) as u64;
    let root_lba = u32::from_le_bytes(pvd[158..162].try_into().unwrap()) as u64;
    let root_size = (u32::from_le_bytes(pvd[166..170].try_into().unwrap()) as usize).min(2 * 1024 * 1024);
    let root_bytes = read_extent_from_source(src, root_lba, root_size)?;
    let root_items = parse_dir_items(&root_bytes);

    // 1. Check PSP (`PSP_GAME/PARAM.SFO`)
    if let Some(psp_dir) = root_items.iter().find(|e| e.is_dir && e.name == "PSP_GAME") {
        if let Some(dir_bytes) = read_extent_from_source(src, psp_dir.lba, psp_dir.size.min(2 * 1024 * 1024)) {
            let sub = parse_dir_items(&dir_bytes);
            if let Some(sfo) = sub.iter().find(|e| !e.is_dir && e.name == "PARAM.SFO") {
                let mut title = None;
                let mut disc_id = None;
                if let Some(sfo_bytes) = read_extent_from_source(src, sfo.lba, sfo.size.min(256 * 1024)) {
                    let (t, id) = parse_param_sfo(&sfo_bytes);
                    title = t;
                    disc_id = id;
                }
                return Some(IsoProbeResult {
                    platform: Platform::Psp,
                    title,
                    disc_id,
                    volume_sectors: vol_sectors,
                });
            }
        }
    }

    // 2. Check PS3 (`PS3_DISC.SFB` or `PS3_GAME`)
    let has_ps3_sfb = root_items.iter().any(|e| !e.is_dir && e.name == "PS3_DISC.SFB");
    let has_ps3_dir = root_items.iter().any(|e| e.is_dir && e.name == "PS3_GAME");
    if has_ps3_sfb || has_ps3_dir {
        let mut title = None;
        let mut disc_id = None;
        if let Some(sfb) = root_items.iter().find(|e| !e.is_dir && e.name == "PS3_DISC.SFB") {
            if let Some(b) = read_extent_from_source(src, sfb.lba, sfb.size.min(16 * 1024)) {
                disc_id = extract_serial(&String::from_utf8_lossy(&b));
            }
        }
        if let Some(pg) = root_items.iter().find(|e| e.is_dir && e.name == "PS3_GAME") {
            if let Some(db) = read_extent_from_source(src, pg.lba, pg.size.min(2 * 1024 * 1024)) {
                let sub = parse_dir_items(&db);
                if let Some(sfo) = sub.iter().find(|e| !e.is_dir && e.name == "PARAM.SFO") {
                    if let Some(sb) = read_extent_from_source(src, sfo.lba, sfo.size.min(256 * 1024)) {
                        let (t, id) = parse_param_sfo(&sb);
                        title = t;
                        if disc_id.is_none() {
                            disc_id = id;
                        }
                    }
                }
            }
        }
        return Some(IsoProbeResult {
            platform: Platform::Ps3,
            title,
            disc_id,
            volume_sectors: vol_sectors,
        });
    }

    // 3. Check `SYSTEM.CNF` (exact 1.0 regex: `^\s*BOOT2\s*=` for PS2, `^\s*BOOT\s*=` for PS1)
    if let Some(cnf) = root_items.iter().find(|e| !e.is_dir && e.name == "SYSTEM.CNF") {
        if let Some(cnf_bytes) = read_extent_from_source(src, cnf.lba, cnf.size.min(64 * 1024)) {
            let text = String::from_utf8_lossy(&cnf_bytes);
            let serial = extract_serial(&text);
            if BOOT2_RE.is_match(&text) {
                return Some(IsoProbeResult {
                    platform: if src.is_flat_2048() {
                        Platform::Ps2Dvd
                    } else {
                        Platform::Ps2Cd
                    },
                    title: None,
                    disc_id: serial,
                    volume_sectors: vol_sectors,
                });
            }
            if BOOT1_RE.is_match(&text) {
                return Some(IsoProbeResult {
                    platform: Platform::Ps1,
                    title: None,
                    disc_id: serial,
                    volume_sectors: vol_sectors,
                });
            }
        }
    }

    // 4. Fallback: `PSX.EXE` in root -> PS1
    if root_items.iter().any(|e| !e.is_dir && e.name == "PSX.EXE") {
        return Some(IsoProbeResult {
            platform: Platform::Ps1,
            title: None,
            disc_id: None,
            volume_sectors: vol_sectors,
        });
    }

    None
}

fn has_valid_sync_header(buf: &[u8]) -> bool {
    buf.len() >= 16
        && buf[0] == 0x00
        && buf[1..11].iter().all(|&b| b == 0xFF)
        && buf[11] == 0x00
}

fn has_valid_2336_subheader(buf: &[u8]) -> bool {
    buf.len() >= 8 && buf[0..4] == buf[4..8]
}

/// Strictly verify sector header geometry (sync pattern for 2352, repeated subheader for 2336)
/// and ISO9660 `CD001` descriptor across sectors 16..32.
fn detect_sector_geometry(
    file: &mut File,
    base_offset: u64,
    first_sector: u64,
) -> Option<(usize, usize, &'static str)> {
    let candidates: &[(usize, usize, &'static str)] = &[
        (2048, 0, "MODE1/2048"),
        (2352, 24, "MODE2/2352"),
        (2352, 16, "MODE1/2352"),
        (2336, 8, "MODE2/2336"),
        (2448, 24, "MODE2/2352"),
        (2448, 16, "MODE1/2352"),
    ];
    let len = file.metadata().ok()?.len();
    for &(ss, d_off, mode) in candidates {
        let sector_start = match base_offset.checked_add((first_sector + 16).checked_mul(ss as u64)?) {
            Some(v) => v,
            None => continue,
        };
        if sector_start + (d_off as u64) + 6 > len {
            continue;
        }
        // Strict 1.0 header checks for raw CD sectors
        if ss == 2352 || ss == 2448 {
            let mut hdr = [0u8; 16];
            if file.seek(SeekFrom::Start(sector_start)).is_err() || file.read_exact(&mut hdr).is_err() {
                continue;
            }
            let expected_mode = if d_off == 24 { 2 } else { 1 };
            if !has_valid_sync_header(&hdr) || hdr[15] != expected_mode {
                continue;
            }
        } else if ss == 2336 {
            let mut sub = [0u8; 8];
            if file.seek(SeekFrom::Start(sector_start)).is_err() || file.read_exact(&mut sub).is_err() {
                continue;
            }
            if !has_valid_2336_subheader(&sub) {
                continue;
            }
        }
        let mut pvd_magic = [0u8; 6];
        if file.seek(SeekFrom::Start(sector_start + d_off as u64)).is_ok()
            && file.read_exact(&mut pvd_magic).is_ok()
            && &pvd_magic[1..6] == b"CD001"
        {
            return Some((ss, d_off, mode));
        }
    }
    None
}

fn detect_sector_geometry_mem(mem: &[u8]) -> Option<(usize, usize, &'static str)> {
    let candidates: &[(usize, usize, &'static str)] = &[
        (2048, 0, "MODE1/2048"),
        (2352, 24, "MODE2/2352"),
        (2352, 16, "MODE1/2352"),
        (2336, 8, "MODE2/2336"),
    ];
    for &(ss, d_off, mode) in candidates {
        let sector_start = 16usize.checked_mul(ss)?;
        let pos = sector_start.checked_add(d_off)?;
        if pos + 6 > mem.len() {
            continue;
        }
        if ss == 2352 {
            let expected_mode = if d_off == 24 { 2 } else { 1 };
            if !has_valid_sync_header(&mem[sector_start..]) || mem[sector_start + 15] != expected_mode {
                continue;
            }
        } else if ss == 2336 && !has_valid_2336_subheader(&mem[sector_start..]) {
            continue;
        }
        if &mem[pos + 1..pos + 6] == b"CD001" {
            return Some((ss, d_off, mode));
        }
    }
    None
}

/// Detect whether a PS3 ISO file carries an active Disc Encryption Region Table at sector 0.
fn check_ps3_encrypted(file: &mut File) -> bool {
    let mut hdr = [0u8; 16];
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_exact(&mut hdr).is_err() {
        return false;
    }
    let num_regions = u32::from_be_bytes(hdr[0..4].try_into().unwrap());
    let zero_pad = u32::from_be_bytes(hdr[4..8].try_into().unwrap());
    if num_regions == 0 || num_regions > 64 || zero_pad != 0 {
        return false;
    }
    let reg0_start = u32::from_be_bytes(hdr[8..12].try_into().unwrap());
    let reg0_end = u32::from_be_bytes(hdr[12..16].try_into().unwrap());
    if reg0_start != 0 || reg0_end == 0 {
        return false;
    }
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    // Plain ISOs generated by `makeps3iso` declare a single unencrypted region covering the whole disc.
    if num_regions == 1 && (reg0_end as u64 + 1).saturating_mul(2048) >= len {
        return false;
    }
    let mut sec1 = [0u8; 12];
    if file.seek(SeekFrom::Start(2048)).is_ok() && file.read_exact(&mut sec1).is_ok() {
        if &sec1 == b"PlayStation3" {
            return true;
        }
    }
    let mut pvd = [0u8; 6];
    if file.seek(SeekFrom::Start(16 * 2048)).is_ok() && file.read_exact(&mut pvd).is_ok() {
        if &pvd[1..6] == b"CD001" {
            if let Ok(len) = file.metadata().map(|m| m.len()) {
                let target_sec = reg0_end as u64 + 1;
                if target_sec * 2048 + 512 <= len {
                    let mut sample = [0u8; 512];
                    if file.seek(SeekFrom::Start(target_sec * 2048)).is_ok()
                        && file.read_exact(&mut sample).is_ok()
                    {
                        let zeros = sample.iter().filter(|&&b| b == 0).count();
                        if zeros < 32 {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Parse `content` object returned by `rom-converto info --json`.
/// IMPORTANT: `rom-converto` emits `content.kind = "psx"` for BOTH PS1 and PS2 images!
/// Always check `content.console` first (`"PS2"` / `"PS1"` / `"PSP"` / `"PS3"`).
pub(crate) fn parse_rc_info_content(
    content: &serde_json::Value,
    is_flat_2048: bool,
    logical_bytes: u64,
) -> Option<IsoProbeResult> {
    if content.is_null() {
        return None;
    }
    let console = content
        .get("console")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_default();
    let kind = content
        .get("kind")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let platform = match console.as_str() {
        "PS2" => {
            if is_flat_2048 {
                Platform::Ps2Dvd
            } else {
                Platform::Ps2Cd
            }
        }
        "PS1" | "PSX" => Platform::Ps1,
        "PSP" => Platform::Psp,
        "PS3" => Platform::Ps3,
        _ => match kind.as_str() {
            "psp" => Platform::Psp,
            "ps3" => Platform::Ps3,
            "ps2" => {
                if is_flat_2048 {
                    Platform::Ps2Dvd
                } else {
                    Platform::Ps2Cd
                }
            }
            "ps1" => Platform::Ps1,
            // Never blindly map generic "psx" to Ps1 without a matching console or boot_executable!
            "psx" => {
                let boot = content
                    .get("boot_executable")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if boot.contains("cdrom0:") {
                    if is_flat_2048 {
                        Platform::Ps2Dvd
                    } else {
                        Platform::Ps2Cd
                    }
                } else {
                    return None;
                }
            }
            _ => return None,
        },
    };

    let title = content
        .get("title")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let disc_id = content
        .get("title_id")
        .or_else(|| content.get("serial"))
        .or_else(|| content.get("disc_id"))
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    Some(IsoProbeResult {
        platform,
        title,
        disc_id,
        volume_sectors: logical_bytes / 2048,
    })
}

fn call_rom_converto_info_json(path: &Path) -> Result<serde_json::Value, String> {
    let (Some(rc), _) = resolve_tool("rom-converto.exe") else {
        return Err("缺少 rom-converto.exe，无法读取容器元数据。".to_string());
    };
    let mut cmd = Command::new(&rc);
    cmd.args(["info", "--no-update-check", "--json"]).arg(path);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().map_err(|e| format!("调用 rom-converto info 失败: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "容器元数据读取失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("解析元数据 JSON 失败: {e}"))
}

/// Fallback CHD content reader using 1.0 `DiscProbe.cs` on-demand 64-sector windows
/// so images where `rom-converto info` yields `content: null` (e.g. PS3 CHD) are still identified
/// strictly by their actual ISO9660 contents.
fn probe_chd_via_window(
    path: &Path,
    stride: u64,
    total_units: u64,
    is_mode2_hint: bool,
) -> Option<IsoProbeResult> {
    if total_units <= 16 || (stride != 2048 && stride != 2448) {
        return None;
    }
    let (Some(chdman), _) = resolve_tool("chdman.exe") else {
        return None;
    };
    let work_dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("PSConvertRuntime")
        .join(format!("probe_{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&work_dir).ok()?;

    // Use pure-ASCII relative alias so chdman 0.289 works on Chinese/Japanese paths
    let chd_alias = work_dir.join("target.chd");
    let res = if alias_or_copy_ascii(path, &chd_alias).is_ok() {
        let mut src = ChdWindowSource::new(
            chdman,
            work_dir.clone(),
            "target.chd".to_string(),
            stride,
            total_units,
            is_mode2_hint,
        );
        probe_iso9660(&mut src)
    } else {
        None
    };

    fs::remove_dir_all(&work_dir).ok();
    res
}

/// Dual-layer content-first CHD probe:
/// 1) Zero-disk `rom-converto info --json` (checks `content.console` first!).
/// 2) On-demand 64-sector `chdman extractraw` ISO9660 reader fallback (handles PS3 CHD / custom discs).
pub(crate) fn probe_chd_with_rom_converto(path: &Path) -> Result<(bool, u32, bool, Option<IsoProbeResult>), String> {
    let v = call_rom_converto_info_json(path)?;
    let logical_bytes = v.get("logical_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
    let unit_bytes = v.get("unit_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
    let has_dvd_obj = v.get("dvd").map(|x| !x.is_null()).unwrap_or(false);
    let has_dvd_tag = v
        .get("metadata_tags")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .any(|t| t.get("tag").and_then(|s| s.as_str()).map(|s| s.trim().eq_ignore_ascii_case("DVD")).unwrap_or(false))
        })
        .unwrap_or(false);
    let is_dvd = has_dvd_obj || has_dvd_tag || unit_bytes == 2048;

    let mut track_count = 1u32;
    let mut is_mode2_form2 = false;
    let mut is_mode2_hint = false;
    if let Some(tracks) = v.get("tracks").and_then(|x| x.as_array()) {
        if !tracks.is_empty() {
            track_count = tracks.len() as u32;
        }
        for t in tracks {
            let s = t.to_string().to_ascii_uppercase();
            if s.contains("MODE2_FORM2") || s.contains("MODE2_RAW") {
                is_mode2_form2 = true;
            }
            if s.contains("MODE2") {
                is_mode2_hint = true;
            }
        }
    }

    let mut iso_res = v
        .get("content")
        .and_then(|c| parse_rc_info_content(c, is_dvd, logical_bytes));

    if iso_res.is_none() {
        let stride = if unit_bytes == 2048 || unit_bytes == 2448 {
            unit_bytes
        } else if is_dvd {
            2048
        } else {
            2448
        };
        let total_units = if stride > 0 { logical_bytes / stride } else { 0 };
        iso_res = probe_chd_via_window(path, stride, total_units, is_mode2_hint);
    }

    Ok((is_dvd, track_count, is_mode2_form2, iso_res))
}

fn compute_targets(
    platform: Platform,
    format: ContainerFormat,
    bin_count: u32,
    is_encrypted: bool,
    is_multi_track: bool,
    is_mode2_form2: bool,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut targets = Vec::new();
    let mut notes = Vec::new();
    let rec: Option<String>;

    match platform {
        Platform::Ps1 => match format {
            ContainerFormat::Chd => {
                targets.push("pbp".into());
                targets.push("bin_cue".into());
                rec = Some("pbp".into());
            }
            ContainerFormat::PbpPs1 => {
                rec = None;
                if is_encrypted {
                    notes.push("该 PBP 为加密 PSN 官包（含 PGD），暂不支持解包或重写。".into());
                } else {
                    notes.push("已是 PSP/PSV 实机 PBP 封包；可到「PSP 封面设计」无损更换图标与背景。".into());
                }
            }
            ContainerFormat::BinCue => {
                targets.push("chd".into());
                targets.push("pbp".into());
                if bin_count > 1 {
                    targets.push("bin_cue_merge".into());
                    notes.push(format!("检测到 {bin_count} 个零散音轨 BIN，可一键合并为清爽单 BIN + CUE。"));
                }
                rec = Some("chd".into());
            }
            _ => {
                targets.push("chd".into());
                targets.push("pbp".into());
                targets.push("bin_cue".into());
                rec = Some("chd".into());
            }
        },
        Platform::Ps2Cd => match format {
            ContainerFormat::Chd => {
                targets.push("bin_cue".into());
                if !is_multi_track && !is_mode2_form2 {
                    targets.push("iso".into());
                } else {
                    notes.push("该 PS2 CD 含多轨或 Mode2 Form2 扇区，已禁用直转 ISO 以免丢失音轨，请使用 BIN + CUE。".into());
                }
                rec = Some("bin_cue".into());
            }
            ContainerFormat::BinCue => {
                targets.push("chd".into());
                if bin_count > 1 {
                    targets.push("bin_cue_merge".into());
                }
                rec = Some("chd".into());
            }
            _ => {
                targets.push("chd".into());
                targets.push("bin_cue".into());
                rec = Some("chd".into());
            }
        },
        Platform::Ps2Dvd => match format {
            ContainerFormat::Chd => {
                targets.push("zso".into());
                targets.push("iso".into());
                rec = Some("zso".into());
            }
            ContainerFormat::Zso => {
                targets.push("chd".into());
                targets.push("iso".into());
                rec = Some("chd".into());
            }
            ContainerFormat::Cso | ContainerFormat::Dax => {
                targets.push("chd".into());
                targets.push("zso".into());
                targets.push("iso".into());
                rec = Some("chd".into());
            }
            ContainerFormat::Iso => {
                targets.push("chd".into());
                targets.push("zso".into());
                rec = Some("chd".into());
            }
            _ => {
                targets.push("chd".into());
                targets.push("zso".into());
                targets.push("iso".into());
                rec = Some("chd".into());
            }
        },
        Platform::Psp => match format {
            ContainerFormat::Chd => {
                targets.push("iso".into());
                targets.push("cso".into());
                targets.push("zso".into());
                rec = Some("iso".into());
            }
            ContainerFormat::Iso => {
                targets.push("chd".into());
                targets.push("cso".into());
                targets.push("zso".into());
                rec = Some("chd".into());
            }
            ContainerFormat::Cso => {
                targets.push("chd".into());
                targets.push("zso".into());
                targets.push("iso".into());
                rec = Some("chd".into());
            }
            ContainerFormat::Zso => {
                targets.push("chd".into());
                targets.push("cso".into());
                targets.push("iso".into());
                rec = Some("chd".into());
            }
            ContainerFormat::Dax => {
                targets.push("chd".into());
                targets.push("cso".into());
                targets.push("zso".into());
                targets.push("iso".into());
                rec = Some("iso".into());
            }
            ContainerFormat::PbpPsp | ContainerFormat::PkgPsp => {
                targets.push("iso".into());
                targets.push("chd".into());
                targets.push("cso".into());
                targets.push("zso".into());
                rec = Some("iso".into());
            }
            _ => {
                targets.push("chd".into());
                targets.push("iso".into());
                targets.push("cso".into());
                targets.push("zso".into());
                rec = Some("chd".into());
            }
        },
        Platform::Ps3 => match format {
            ContainerFormat::Ps3Folder => {
                targets.push("ps3_decrypt_iso".into());
                rec = Some("ps3_decrypt_iso".into());
            }
            ContainerFormat::Chd => {
                targets.push("iso".into());
                rec = Some("iso".into());
            }
            _ => {
                if is_encrypted {
                    targets.push("ps3_decrypt_iso".into());
                    targets.push("chd".into());
                    rec = Some("ps3_decrypt_iso".into());
                    notes.push("检测到加密 PS3 ISO，可一键解密（自动查找内置库/同目录 .dkey）。".into());
                } else {
                    targets.push("chd".into());
                    rec = Some("chd".into());
                }
            }
        },
        Platform::Unknown => {
            rec = None;
        }
    }

    (targets, rec, notes)
}

/// Parse CUE sheet into `(track_file, track_mode, first_sector_lba)` for the first data track.
fn parse_cue_first_data_track(cue_path: &Path) -> Option<(PathBuf, String, u64)> {
    static FILE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"(?i)^\s*FILE\s+(?:"([^"]+)"|(\S+))\s+BINARY\s*$"#).unwrap());
    static TRACK_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)^\s*TRACK\s+\d+\s+(\S+)\s*$").unwrap());
    static INDEX_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)^\s*INDEX\s+01\s+(\d+):(\d+):(\d+)\s*$").unwrap());

    let dir = cue_path.parent().unwrap_or_else(|| Path::new("."));
    let content = fs::read(cue_path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .ok()?;

    let mut cur_file: Option<PathBuf> = None;
    let mut cur_mode: Option<String> = None;
    for line in content.lines() {
        if let Some(cap) = FILE_RE.captures(line) {
            let name = cap.get(1).or_else(|| cap.get(2)).map(|m| m.as_str()).unwrap_or("");
            cur_file = Some(if Path::new(name).is_absolute() {
                PathBuf::from(name)
            } else {
                dir.join(name)
            });
            cur_mode = None;
        } else if let Some(cap) = TRACK_RE.captures(line) {
            cur_mode = Some(cap[1].to_ascii_uppercase());
        } else if let Some(cap) = INDEX_RE.captures(line) {
            if let (Some(ref f), Some(ref m)) = (&cur_file, &cur_mode) {
                if matches!(m.as_str(), "MODE1/2048" | "MODE2/2336" | "MODE1/2352" | "MODE2/2352") {
                    let mm = cap[1].parse::<u64>().unwrap_or(0);
                    let ss = cap[2].parse::<u64>().unwrap_or(0);
                    let ff = cap[3].parse::<u64>().unwrap_or(0);
                    let first_sector = (mm * 60 + ss) * 75 + ff;
                    return Some((f.clone(), m.clone(), first_sector));
                }
            }
        }
    }
    None
}

/// Detect whether a file carries a Nero `NER5` / `NERO` footer magic regardless of extension.
fn has_nrg_footer_magic(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
    if len < 12 || f.seek(SeekFrom::End(-12)).is_err() {
        return false;
    }
    let mut tail = [0u8; 12];
    if f.read_exact(&mut tail).is_err() {
        return false;
    }
    &tail[0..4] == b"NER5" || &tail[4..8] == b"NERO"
}

fn probe_gdi_first_data_track(gdi_path: &Path) -> Option<(PathBuf, usize, usize, &'static str, IsoProbeResult)> {
    let dir = gdi_path.parent().unwrap_or_else(|| Path::new("."));
    let content = fs::read_to_string(gdi_path).ok()?;
    for line in content.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 5 {
            let fname = parts[4].trim_matches('"');
            let fp = dir.join(fname);
            if fp.is_file() {
                if let Ok(mut f) = File::open(&fp) {
                    if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, 0, 0) {
                        let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                        let mut sr = FileSectorSource {
                            file: &mut f,
                            base_offset: 0,
                            first_sector: 0,
                            sector_size: ss,
                            data_off: doff,
                            total_len,
                        };
                        if let Some(res) = probe_iso9660(&mut sr) {
                            return Some((fp, ss, doff, mode, res));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Detect whether a directory is a PS3 JB Folder (contains `PS3_GAME/PARAM.SFO` or `PS3_DISC.SFB`).
pub fn is_ps3_jb_folder(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    dir.join("PS3_GAME").join("PARAM.SFO").is_file() || dir.join("PS3_DISC.SFB").is_file()
}

/// Recursively compute total size of regular files inside a directory, skipping symlinks/junctions.
fn compute_dir_size(dir: &Path, depth: usize) -> u64 {
    if depth > 32 {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(compute_dir_size(&p, depth + 1));
        }
    }
    total
}

/// Best-effort `TITLE_ID` fallback parser for `PS3_DISC.SFB` when `PARAM.SFO` is absent.
fn parse_ps3_disc_sfb_title_id(path: &Path) -> Option<String> {
    let data = fs::read(path).ok()?;
    if data.len() < 0x240 || &data[0..4] != b".SFB" {
        return None;
    }
    for off in (0x20..0x200.min(data.len().saturating_sub(24))).step_by(0x20) {
        let key = &data[off..off + 16];
        if key.starts_with(b"TITLE_ID\0") {
            let val_off = u32::from_be_bytes(data[off + 16..off + 20].try_into().ok()?) as usize;
            let val_len = u32::from_be_bytes(data[off + 20..off + 24].try_into().ok()?) as usize;
            if val_off < data.len() && val_len > 0 {
                let end = val_off.saturating_add(val_len).min(data.len());
                let raw = String::from_utf8_lossy(&data[val_off..end]);
                let id = raw.trim_end_matches('\0').trim().to_string();
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
    }
    None
}

fn probe_ps3_folder(dir: &Path) -> DiscInfo {
    let file_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "PS3_GAME".to_string());
    let size_bytes = compute_dir_size(dir, 0);
    let sfo_path = dir.join("PS3_GAME").join("PARAM.SFO");
    let sfb_path = dir.join("PS3_DISC.SFB");

    let (title, mut disc_id) = if sfo_path.is_file() {
        fs::read(&sfo_path)
            .ok()
            .map(|b| parse_param_sfo(&b))
            .unwrap_or((None, None))
    } else {
        (None, None)
    };
    if disc_id.is_none() && sfb_path.is_file() {
        disc_id = parse_ps3_disc_sfb_title_id(&sfb_path);
    }

    let mut error = None;
    let mut notes = Vec::new();
    if !dir.join("PS3_GAME").is_dir() {
        error = Some("检测到 PS3_DISC.SFB 但缺少 PS3_GAME 子目录，无法封装为 ISO。".to_string());
    } else if !sfb_path.is_file() {
        notes.push("未检测到 PS3_DISC.SFB，将仅按 PS3_GAME 结构封装（部分实机加载器可能更偏好含 SFB 的完整目录）。".to_string());
    }

    let (targets, rec, extra_notes) = if error.is_none() {
        compute_targets(
            Platform::Ps3,
            ContainerFormat::Ps3Folder,
            1,
            false,
            false,
            false,
        )
    } else {
        (Vec::new(), None, Vec::new())
    };
    notes.extend(extra_notes);

    DiscInfo {
        id: uuid::Uuid::new_v4().to_string(),
        path: dir.to_string_lossy().to_string(),
        file_name,
        size_bytes,
        platform: Platform::Ps3,
        format: ContainerFormat::Ps3Folder,
        title,
        disc_id,
        sector_size: Some(2048),
        sector_mode: Some("ISO9660".to_string()),
        data_offset: 0,
        track_count: 1,
        bin_count: 1,
        is_mode2_form2: false,
        is_encrypted: false,
        is_multi_track: false,
        companion_files: Vec::new(),
        available_targets: targets,
        recommended_target: rec,
        disc_group_id: None,
        disc_number: None,
        disc_total: None,
        notes,
        error,
    }
}

pub fn probe_single_file(path: &Path) -> DiscInfo {
    let abs = path.to_path_buf();
    if is_ps3_jb_folder(&abs) {
        return probe_ps3_folder(&abs);
    }
    let file_name = abs
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = abs
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let size_bytes = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);

    let mut info = DiscInfo {
        id: uuid::Uuid::new_v4().to_string(),
        path: abs.to_string_lossy().to_string(),
        file_name,
        size_bytes,
        platform: Platform::Unknown,
        format: ContainerFormat::Unknown,
        title: None,
        disc_id: None,
        sector_size: None,
        sector_mode: None,
        data_offset: 0,
        track_count: 1,
        bin_count: 1,
        is_mode2_form2: false,
        is_encrypted: false,
        is_multi_track: false,
        companion_files: Vec::new(),
        available_targets: Vec::new(),
        recommended_target: None,
        disc_group_id: None,
        disc_number: None,
        disc_total: None,
        notes: Vec::new(),
        error: None,
    };

    if !abs.is_file() {
        info.error = Some("文件不存在或无法访问。".to_string());
        return info;
    }

    let mut magic = [0u8; 8];
    if let Ok(mut f) = File::open(&abs) {
        let _ = f.read(&mut magic);
    }

    // 1. CHD container (magic bytes first!)
    if &magic[0..8] == b"MComprHD" {
        info.format = ContainerFormat::Chd;
        match probe_chd_with_rom_converto(&abs) {
            Ok((_is_dvd, tracks, m2f2, iso_res)) => {
                info.track_count = tracks;
                info.is_multi_track = tracks > 1;
                info.is_mode2_form2 = m2f2;
                if let Some(res) = iso_res {
                    info.platform = res.platform;
                    info.title = res.title;
                    info.disc_id = res.disc_id;
                } else {
                    info.error = Some("未能从 CHD 内部读取到 PlayStation 特征文件，请确认该镜像是否属于 PS1 / PS2 / PSP / PS3。".into());
                }
            }
            Err(e) => {
                info.error = Some(e);
            }
        }
    }
    // 2. CSO / ZSO / DAX containers (magic bytes first, dual-layer real content probe!)
    else if &magic[0..4] == b"CISO" || &magic[0..4] == b"ZISO" || &magic[0..4] == b"DAX\0" {
        let is_zso = &magic[0..4] == b"ZISO";
        let is_dax = &magic[0..4] == b"DAX\0";
        info.format = if is_dax {
            ContainerFormat::Dax
        } else if is_zso {
            ContainerFormat::Zso
        } else {
            ContainerFormat::Cso
        };

        // Layer 1: zero-disk `rom-converto info --json` (checks `content.console` first!)
        let mut probed: Option<IsoProbeResult> = None;
        if let Ok(v) = call_rom_converto_info_json(&abs) {
            let uncomp_bytes = v
                .get("uncompressed_size")
                .and_then(|x| x.as_u64())
                .unwrap_or(size_bytes);
            probed = v
                .get("content")
                .and_then(|c| parse_rc_info_content(c, true, uncomp_bytes));
        }
        // Layer 2: on-demand random-access ISO9660 reader for CSO/ZSO
        if probed.is_none() && !is_dax {
            if let Ok(mut src) = CisoSectorSource::open(&abs, is_zso) {
                probed = probe_iso9660(&mut src);
            }
        }
        if let Some(res) = probed {
            info.platform = res.platform;
            info.title = res.title;
            info.disc_id = res.disc_id;
        } else {
            info.error = Some("未能读取该压缩镜像内部文件系统，请确认属于 PS2 DVD 或 PSP 游戏。".into());
        }
    }
    // 3. PBP container (PS1 classic vs PSP game; exact 1.0 PGD offsets!)
    else if &magic[0..4] == b"\0PBP" {
        if let Ok(mut f) = File::open(&abs) {
            let mut header = [0u8; 40];
            if f.read_exact(&mut header).is_ok() {
                let sfo_off = u32::from_le_bytes(header[8..12].try_into().unwrap()) as u64;
                let icon_off = u32::from_le_bytes(header[12..16].try_into().unwrap()) as u64;
                let psar_off = u32::from_le_bytes(header[36..40].try_into().unwrap()) as u64;
                if icon_off > sfo_off && icon_off - sfo_off <= 256 * 1024 {
                    let mut sfo = vec![0u8; (icon_off - sfo_off) as usize];
                    if f.seek(SeekFrom::Start(sfo_off)).is_ok() && f.read_exact(&mut sfo).is_ok() {
                        let (t, id) = parse_param_sfo(&sfo);
                        info.title = t;
                        info.disc_id = id;
                    }
                }
                let mut psar_hdr = [0u8; 16];
                if f.seek(SeekFrom::Start(psar_off)).is_ok() && f.read_exact(&mut psar_hdr).is_ok() {
                    if &psar_hdr[0..8] == b"NPUMDIMG" {
                        info.format = ContainerFormat::PbpPsp;
                        info.platform = Platform::Psp;
                    } else if psar_hdr.starts_with(b"PSISOIMG0000") || psar_hdr.starts_with(b"PSTITLEIMG") {
                        let is_multi = psar_hdr.starts_with(b"PSTITLEIMG");
                        info.format = ContainerFormat::PbpPs1;
                        info.platform = Platform::Ps1;
                        let pgd_off = psar_off + if is_multi { 0x200 } else { 0x400 };
                        let mut pgd_check = [0u8; 4];
                        if f.seek(SeekFrom::Start(pgd_off)).is_ok()
                            && f.read_exact(&mut pgd_check).is_ok()
                            && &pgd_check == b"\0PGD"
                        {
                            info.is_encrypted = true;
                        }
                    } else {
                        info.error = Some("未能识别 PBP DATA.PSAR 签名（仅支持未加密 PS1 / PSP EBOOT.PBP）。".into());
                    }
                }
            }
        }
    }
    // 4. PSN PKG
    else if &magic[0..4] == b"\x7FPKG" {
        info.format = ContainerFormat::PkgPsp;
        info.platform = Platform::Psp;
        info.notes.push("PSN 安装包：支持直接解密提取为标准 PSP ISO。".into());
    }
    // 5. ECM compressed legacy image (1 MB in-memory prefix probe, no blind fallback)
    else if &magic[0..4] == b"ECM\0" {
        info.format = ContainerFormat::Ecm;
        match probe_ecm_prefix(&abs, 1024 * 1024) {
            Ok(prefix) => {
                if let Some((ss, doff, mode)) = detect_sector_geometry_mem(&prefix) {
                    info.sector_size = Some(ss as u32);
                    info.sector_mode = Some(mode.to_string());
                    let mut sr = MemSectorSource {
                        mem: &prefix,
                        sector_size: ss,
                        data_off: doff,
                    };
                    if let Some(res) = probe_iso9660(&mut sr) {
                        info.platform = res.platform;
                        info.title = res.title;
                        info.disc_id = res.disc_id;
                    }
                }
            }
            Err(e) => {
                info.error = Some(e);
            }
        }
        if info.platform == Platform::Unknown && info.error.is_none() {
            info.error = Some("未能从 ECM 镜像头部读取到 PlayStation 文件系统。".into());
        }
    }
    // 6. Nero NRG (footer magic `NER5`/`NERO` checked first, even if renamed!)
    else if ext == "nrg" || has_nrg_footer_magic(&abs) {
        info.format = ContainerFormat::Nrg;
        match parse_nrg_layout(&abs) {
            Ok(layout) => {
                info.data_offset = layout.data_offset;
                info.sector_size = Some(layout.sector_size);
                if let Ok(mut f) = File::open(&abs) {
                    if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, layout.data_offset, 0) {
                        info.sector_size = Some(ss as u32);
                        info.sector_mode = Some(mode.to_string());
                        let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                        let mut sr = FileSectorSource {
                            file: &mut f,
                            base_offset: layout.data_offset,
                            first_sector: 0,
                            sector_size: ss,
                            data_off: doff,
                            total_len,
                        };
                        if let Some(res) = probe_iso9660(&mut sr) {
                            info.platform = res.platform;
                            info.title = res.title;
                            info.disc_id = res.disc_id;
                        }
                    }
                }
            }
            Err(e) => {
                info.error = Some(e);
            }
        }
    }
    // 7. CUE sheet (respects `TRACK` mode & `INDEX 01` pregap sector offset!)
    else if ext == "cue" {
        info.format = ContainerFormat::BinCue;
        let refs = parse_cue_referenced_files(&abs);
        info.bin_count = refs.len().max(1) as u32;
        info.track_count = info.bin_count;
        info.is_multi_track = refs.len() > 1;
        info.companion_files = refs.iter().map(|p| p.to_string_lossy().to_string()).collect();
        info.size_bytes = refs
            .iter()
            .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
            .sum::<u64>()
            .max(size_bytes);

        let track_target = parse_cue_first_data_track(&abs)
            .or_else(|| refs.first().map(|p| (p.clone(), String::new(), 0)));

        if let Some((data_bin, _mode, first_sector)) = track_target {
            if let Ok(mut f) = File::open(&data_bin) {
                if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, 0, first_sector) {
                    info.sector_size = Some(ss as u32);
                    info.sector_mode = Some(mode.to_string());
                    let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    let mut sr = FileSectorSource {
                        file: &mut f,
                        base_offset: 0,
                        first_sector,
                        sector_size: ss,
                        data_off: doff,
                        total_len,
                    };
                    if let Some(res) = probe_iso9660(&mut sr) {
                        info.platform = res.platform;
                        info.title = res.title;
                        info.disc_id = res.disc_id;
                    }
                }
            } else {
                info.error = Some(format!("缺少 CUE 引用的音轨文件: {}", data_bin.display()));
            }
        }
    }
    // 8. CloneCD `.ccd`
    else if ext == "ccd" {
        info.format = ContainerFormat::ImgCcd;
        let comps = find_ccd_companions(&abs);
        let img_opt = comps
            .iter()
            .find(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("img")).unwrap_or(false))
            .cloned();
        info.companion_files = comps.iter().map(|p| p.to_string_lossy().to_string()).collect();
        if let Some(img) = img_opt {
            info.size_bytes = fs::metadata(&img).map(|m| m.len()).unwrap_or(size_bytes);
            if let Ok(mut f) = File::open(&img) {
                if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, 0, 0) {
                    info.sector_size = Some(ss as u32);
                    info.sector_mode = Some(mode.to_string());
                    let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    let mut sr = FileSectorSource {
                        file: &mut f,
                        base_offset: 0,
                        first_sector: 0,
                        sector_size: ss,
                        data_off: doff,
                        total_len,
                    };
                    if let Some(res) = probe_iso9660(&mut sr) {
                        info.platform = res.platform;
                        info.title = res.title;
                        info.disc_id = res.disc_id;
                    }
                }
            }
        } else {
            info.error = Some("缺少配套的 .img 镜像文件。".to_string());
        }
    }
    // 9. Alcohol 120% `.mds` / `.mdf`
    else if ext == "mds" || ext == "mdf" {
        info.format = ContainerFormat::MdfMds;
        let comps = find_mds_companions(&abs);
        info.companion_files = comps.iter().map(|p| p.to_string_lossy().to_string()).collect();
        let data_file = if ext == "mdf" {
            Some(abs.clone())
        } else {
            comps
                .iter()
                .find(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("mdf")).unwrap_or(false))
                .cloned()
        };
        if let Some(mdf) = data_file {
            info.size_bytes = fs::metadata(&mdf).map(|m| m.len()).unwrap_or(size_bytes);
            if let Ok(mut f) = File::open(&mdf) {
                if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, 0, 0) {
                    info.sector_size = Some(ss as u32);
                    info.sector_mode = Some(mode.to_string());
                    let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    let mut sr = FileSectorSource {
                        file: &mut f,
                        base_offset: 0,
                        first_sector: 0,
                        sector_size: ss,
                        data_off: doff,
                        total_len,
                    };
                    if let Some(res) = probe_iso9660(&mut sr) {
                        info.platform = res.platform;
                        info.title = res.title;
                        info.disc_id = res.disc_id;
                    }
                    if ss == 2448 {
                        info.notes.push("检测到 2448 字节 MDF（含子通道），转换时将自动无损剥离还原。".into());
                    }
                }
            }
        } else {
            info.error = Some("缺少配套的 .mdf 镜像文件。".to_string());
        }
    }
    // 10. TOC / GDI (inspect actual first data track when possible, never blindly assume PS1)
    else if ext == "toc" || ext == "gdi" {
        info.format = ContainerFormat::TocGdi;
        if ext == "gdi" {
            if let Some((_fp, ss, _doff, mode, res)) = probe_gdi_first_data_track(&abs) {
                info.sector_size = Some(ss as u32);
                info.sector_mode = Some(mode.to_string());
                info.platform = res.platform;
                info.title = res.title;
                info.disc_id = res.disc_id;
            }
        }
        if info.platform == Platform::Unknown {
            info.error = Some("未能从描述表读取到 PlayStation 平台特征（Dreamcast GDI 等非 PS 镜像暂不识别）。".into());
        }
    }
    // 11. Standard ISO / standalone RAW IMG / BIN
    else if matches!(ext.as_str(), "iso" | "img" | "bin") {
        if ext == "img" {
            let comps = find_ccd_companions(&abs);
            let has_ccd = comps.iter().any(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.eq_ignore_ascii_case("ccd"))
                    .unwrap_or(false)
            });
            if has_ccd {
                info.format = ContainerFormat::ImgCcd;
                info.companion_files = comps.iter().map(|p| p.to_string_lossy().to_string()).collect();
            } else {
                info.format = ContainerFormat::RawImg;
            }
        } else {
            info.format = ContainerFormat::Iso;
        }

        if let Ok(mut f) = File::open(&abs) {
            if let Some((ss, doff, mode)) = detect_sector_geometry(&mut f, 0, 0) {
                info.sector_size = Some(ss as u32);
                info.sector_mode = Some(mode.to_string());
                let total_len = f.metadata().map(|m| m.len()).unwrap_or(0);
                let mut sr = FileSectorSource {
                    file: &mut f,
                    base_offset: 0,
                    first_sector: 0,
                    sector_size: ss,
                    data_off: doff,
                    total_len,
                };
                if let Some(res) = probe_iso9660(&mut sr) {
                    info.platform = res.platform;
                    info.title = res.title;
                    info.disc_id = res.disc_id;
                }
                if info.platform == Platform::Ps3 {
                    info.is_encrypted = check_ps3_encrypted(&mut f);
                }
                if ext == "bin" && info.format == ContainerFormat::Iso {
                    info.format = ContainerFormat::RawImg;
                }
            }
        }
    }

    if info.error.is_none() {
        let (targets, rec, extra_notes) = compute_targets(
            info.platform,
            info.format,
            info.bin_count,
            info.is_encrypted,
            info.is_multi_track,
            info.is_mode2_form2,
        );
        info.available_targets = targets;
        info.recommended_target = rec;
        info.notes.extend(extra_notes);
    }

    if info.platform == Platform::Unknown && info.error.is_none() {
        info.error = Some("未识别为 PlayStation 平台镜像（支持 PS1 / PS2 / PSP / PS3）。".to_string());
    }

    info
}

static DISC_NUM_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[\s._\-\(\[【（]*(?:CD|DISC|DISK|第)\s*([1-5])\s*(?:碟|盘|张)?[\)\]】）]*").unwrap()
});

/// Automatically group 2..=5 continuous PS1 discs (starting at 1) in the same directory.
pub fn detect_disc_groups(items: &mut [DiscInfo]) {
    let mut buckets: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
    for (idx, item) in items.iter().enumerate() {
        if item.platform != Platform::Ps1 || item.error.is_some() {
            continue;
        }
        if item.format == ContainerFormat::PbpPs1 {
            continue;
        }
        let p = Path::new(&item.path);
        let dir = p
            .parent()
            .map(|d| d.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let stem = p
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        if let Some(cap) = DISC_NUM_RE.captures(&stem) {
            if let Ok(num) = cap[1].parse::<u32>() {
                let m = cap.get(0).unwrap();
                let mut base = String::new();
                base.push_str(&stem[..m.start()]);
                base.push_str(&stem[m.end()..]);
                let clean_base = base
                    .trim()
                    .trim_matches(|c: char| matches!(c, '-' | '_' | '.' | ' '))
                    .to_lowercase();
                if !clean_base.is_empty() {
                    let key = format!("{dir}|{clean_base}");
                    buckets.entry(key).or_default().push((idx, num));
                }
            }
        }
    }

    for (key, mut members) in buckets {
        members.sort_by_key(|m| m.1);
        members.dedup_by_key(|m| m.1);
        let n = members.len();
        if (2..=5).contains(&n) {
            let continuous = members.iter().enumerate().all(|(i, m)| m.1 == (i as u32) + 1);
            if continuous {
                let gid = format!("grp_{:x}", md5_like_hash(&key));
                for (idx, num) in members {
                    items[idx].disc_group_id = Some(gid.clone());
                    items[idx].disc_number = Some(num);
                    items[idx].disc_total = Some(n as u32);
                }
            }
        }
    }
}

fn md5_like_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Deduplicate companion files when the user drops a folder or selects both `.cue` and `.bin`.
pub fn deduplicate_input_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut claimed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut descriptors: Vec<PathBuf> = Vec::new();
    let mut others: Vec<PathBuf> = Vec::new();

    for p in paths {
        if p.is_dir() {
            others.push(p.clone());
            continue;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "cue" | "ccd" | "mds" => {
                descriptors.push(p.clone());
                if ext == "cue" {
                    for r in parse_cue_referenced_files(p) {
                        claimed.insert(r.to_string_lossy().to_lowercase());
                    }
                } else if ext == "ccd" {
                    for r in find_ccd_companions(p) {
                        claimed.insert(r.to_string_lossy().to_lowercase());
                    }
                } else if ext == "mds" {
                    for r in find_mds_companions(p) {
                        claimed.insert(r.to_string_lossy().to_lowercase());
                    }
                }
            }
            "sub" => {
                continue;
            }
            _ => others.push(p.clone()),
        }
    }

    let mut out = descriptors;
    for p in others {
        let key = p.to_string_lossy().to_lowercase();
        if !claimed.contains(&key) {
            out.push(p);
        }
    }
    out
}

pub fn scan_supported_files(dir: &Path) -> Vec<PathBuf> {
    if is_ps3_jb_folder(dir) {
        return vec![dir.to_path_buf()];
    }
    let mut found = Vec::new();
    fn walk(d: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        if depth > 6 {
            return;
        }
        let Ok(entries) = fs::read_dir(d) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with(".ps_temp") {
                    continue;
                }
                if is_ps3_jb_folder(&p) {
                    // Treat PS3 JB Folder as a single atomic item; do not recurse inside it.
                    out.push(p);
                    continue;
                }
                walk(&p, out, depth + 1);
            } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                let l = ext.to_ascii_lowercase();
                if matches!(
                    l.as_str(),
                    "iso" | "cue" | "bin" | "ccd" | "img" | "mds" | "mdf" | "nrg" | "ecm" | "chd" | "cso" | "zso" | "dax" | "pbp" | "pkg" | "toc" | "gdi"
                ) {
                    out.push(p);
                }
            }
        }
    }
    walk(dir, &mut found, 0);
    deduplicate_input_paths(&found)
}
