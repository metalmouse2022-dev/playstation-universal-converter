pub mod core;

use crate::core::cli_commands::{JobOptions, JobRequest};
use crate::core::disc_probe::{deduplicate_input_paths, detect_disc_groups, probe_single_file, scan_supported_files, DiscInfo};
use crate::core::game_artwork::{open_game_artwork, save_game_artwork, GameArtworkInfo};
use crate::core::job_runner::{cancel_all_and_cleanup, cancel_job, execute_single_job, run_patch_job, GroupM3uState, GroupM3uTracker, JobRegistry};
use crate::core::runtime::{get_tool_status as runtime_tool_status, ToolStatus};
use base64::Engine;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};
use tokio::sync::Semaphore;

pub struct AppState {
    pub registry: Arc<JobRegistry>,
}

#[tauri::command]
fn get_tool_status() -> ToolStatus {
    runtime_tool_status()
}

#[tauri::command]
async fn probe_files(paths: Vec<String>) -> Result<Vec<DiscInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let mut raw_paths: Vec<PathBuf> = Vec::new();
        for p in paths {
            let pb = PathBuf::from(&p);
            if pb.is_dir() {
                raw_paths.extend(scan_supported_files(&pb));
            } else if pb.is_file() {
                raw_paths.push(pb);
            }
        }
        let deduped = deduplicate_input_paths(&raw_paths);
        let mut infos: Vec<DiscInfo> = deduped.iter().map(|p| probe_single_file(p)).collect();
        detect_disc_groups(&mut infos);
        infos
    })
    .await
    .map_err(|e| format!("探测任务异常: {e}"))
}

#[tauri::command]
fn regroup_discs(mut discs: Vec<DiscInfo>) -> Vec<DiscInfo> {
    for d in &mut discs {
        d.disc_group_id = None;
        d.disc_number = None;
        d.disc_total = None;
    }
    detect_disc_groups(&mut discs);
    discs
}

#[tauri::command]
async fn scan_folder(folder: String) -> Result<Vec<DiscInfo>, String> {
    probe_files(vec![folder]).await
}

#[tauri::command]
async fn start_queue(
    app: AppHandle,
    state: State<'_, AppState>,
    requests: Vec<JobRequest>,
    options: JobOptions,
) -> Result<(), String> {
    let concurrency = options.concurrency.clamp(1, 4);
    let sem = Arc::new(Semaphore::new(concurrency));
    let reg = state.registry.clone();

    // Build shared tracker for any CHD+M3U multi-disc groups
    let mut group_map: HashMap<String, GroupM3uState> = HashMap::new();
    for req in &requests {
        if req.create_m3u_after && req.target == "chd" {
            if let Some(ref gid) = req.disc.disc_group_id {
                let entry = group_map.entry(gid.clone()).or_insert_with(|| GroupM3uState {
                    expected: 0,
                    base_name: req
                        .group_base_name
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "playlist".to_string()),
                    out_dir: None,
                    completed: Vec::new(),
                });
                entry.expected += 1;
            }
        }
    }
    let tracker: Option<GroupM3uTracker> = if group_map.is_empty() {
        None
    } else {
        Some(Arc::new(Mutex::new(group_map)))
    };

    for req in requests {
        let sem_c = sem.clone();
        let app_c = app.clone();
        let reg_c = reg.clone();
        let opt_c = options.clone();
        let trk_c = tracker.clone();
        tokio::spawn(async move {
            let Ok(_permit) = sem_c.acquire_owned().await else { return };
            execute_single_job(app_c, reg_c, req, opt_c, trk_c).await;
        });
    }
    Ok(())
}

#[tauri::command]
fn cancel_single_job(state: State<'_, AppState>, job_id: String) {
    cancel_job(&state.registry, &job_id);
}

#[tauri::command]
fn cancel_all_jobs(state: State<'_, AppState>) {
    cancel_all_and_cleanup(&state.registry);
}

#[tauri::command]
fn generate_m3u(disc_paths: Vec<String>, output_path: String) -> Result<String, String> {
    if disc_paths.len() < 2 {
        return Err("至少需要 2 个镜像文件才能生成 M3U 换盘列表。".to_string());
    }
    let out = PathBuf::from(&output_path);
    let out_dir = out.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(out_dir).map_err(|e| format!("创建目录失败: {e}"))?;

    let mut lines = Vec::new();
    for p in &disc_paths {
        let pb = PathBuf::from(p);
        let rel = if pb.parent() == Some(out_dir) {
            pb.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.clone())
        } else {
            p.clone()
        };
        lines.push(rel);
    }
    // Write UTF-8 without BOM + CRLF
    fs::write(&out, lines.join("\r\n").as_bytes()).map_err(|e| format!("写入 M3U 失败: {e}"))?;
    Ok(out.to_string_lossy().to_string())
}

#[tauri::command]
async fn apply_patch(
    app: AppHandle,
    state: State<'_, AppState>,
    rom_path: String,
    patch_path: String,
    output_path: String,
) -> Result<String, String> {
    let rom = PathBuf::from(&rom_path);
    let patch = PathBuf::from(&patch_path);
    let out = PathBuf::from(&output_path);
    if !rom.is_file() {
        return Err("原版镜像文件不存在。".to_string());
    }
    if !patch.is_file() {
        return Err("补丁文件不存在。".to_string());
    }
    if rom.to_string_lossy().eq_ignore_ascii_case(&out.to_string_lossy()) {
        return Err("为保护原版，输出文件不能与原版镜像同名同路径。".to_string());
    }
    run_patch_job(app, state.registry.clone(), rom, patch, out).await
}

#[tauri::command]
async fn open_artwork(path: String) -> Result<GameArtworkInfo, String> {
    tokio::task::spawn_blocking(move || open_game_artwork(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_artwork(
    app: AppHandle,
    src_path: String,
    dst_path: String,
    icon_base64: Option<String>,
    background_base64: Option<String>,
) -> Result<String, String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let icon_bytes = match icon_base64 {
        Some(s) if !s.is_empty() => Some(b64.decode(s).map_err(|e| format!("图标编码无效: {e}"))?),
        _ => None,
    };
    let bg_bytes = match background_base64 {
        Some(s) if !s.is_empty() => Some(b64.decode(s).map_err(|e| format!("背景编码无效: {e}"))?),
        _ => None,
    };

    tokio::task::spawn_blocking(move || {
        save_game_artwork(
            Path::new(&src_path),
            Path::new(&dst_path),
            icon_bytes.as_deref(),
            bg_bytes.as_deref(),
            |pct| {
                let _ = app.emit("artwork-progress", pct);
            },
        )?;
        Ok(dst_path)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn export_png_file(path: String, png_base64: String) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png_base64)
        .map_err(|e| format!("PNG 数据解析失败: {e}"))?;
    let p = PathBuf::from(&path);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).ok();
    }
    let tmp = p.with_extension(format!("png.{}.tmp", uuid::Uuid::new_v4().simple()));
    fs::write(&tmp, &bytes).map_err(|e| format!("写入 PNG 失败: {e}"))?;
    if p.exists() {
        fs::remove_file(&p).ok();
    }
    fs::rename(&tmp, &p).map_err(|e| {
        fs::remove_file(&tmp).ok();
        format!("保存 PNG 失败: {e}")
    })?;
    Ok(path)
}

#[tauri::command]
fn read_image_data_url(path: String) -> Result<String, String> {
    let pb = PathBuf::from(&path);
    let meta = fs::metadata(&pb).map_err(|e| format!("读取图片信息失败: {e}"))?;
    if !meta.is_file() {
        return Err("所选图片路径无效。".to_string());
    }
    if meta.len() > 64 * 1024 * 1024 {
        return Err("请使用不超过 64 MB 的图片文件。".to_string());
    }
    let bytes = fs::read(&pb).map_err(|e| format!("读取图片失败: {e}"))?;
    let mime = if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if bytes.len() >= 3 && &bytes[0..3] == b"\xFF\xD8\xFF" {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 4 && &bytes[0..4] == b"GIF8" {
        "image/gif"
    } else if bytes.len() >= 2 && &bytes[0..2] == b"BM" {
        "image/bmp"
    } else {
        return Err("不支持的图片格式（支持 PNG / JPG / WebP / GIF / BMP）。".to_string());
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:{mime};base64,{b64}"))
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    let pb = PathBuf::from(&path);
    let meta = fs::metadata(&pb).map_err(|e| format!("读取文字文件信息失败: {e}"))?;
    if !meta.is_file() {
        return Err("所选文字文件路径无效。".to_string());
    }
    if meta.len() > 16 * 1024 {
        return Err("请使用小于 16 KB 的标题文字文件。".to_string());
    }
    let bytes = fs::read(&pb).map_err(|e| format!("读取文字文件失败: {e}"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| "文字文件须为 UTF-8 编码。".to_string())?;
    let cleaned = text.trim_start_matches('\u{feff}').trim();
    Ok(cleaned.chars().take(500).collect())
}

#[tauri::command]
fn open_in_explorer(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    #[cfg(target_os = "windows")]
    {
        if p.is_file() {
            std::process::Command::new("explorer.exe")
                .args(["/select,", &p.to_string_lossy()])
                .spawn()
                .map_err(|e| e.to_string())?;
        } else if p.is_dir() {
            std::process::Command::new("explorer.exe")
                .arg(&p)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = p;
    }
    Ok(())
}

#[tauri::command]
fn get_system_fonts() -> Vec<String> {
    let mut fonts: BTreeSet<String> = BTreeSet::new();
    let defaults = [
        "Microsoft YaHei UI",
        "Microsoft YaHei",
        "SimHei",
        "KaiTi",
        "FangSong",
        "Segoe UI",
        "Arial",
        "Impact",
        "Georgia",
    ];
    for d in defaults {
        fonts.insert(d.to_string());
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(entries) = fs::read_dir(r"C:\Windows\Fonts") {
            let candidates = [
                ("msyh", "Microsoft YaHei"),
                ("simhei", "SimHei"),
                ("simsun", "SimSun"),
                ("deng", "DengXian"),
                ("kaiti", "KaiTi"),
                ("msjh", "Microsoft JhengHei"),
                ("bahnschrift", "Bahnschrift"),
                ("consola", "Consolas"),
                ("trebuc", "Trebuchet MS"),
                ("verdana", "Verdana"),
                ("tahoma", "Tahoma"),
            ];
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                for (prefix, family) in candidates {
                    if name.starts_with(prefix) {
                        fonts.insert(family.to_string());
                    }
                }
            }
        }
    }
    fonts.into_iter().collect()
}

pub fn run() {
    let registry = Arc::new(JobRegistry::default());
    let reg_for_events = registry.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState { registry })
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                #[cfg(target_os = "windows")]
                {
                    if window_vibrancy::apply_acrylic(&window, Some((14, 17, 26, 172))).is_err() {
                        let _ = window_vibrancy::apply_mica(&window, Some(true));
                    }
                }
            }
            // Pre-extract embedded tools in background so first drop feels instant
            std::thread::spawn(|| {
                let _ = crate::core::runtime::ensure_embedded_tools();
            });
            Ok(())
        })
        .on_window_event(move |_window, event| match event {
            WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => {
                cancel_all_and_cleanup(&reg_for_events);
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_tool_status,
            probe_files,
            regroup_discs,
            scan_folder,
            start_queue,
            cancel_single_job,
            cancel_all_jobs,
            generate_m3u,
            apply_patch,
            open_artwork,
            save_artwork,
            export_png_file,
            read_image_data_url,
            read_text_file,
            open_in_explorer,
            get_system_fonts,
        ])
        .build(tauri::generate_context!())
        .expect("error while building PlayStation万能转换姬 2.0");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { .. } | RunEvent::Exit => {
            if let Some(state) = app_handle.try_state::<AppState>() {
                cancel_all_and_cleanup(&state.registry);
            }
        }
        _ => {}
    });
}
