use ruzstd::StreamingDecoder;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

include!(concat!(env!("OUT_DIR"), "/embedded_bundle.rs"));

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub name: String,
    pub path: Option<String>,
    pub available: bool,
    pub source: String, // "external" | "embedded" | "missing"
    pub version_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub chdman: ToolInfo,
    pub rom_converto: ToolInfo,
    pub makeps3iso: ToolInfo,
    pub runtime_dir: String,
    pub embedded_hash: String,
}

pub fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("PSConvertRuntime").join(EMBEDDED_TOOLS_HASH)
}

fn external_bin_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.join("bin");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

/// Decode our minimal solid Zstd-19 PSPK frame into `(file_name, bytes)` pairs.
pub fn unpack_pspk_zst(pak_bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut decoder = StreamingDecoder::new(Cursor::new(pak_bytes))
        .map_err(|e| format!("初始化 Zstd 解压器失败: {e}"))?;
    let mut raw = Vec::with_capacity(40 * 1024 * 1024);
    decoder
        .read_to_end(&mut raw)
        .map_err(|e| format!("解压内置工具包失败: {e}"))?;

    if raw.len() < 8 || &raw[0..4] != b"PSPK" {
        return Err("内置工具包格式魔数无效。".to_string());
    }
    let count = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    let mut pos = 8usize;
    let mut out = Vec::with_capacity(count);

    for _ in 0..count {
        if pos + 2 > raw.len() {
            return Err("内置工具包条目头越界。".to_string());
        }
        let name_len = u16::from_le_bytes(raw[pos..pos + 2].try_into().unwrap()) as usize;
        pos += 2;
        if pos + name_len + 8 > raw.len() {
            return Err("内置工具包文件名或长度越界。".to_string());
        }
        let name = std::str::from_utf8(&raw[pos..pos + name_len])
            .map_err(|_| "内置工具包文件名编码无效。".to_string())?
            .to_string();
        pos += name_len;
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return Err("内置工具包包含非法路径。".to_string());
        }
        let data_len = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        if pos + data_len > raw.len() {
            return Err(format!("内置工具包条目 {name} 数据越界。"));
        }
        out.push((name, raw[pos..pos + data_len].to_vec()));
        pos += data_len;
    }
    Ok(out)
}

pub fn ensure_embedded_tools() -> Result<PathBuf, String> {
    let target = runtime_dir();
    let marker = target.join(".ready");
    let chdman_dst = target.join("chdman.exe");
    let rc_dst = target.join("rom-converto.exe");
    let mkps3_dst = target.join("makeps3iso.exe");

    if marker.is_file() && chdman_dst.is_file() && rc_dst.is_file() && mkps3_dst.is_file() {
        return Ok(target);
    }

    let pak_bytes = match EMBEDDED_TOOLS_PAK {
        Some(b) => b,
        None => return Ok(target),
    };

    fs::create_dir_all(&target).map_err(|e| format!("无法创建运行时目录: {e}"))?;

    let entries = unpack_pspk_zst(pak_bytes)?;
    for (file_name, buf) in entries {
        let out_path = target.join(&file_name);
        if out_path.is_file() {
            if let Ok(meta) = out_path.metadata() {
                if meta.len() == buf.len() as u64 {
                    continue;
                }
            }
        }
        let tmp_path = target.join(format!("{file_name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        {
            let mut f = File::create(&tmp_path).map_err(|e| format!("创建临时文件失败: {e}"))?;
            f.write_all(&buf).map_err(|e| format!("写入临时文件失败: {e}"))?;
            f.sync_all().ok();
        }
        if out_path.exists() {
            fs::remove_file(&out_path).ok();
        }
        if let Err(e) = fs::rename(&tmp_path, &out_path) {
            fs::remove_file(&tmp_path).ok();
            // Another instance may have just finished extracting it
            if !out_path.is_file() {
                return Err(format!("落盘 {file_name} 失败: {e}"));
            }
        }
    }

    fs::write(&marker, EMBEDDED_TOOLS_HASH).ok();
    Ok(target)
}

pub fn resolve_tool(file_name: &str) -> (Option<PathBuf>, &'static str) {
    if let Some(ext_dir) = external_bin_dir() {
        let p = ext_dir.join(file_name);
        if p.is_file() {
            return (Some(p), "external");
        }
    }
    if let Ok(dir) = ensure_embedded_tools() {
        let p = dir.join(file_name);
        if p.is_file() {
            return (Some(p), "embedded");
        }
    }
    (None, "missing")
}

pub fn get_tool_status() -> ToolStatus {
    let (chdman_path, chdman_src) = resolve_tool("chdman.exe");
    let (rc_path, rc_src) = resolve_tool("rom-converto.exe");
    let (mkps3_path, mkps3_src) = resolve_tool("makeps3iso.exe");
    ToolStatus {
        chdman: ToolInfo {
            name: "chdman".to_string(),
            path: chdman_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            available: chdman_path.is_some(),
            source: chdman_src.to_string(),
            version_hint: "MAME 0.289 (CHD CD/DVD 编解码与校验)".to_string(),
        },
        rom_converto: ToolInfo {
            name: "rom-converto".to_string(),
            path: rc_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            available: rc_path.is_some(),
            source: rc_src.to_string(),
            version_hint: "v0.28.0 (PBP/CSO/ZSO/CUE/PS3/补丁/探测引擎)".to_string(),
        },
        makeps3iso: ToolInfo {
            name: "makeps3iso".to_string(),
            path: mkps3_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            available: mkps3_path.is_some(),
            source: mkps3_src.to_string(),
            version_hint: "ps3iso-utils (PS3 文件夹封装为明文解密 ISO)".to_string(),
        },
        runtime_dir: runtime_dir().to_string_lossy().to_string(),
        embedded_hash: EMBEDDED_TOOLS_HASH.to_string(),
    }
}
