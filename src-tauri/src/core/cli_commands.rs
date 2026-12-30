use crate::core::disc_probe::{ContainerFormat, DiscInfo, Platform};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobOptions {
    pub output_dir: Option<String>,
    pub temp_dir: Option<String>,
    pub verify_after: bool,
    pub delete_source_to_trash: bool,
    pub ps3_key_file: Option<String>,
    pub concurrency: usize,
    pub use_custom_artwork: bool,
    pub custom_icon_base64: Option<String>,
    pub custom_pic1_base64: Option<String>,
    pub custom_title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRequest {
    pub job_id: String,
    pub disc: DiscInfo,
    pub target: String, // "chd" | "pbp" | "bin_cue" | "bin_cue_merge" | "iso" | "cso" | "zso" | "ps3_decrypt_iso"
    pub group_paths: Option<Vec<String>>, // Legacy fallback
    pub group_discs: Option<Vec<DiscInfo>>, // Full DiscInfo list for multi-disc PS1 combined PBP
    pub group_base_name: Option<String>,
    pub create_m3u_after: bool,
}

#[derive(Debug, Clone)]
pub struct ToolCommand {
    pub tool: &'static str, // "chdman.exe" | "rom-converto.exe" | "makeps3iso.exe"
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
}

pub fn sanitize_file_stem(name: &str) -> String {
    let invalid = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let cleaned: String = name
        .chars()
        .map(|c| if invalid.contains(&c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "game".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn target_output_extension(target: &str) -> &'static str {
    match target {
        "chd" => "chd",
        "pbp" => "pbp",
        "bin_cue" | "bin_cue_merge" => "cue",
        "iso" | "ps3_decrypt_iso" => "iso",
        "cso" => "cso",
        "zso" => "zso",
        _ => "bin",
    }
}

pub fn resolve_output_dir(src_path: &Path, options: &JobOptions) -> PathBuf {
    if let Some(dir) = options.output_dir.as_deref() {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    src_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn resolve_temp_root(out_dir: &Path, options: &JobOptions) -> PathBuf {
    if let Some(dir) = options.temp_dir.as_deref() {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join(".ps_temp");
        }
    }
    out_dir.join(".ps_temp")
}

/// Choose a non-colliding final output path inside `out_dir`.
pub fn unique_output_path(out_dir: &Path, base_stem: &str, ext: &str, suffix: &str) -> PathBuf {
    let clean = sanitize_file_stem(base_stem);
    let candidate = out_dir.join(format!("{clean}{suffix}.{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    for i in 2..=999 {
        let alt = out_dir.join(format!("{clean}{suffix} ({i}).{ext}"));
        if !alt.exists() {
            return alt;
        }
    }
    out_dir.join(format!("{clean}{suffix}_{}.{}", uuid::Uuid::new_v4().simple(), ext))
}

pub fn build_verify_command(target: &str, file_path: &Path, cwd: Option<PathBuf>) -> Option<ToolCommand> {
    match target {
        "chd" => Some(ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "verify".to_string(),
                "-i".to_string(),
                file_path.to_string_lossy().to_string(),
            ],
            cwd,
        }),
        "cso" | "zso" => Some(ToolCommand {
            tool: "rom-converto.exe",
            args: vec![
                "cso".to_string(),
                "verify".to_string(),
                "--full".to_string(),
                "--no-update-check".to_string(),
                file_path.to_string_lossy().to_string(),
            ],
            cwd,
        }),
        _ => None,
    }
}

pub fn build_chd_compress_cmd(
    platform: Platform,
    input: &Path,
    output: &Path,
    cwd: Option<PathBuf>,
    ps3_encrypted: bool,
    ps3_key_file: Option<&str>,
) -> ToolCommand {
    match platform {
        Platform::Ps1 | Platform::Ps2Cd => ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "createcd".to_string(),
                "-i".to_string(),
                input.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
                "-f".to_string(),
            ],
            cwd,
        },
        Platform::Ps2Dvd => ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "createdvd".to_string(),
                "-c".to_string(),
                "zlib".to_string(),
                "-i".to_string(),
                input.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
                "-f".to_string(),
            ],
            cwd,
        },
        Platform::Psp => ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "createdvd".to_string(),
                "-hs".to_string(),
                "2048".to_string(),
                "-i".to_string(),
                input.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
                "-f".to_string(),
            ],
            cwd,
        },
        Platform::Ps3 | Platform::Unknown => {
            let mut args = vec![
                "chd".to_string(),
                "compress".to_string(),
                "--no-update-check".to_string(),
                "-f".to_string(),
            ];
            if ps3_encrypted {
                args.push("--decrypt".to_string());
                if let Some(k) = ps3_key_file {
                    if !k.trim().is_empty() {
                        args.push("--key".to_string());
                        args.push(k.trim().to_string());
                    }
                }
            }
            args.push(input.to_string_lossy().to_string());
            args.push(output.to_string_lossy().to_string());
            ToolCommand {
                tool: "rom-converto.exe",
                args,
                cwd,
            }
        }
    }
}

pub fn build_cso_to_chd_cmd(platform: Platform, input: &Path, output: &Path) -> ToolCommand {
    let mut args = vec![
        "cso".to_string(),
        "to-chd".to_string(),
        "--no-update-check".to_string(),
        "-f".to_string(),
    ];
    if platform == Platform::Psp {
        args.push("--hunk-size".to_string());
        args.push("2048".to_string());
    }
    args.push(input.to_string_lossy().to_string());
    args.push(output.to_string_lossy().to_string());
    ToolCommand {
        tool: "rom-converto.exe",
        args,
        cwd: None,
    }
}

pub fn build_psx_to_pbp_cmd(
    input: &Path,
    output_pbp: &Path,
    title: Option<&str>,
    icon0: Option<&Path>,
    pic1: Option<&Path>,
) -> ToolCommand {
    let mut args = vec![
        "psx".to_string(),
        "to-pbp".to_string(),
        "--no-update-check".to_string(),
        "--on-conflict".to_string(),
        "overwrite".to_string(),
    ];
    if let Some(t) = title {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            args.push("--title".to_string());
            args.push(trimmed.to_string());
        }
    }
    if let Some(p) = icon0 {
        args.push("--icon0".to_string());
        args.push(p.to_string_lossy().to_string());
    }
    if let Some(p) = pic1 {
        args.push("--pic1".to_string());
        args.push(p.to_string_lossy().to_string());
    }
    args.push(input.to_string_lossy().to_string());
    args.push(output_pbp.to_string_lossy().to_string());
    ToolCommand {
        tool: "rom-converto.exe",
        args,
        cwd: None,
    }
}

pub fn build_extract_chd_cmd(
    platform: Platform,
    format_hint: &str,
    input: &Path,
    output: &Path,
    cwd: Option<PathBuf>,
) -> ToolCommand {
    let is_cd = matches!(platform, Platform::Ps1 | Platform::Ps2Cd) || format_hint == "bin_cue";
    if is_cd {
        ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "extractcd".to_string(),
                "-i".to_string(),
                input.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
                "-f".to_string(),
            ],
            cwd,
        }
    } else {
        ToolCommand {
            tool: "chdman.exe",
            args: vec![
                "extractdvd".to_string(),
                "-i".to_string(),
                input.to_string_lossy().to_string(),
                "-o".to_string(),
                output.to_string_lossy().to_string(),
                "-f".to_string(),
            ],
            cwd,
        }
    }
}

pub fn build_iso_to_cso_cmd(input: &Path, output: &Path, fmt: &str, from_chd: bool) -> ToolCommand {
    if from_chd {
        ToolCommand {
            tool: "rom-converto.exe",
            args: vec![
                "chd".to_string(),
                "to-cso".to_string(),
                "--no-update-check".to_string(),
                "--format".to_string(),
                fmt.to_string(),
                "-f".to_string(),
                input.to_string_lossy().to_string(),
                output.to_string_lossy().to_string(),
            ],
            cwd: None,
        }
    } else {
        ToolCommand {
            tool: "rom-converto.exe",
            args: vec![
                "cso".to_string(),
                "compress".to_string(),
                "--no-update-check".to_string(),
                "--format".to_string(),
                fmt.to_string(),
                "-f".to_string(),
                input.to_string_lossy().to_string(),
                output.to_string_lossy().to_string(),
            ],
            cwd: None,
        }
    }
}

pub fn build_cso_decompress_cmd(input: &Path, output: &Path) -> ToolCommand {
    ToolCommand {
        tool: "rom-converto.exe",
        args: vec![
            "cso".to_string(),
            "decompress".to_string(),
            "--no-update-check".to_string(),
            "-f".to_string(),
            input.to_string_lossy().to_string(),
            output.to_string_lossy().to_string(),
        ],
        cwd: None,
    }
}

pub fn build_psp_to_iso_cmd(input: &Path, output: &Path) -> ToolCommand {
    ToolCommand {
        tool: "rom-converto.exe",
        args: vec![
            "psp".to_string(),
            "to-iso".to_string(),
            "--no-update-check".to_string(),
            "-f".to_string(),
            input.to_string_lossy().to_string(),
            output.to_string_lossy().to_string(),
        ],
        cwd: None,
    }
}

pub fn build_cue_merge_cmd(input: &Path, output: &Path) -> ToolCommand {
    ToolCommand {
        tool: "rom-converto.exe",
        args: vec![
            "cue".to_string(),
            "merge".to_string(),
            "--no-update-check".to_string(),
            "-f".to_string(),
            input.to_string_lossy().to_string(),
            output.to_string_lossy().to_string(),
        ],
        cwd: None,
    }
}

pub fn build_cue_to_iso_cmd(input: &Path, output: &Path) -> ToolCommand {
    ToolCommand {
        tool: "rom-converto.exe",
        args: vec![
            "cue".to_string(),
            "to-iso".to_string(),
            "--no-update-check".to_string(),
            "-f".to_string(),
            input.to_string_lossy().to_string(),
            output.to_string_lossy().to_string(),
        ],
        cwd: None,
    }
}

pub fn build_ps3_decrypt_cmd(input: &Path, output: &Path, key_file: Option<&str>) -> ToolCommand {
    let mut args = vec![
        "ps3".to_string(),
        "decrypt".to_string(),
        "--no-update-check".to_string(),
        "-f".to_string(),
    ];
    if let Some(k) = key_file {
        if !k.trim().is_empty() {
            args.push("--key".to_string());
            args.push(k.trim().to_string());
        }
    }
    args.push(input.to_string_lossy().to_string());
    args.push(output.to_string_lossy().to_string());
    ToolCommand {
        tool: "rom-converto.exe",
        args,
        cwd: None,
    }
}

/// Build command to package a PS3 JB Folder into a plain decrypted single-file ISO using makeps3iso.
/// `-p0` outputs machine-readable `Percent done: XX%` lines for live progress tracking.
pub fn build_makeps3iso_cmd(
    input_dir: &Path,
    output_iso: &Path,
    cwd: Option<PathBuf>,
) -> ToolCommand {
    ToolCommand {
        tool: "makeps3iso.exe",
        args: vec![
            "-p0".to_string(),
            input_dir.to_string_lossy().to_string(),
            output_iso.to_string_lossy().to_string(),
        ],
        cwd,
    }
}

pub fn build_patch_apply_cmd(rom: &Path, patch: &Path, output: &Path) -> ToolCommand {
    ToolCommand {
        tool: "rom-converto.exe",
        args: vec![
            "patch".to_string(),
            "apply".to_string(),
            "--no-update-check".to_string(),
            "-f".to_string(),
            rom.to_string_lossy().to_string(),
            patch.to_string_lossy().to_string(),
            output.to_string_lossy().to_string(),
        ],
        cwd: None,
    }
}

pub fn format_label_for_verify(fmt: ContainerFormat) -> &'static str {
    match fmt {
        ContainerFormat::Iso => "ISO",
        ContainerFormat::Chd => "CHD",
        ContainerFormat::Cso => "CSO",
        ContainerFormat::Zso => "ZSO",
        ContainerFormat::PbpPs1 | ContainerFormat::PbpPsp => "PBP",
        _ => "DISC",
    }
}
