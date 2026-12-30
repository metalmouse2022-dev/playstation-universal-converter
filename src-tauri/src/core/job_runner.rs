use crate::core::cli_commands::{
    build_chd_compress_cmd, build_cso_decompress_cmd, build_cso_to_chd_cmd, build_cue_merge_cmd,
    build_cue_to_iso_cmd, build_extract_chd_cmd, build_iso_to_cso_cmd, build_makeps3iso_cmd,
    build_patch_apply_cmd, build_ps3_decrypt_cmd, build_psp_to_iso_cmd, build_psx_to_pbp_cmd,
    build_verify_command, resolve_output_dir, resolve_temp_root, sanitize_file_stem,
    target_output_extension, unique_output_path, JobOptions, JobRequest, ToolCommand,
};
use crate::core::disc_formats::{
    alias_or_copy_ascii, ccd_to_cue, create_dir_junction_ascii, decompress_ecm, extract_nrg,
    find_ccd_companions, find_mds_companions, has_non_ascii, make_ascii_cue_in_dir,
    parse_cue_referenced_files, remove_dir_junction_safe, strip_mdf_2448_to_2352,
    write_single_track_cue,
};
use crate::core::disc_probe::{ContainerFormat, DiscInfo, Platform};
use crate::core::runtime::resolve_tool;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static PCT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(\d{1,3}(?:\.\d+)?)\s*%").unwrap());

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub job_id: String,
    pub status: String, // "running" | "verifying" | "done" | "error" | "cancelled"
    pub progress: f32,
    pub stage: String,
    pub output_path: Option<String>,
    pub output_size: Option<u64>,
    pub log_line: Option<String>,
    pub error: Option<String>,
    pub trashed_source: bool,
}

pub struct ActiveJobControl {
    pub cancel: Arc<AtomicBool>,
    pub pid: Arc<Mutex<Option<u32>>>,
    pub temp_dir: PathBuf,
}

pub struct JobRegistry {
    pub active: Mutex<HashMap<String, Arc<ActiveJobControl>>>,
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
        }
    }
}

pub fn kill_process_tree(pid: u32) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("taskkill");
        cmd.args(["/F", "/T", "/PID", &pid.to_string()]);
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.output();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
    }
}

pub fn cleanup_job_temp_with_retry(job_temp: &Path) {
    // Always unlink any NTFS directory junction first so remove_dir_all can never touch user source data.
    remove_dir_junction_safe(&job_temp.join("work").join("ps3_src"));
    if job_temp.exists() {
        for _ in 0..12 {
            if fs::remove_dir_all(job_temp).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
    }
    // Remove parent `.ps_temp` folder if it is now completely empty
    if let Some(parent) = job_temp.parent() {
        if parent
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.eq_ignore_ascii_case(".ps_temp"))
            .unwrap_or(false)
        {
            let is_empty = fs::read_dir(parent)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(false);
            if is_empty {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}

pub fn cancel_job(registry: &JobRegistry, job_id: &str) {
    let ctrl = registry.active.lock().ok().and_then(|m| m.get(job_id).cloned());
    if let Some(c) = ctrl {
        c.cancel.store(true, Ordering::SeqCst);
        if let Some(pid) = *c.pid.lock().unwrap() {
            kill_process_tree(pid);
        }
    }
}

pub fn cancel_all_and_cleanup(registry: &JobRegistry) {
    let all: Vec<Arc<ActiveJobControl>> = registry
        .active
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    for c in &all {
        c.cancel.store(true, Ordering::SeqCst);
        if let Some(pid) = *c.pid.lock().unwrap() {
            kill_process_tree(pid);
        }
    }
    for c in &all {
        cleanup_job_temp_with_retry(&c.temp_dir);
    }
}

fn emit_event(app: &AppHandle, evt: JobEvent) {
    let _ = app.emit("job-progress", evt);
}

async fn read_chunk_cr_or_lf<R: AsyncRead + Unpin>(
    reader: &mut R,
    on_line: impl Fn(String),
) {
    let mut buf = [0u8; 4096];
    let mut acc: Vec<u8> = Vec::with_capacity(512);
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\r' || b == b'\n' {
                if !acc.is_empty() {
                    let s = String::from_utf8_lossy(&acc).trim().to_string();
                    acc.clear();
                    if !s.is_empty() {
                        on_line(s);
                    }
                }
            } else {
                acc.push(b);
                if acc.len() >= 1024 {
                    let s = String::from_utf8_lossy(&acc).trim().to_string();
                    acc.clear();
                    if !s.is_empty() {
                        on_line(s);
                    }
                }
            }
        }
    }
    if !acc.is_empty() {
        let s = String::from_utf8_lossy(&acc).trim().to_string();
        if !s.is_empty() {
            on_line(s);
        }
    }
}

fn parse_progress_line(line: &str) -> Option<f32> {
    let cap = PCT_RE.captures(line)?;
    let v = cap[1].parse::<f32>().ok()?;
    if (0.0..=100.0).contains(&v) {
        Some(v)
    } else {
        None
    }
}

pub async fn run_tool_command<F>(
    cmd_spec: &ToolCommand,
    ctrl: &ActiveJobControl,
    mut on_line: F,
) -> Result<(), String>
where
    F: FnMut(String, Option<f32>) + Send + 'static,
{
    if ctrl.cancel.load(Ordering::Relaxed) {
        return Err("任务已取消".to_string());
    }
    let (Some(exe), _) = resolve_tool(cmd_spec.tool) else {
        return Err(format!("找不到内置工具 {}，请确认工具完整。", cmd_spec.tool));
    };

    let mut cmd = Command::new(&exe);
    cmd.args(&cmd_spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ref cwd) = cmd_spec.cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} 失败: {e}", cmd_spec.tool))?;

    if let Some(pid) = child.id() {
        *ctrl.pid.lock().unwrap() = Some(pid);
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let t1 = stdout.map(|mut s| {
        let tx = tx.clone();
        tokio::spawn(async move {
            read_chunk_cr_or_lf(&mut s, move |line| {
                let _ = tx.send(line);
            })
            .await;
        })
    });
    let t2 = stderr.map(|mut s| {
        let tx = tx.clone();
        tokio::spawn(async move {
            read_chunk_cr_or_lf(&mut s, move |line| {
                let _ = tx.send(line);
            })
            .await;
        })
    });
    drop(tx);

    let mut tail_lines: Vec<String> = Vec::new();
    while let Some(line) = rx.recv().await {
        let pct = parse_progress_line(&line);
        if tail_lines.len() >= 12 {
            tail_lines.remove(0);
        }
        tail_lines.push(line.clone());
        on_line(line, pct);
    }
    if let Some(h) = t1 {
        let _ = h.await;
    }
    if let Some(h) = t2 {
        let _ = h.await;
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("等待 {} 退出失败: {e}", cmd_spec.tool))?;
    *ctrl.pid.lock().unwrap() = None;

    if ctrl.cancel.load(Ordering::Relaxed) {
        return Err("任务已取消".to_string());
    }
    if !status.success() {
        let snippet = tail_lines.join(" | ");
        return Err(format!(
            "{} 执行失败 (退出码 {:?}): {}",
            cmd_spec.tool,
            status.code(),
            if snippet.is_empty() {
                "无详细信息"
            } else {
                &snippet
            }
        ));
    }
    Ok(())
}

/// Move a file or directory across volumes cleanly (rename first, fallback copy+delete).
fn promote_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败: {e}"))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| format!("移动输出文件失败: {e}"))?;
    fs::remove_file(src).ok();
    Ok(())
}

/// Promote a staged CUE + all referenced BIN tracks together into `out_dir`, keeping unique names.
fn promote_cue_bundle(staged_cue: &Path, out_dir: &Path, base_stem: &str) -> Result<PathBuf, String> {
    let refs = parse_cue_referenced_files(staged_cue);
    let clean_stem = sanitize_file_stem(base_stem);
    let final_cue = unique_output_path(out_dir, &clean_stem, "cue", "");
    let final_stem = final_cue
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or(clean_stem);

    let cue_text = fs::read(staged_cue)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| format!("读取暂存 CUE 失败: {e}"))?;
    let mut updated_cue = cue_text.clone();

    for (idx, bin_path) in refs.iter().enumerate() {
        if !bin_path.is_file() {
            continue;
        }
        let orig_name = bin_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let new_bin_name = if refs.len() == 1 {
            format!("{final_stem}.bin")
        } else {
            format!("{final_stem} (Track {:02}).bin", idx + 1)
        };
        let dst_bin = out_dir.join(&new_bin_name);
        promote_file(bin_path, &dst_bin)?;
        updated_cue = updated_cue.replace(&orig_name, &new_bin_name);
    }

    fs::write(&final_cue, updated_cue.as_bytes()).map_err(|e| format!("写入最终 CUE 失败: {e}"))?;
    Ok(final_cue)
}

fn quick_verify_magic(target: &str, path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("输出文件不存在: {e}"))?;
    if meta.len() < 64 {
        return Err("输出文件异常过小，校验未通过。".to_string());
    }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hdr = [0u8; 4];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    match target {
        "pbp" if &hdr != b"\0PBP" => Err("输出 PBP 文件头无效。".to_string()),
        "cso" if &hdr != b"CISO" => Err("输出 CSO 文件头无效。".to_string()),
        "zso" if &hdr != b"ZISO" => Err("输出 ZSO 文件头无效。".to_string()),
        "ps3_decrypt_iso" => {
            use std::io::Seek;
            if meta.len() < 20 * 2048 {
                return Err("输出 PS3 ISO 体积异常过小，校验未通过。".to_string());
            }
            let mut pvd_magic = [0u8; 5];
            f.seek(std::io::SeekFrom::Start(16 * 2048 + 1))
                .map_err(|e| format!("读取 ISO 卷描述符失败: {e}"))?;
            f.read_exact(&mut pvd_magic)
                .map_err(|e| format!("读取 ISO 卷描述符失败: {e}"))?;
            if &pvd_magic != b"CD001" {
                return Err("输出 PS3 ISO 缺少有效 ISO9660 文件头（CD001），校验未通过。".to_string());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Prepare a clean playable input inside `work_dir` for uncommon disc formats (ECM, MDF, CCD, NRG, raw IMG).
async fn prepare_input_if_needed(
    disc: &DiscInfo,
    work_dir: &Path,
    ctrl: &ActiveJobControl,
    app: &AppHandle,
    job_id: &str,
) -> Result<(PathBuf, Option<PathBuf>, bool), String> {
    let src = PathBuf::from(&disc.path);
    match disc.format {
        ContainerFormat::Ecm => {
            let is_iso_like = disc.sector_size == Some(2048);
            let out_bin = work_dir.join(if is_iso_like { "unecm.iso" } else { "unecm.bin" });
            let cancel_arc = ctrl.cancel.clone();
            let app_c = app.clone();
            let jid = job_id.to_string();
            let src_c = src.clone();
            let dst_c = out_bin.clone();
            emit_event(
                app,
                JobEvent {
                    job_id: job_id.to_string(),
                    status: "running".into(),
                    progress: 0.0,
                    stage: "正在无损解包 ECM 镜像…".into(),
                    output_path: None,
                    output_size: None,
                    log_line: Some("内置 unECM 解码器启动（含 EDC 校验）".into()),
                    error: None,
                    trashed_source: false,
                },
            );
            tokio::task::spawn_blocking(move || {
                let mut last_sent = -5.0f32;
                decompress_ecm(
                    &src_c,
                    &dst_c,
                    |pct| {
                        if pct - last_sent >= 2.0 || pct >= 100.0 {
                            last_sent = pct;
                            emit_event(
                                &app_c,
                                JobEvent {
                                    job_id: jid.clone(),
                                    status: "running".into(),
                                    progress: pct * 0.35,
                                    stage: format!("正在无损解包 ECM ({pct:.0}%)…"),
                                    output_path: None,
                                    output_size: None,
                                    log_line: None,
                                    error: None,
                                    trashed_source: false,
                                },
                            );
                        }
                    },
                    &cancel_arc,
                )
            })
            .await
            .map_err(|e| e.to_string())??;

            if is_iso_like {
                Ok((out_bin, Some(work_dir.to_path_buf()), true))
            } else {
                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                let cue = work_dir.join("unecm.cue");
                write_single_track_cue("unecm.bin", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            }
        }
        ContainerFormat::MdfMds => {
            let mdf_path = if src
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.eq_ignore_ascii_case("mdf"))
                .unwrap_or(false)
            {
                src.clone()
            } else {
                find_mds_companions(&src)
                    .into_iter()
                    .find(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("mdf")).unwrap_or(false))
                    .ok_or_else(|| "找不到配套 .mdf 文件。".to_string())?
            };

            if disc.sector_size == Some(2448) {
                let out_bin = work_dir.join("mdf_clean.bin");
                let cancel_arc = ctrl.cancel.clone();
                let app_c = app.clone();
                let jid = job_id.to_string();
                let mdf_c = mdf_path.clone();
                let dst_c = out_bin.clone();
                emit_event(
                    app,
                    JobEvent {
                        job_id: job_id.to_string(),
                        status: "running".into(),
                        progress: 0.0,
                        stage: "正在剥离 MDF 2448 子通道…".into(),
                        output_path: None,
                        output_size: None,
                        log_line: Some("MDF 2448→2352 无损扇区剥离启动".into()),
                        error: None,
                        trashed_source: false,
                    },
                );
                tokio::task::spawn_blocking(move || {
                    let mut last_sent = -5.0f32;
                    strip_mdf_2448_to_2352(
                        &mdf_c,
                        &dst_c,
                        |pct| {
                            if pct - last_sent >= 2.0 || pct >= 100.0 {
                                last_sent = pct;
                                emit_event(
                                    &app_c,
                                    JobEvent {
                                        job_id: jid.clone(),
                                        status: "running".into(),
                                        progress: pct * 0.35,
                                        stage: format!("正在剥离 MDF 子通道 ({pct:.0}%)…"),
                                        output_path: None,
                                        output_size: None,
                                        log_line: None,
                                        error: None,
                                        trashed_source: false,
                                    },
                                );
                            }
                        },
                        &cancel_arc,
                    )
                })
                .await
                .map_err(|e| e.to_string())??;

                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                let cue = work_dir.join("mdf_clean.cue");
                write_single_track_cue("mdf_clean.bin", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            } else if disc.sector_size == Some(2048) {
                let alias = work_dir.join("input_mdf.iso");
                alias_or_copy_ascii(&mdf_path, &alias)?;
                Ok((alias, Some(work_dir.to_path_buf()), true))
            } else {
                let alias = work_dir.join("input_mdf.bin");
                alias_or_copy_ascii(&mdf_path, &alias)?;
                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                let cue = work_dir.join("input_mdf.cue");
                write_single_track_cue("input_mdf.bin", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            }
        }
        ContainerFormat::ImgCcd => {
            let comps = find_ccd_companions(&src);
            let ccd = if src.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("ccd")).unwrap_or(false) {
                src.clone()
            } else {
                comps
                    .iter()
                    .find(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("ccd")).unwrap_or(false))
                    .cloned()
                    .ok_or_else(|| "缺少配套 .ccd 文件。".to_string())?
            };
            let img = if src.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("img")).unwrap_or(false) {
                src.clone()
            } else {
                comps
                    .iter()
                    .find(|p| p.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("img")).unwrap_or(false))
                    .cloned()
                    .ok_or_else(|| "缺少配套 .img 文件。".to_string())?
            };

            if disc.sector_size == Some(2048) {
                let alias = work_dir.join("input_ccd.iso");
                alias_or_copy_ascii(&img, &alias)?;
                Ok((alias, Some(work_dir.to_path_buf()), true))
            } else {
                let alias = work_dir.join("input_ccd.img");
                alias_or_copy_ascii(&img, &alias)?;
                let cue = work_dir.join("input_ccd.cue");
                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                ccd_to_cue(&ccd, "input_ccd.img", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            }
        }
        ContainerFormat::RawImg => {
            if disc.sector_size == Some(2048) {
                let alias = work_dir.join("input_raw.iso");
                alias_or_copy_ascii(&src, &alias)?;
                Ok((alias, Some(work_dir.to_path_buf()), true))
            } else {
                let alias = work_dir.join("input_raw.bin");
                alias_or_copy_ascii(&src, &alias)?;
                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                let cue = work_dir.join("input_raw.cue");
                write_single_track_cue("input_raw.bin", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            }
        }
        ContainerFormat::Nrg => {
            let is_iso_like = disc.sector_size == Some(2048);
            let dst = work_dir.join(if is_iso_like { "nrg_out.iso" } else { "nrg_out.bin" });
            let cancel_arc = ctrl.cancel.clone();
            let app_c = app.clone();
            let jid = job_id.to_string();
            let src_c = src.clone();
            let dst_c = dst.clone();
            emit_event(
                app,
                JobEvent {
                    job_id: job_id.to_string(),
                    status: "running".into(),
                    progress: 0.0,
                    stage: "正在提取 NRG 光盘数据轨…".into(),
                    output_path: None,
                    output_size: None,
                    log_line: Some("内置 NRG 解析器启动".into()),
                    error: None,
                    trashed_source: false,
                },
            );
            tokio::task::spawn_blocking(move || {
                let mut last_sent = -5.0f32;
                extract_nrg(
                    &src_c,
                    &dst_c,
                    |pct| {
                        if pct - last_sent >= 2.0 || pct >= 100.0 {
                            last_sent = pct;
                            emit_event(
                                &app_c,
                                JobEvent {
                                    job_id: jid.clone(),
                                    status: "running".into(),
                                    progress: pct * 0.35,
                                    stage: format!("正在提取 NRG 数据轨 ({pct:.0}%)…"),
                                    output_path: None,
                                    output_size: None,
                                    log_line: None,
                                    error: None,
                                    trashed_source: false,
                                },
                            );
                        }
                    },
                    &cancel_arc,
                )
            })
            .await
            .map_err(|e| e.to_string())??;

            if is_iso_like {
                Ok((dst, Some(work_dir.to_path_buf()), true))
            } else {
                let mode = disc.sector_mode.as_deref().unwrap_or("MODE2/2352");
                let cue = work_dir.join("nrg_out.cue");
                write_single_track_cue("nrg_out.bin", mode, &cue)?;
                Ok((cue, Some(work_dir.to_path_buf()), false))
            }
        }
        ContainerFormat::BinCue => {
            if has_non_ascii(&src) {
                let ascii_cue = make_ascii_cue_in_dir(&src, work_dir)?;
                Ok((ascii_cue, Some(work_dir.to_path_buf()), false))
            } else {
                Ok((src.clone(), src.parent().map(|p| p.to_path_buf()), false))
            }
        }
        _ => {
            let is_iso = disc.format == ContainerFormat::Iso;
            Ok((src, None, is_iso))
        }
    }
}

/// Stage any input file as a pure-ASCII relative path (`work/<name>`) under `job_temp`
/// so `chdman.exe` 0.289 never encounters narrow-ANSI path issues on Windows.
fn stage_ascii_rel_for_chdman(
    input: &Path,
    job_temp: &Path,
    work_dir: &Path,
    ascii_name: &str,
) -> Result<PathBuf, String> {
    if let Ok(rel) = input.strip_prefix(job_temp) {
        if !has_non_ascii(rel) {
            return Ok(rel.to_path_buf());
        }
    }
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "cue" {
        let cue_path = make_ascii_cue_in_dir(input, work_dir)?;
        let rel = cue_path
            .strip_prefix(job_temp)
            .unwrap_or(cue_path.as_path())
            .to_path_buf();
        return Ok(rel);
    }
    let dst = work_dir.join(ascii_name);
    if dst != input {
        alias_or_copy_ascii(input, &dst)?;
    }
    let rel = dst
        .strip_prefix(job_temp)
        .unwrap_or(dst.as_path())
        .to_path_buf();
    Ok(rel)
}

#[derive(Debug, Default)]
pub struct GroupM3uState {
    pub expected: usize,
    pub base_name: String,
    pub out_dir: Option<PathBuf>,
    pub completed: Vec<(u32, PathBuf)>,
}

pub type GroupM3uTracker = Arc<Mutex<HashMap<String, GroupM3uState>>>;

fn write_group_m3u(out_dir: &Path, base_name: &str, mut entries: Vec<(u32, PathBuf)>) -> Result<PathBuf, String> {
    entries.sort_by_key(|(num, _)| *num);
    fs::create_dir_all(out_dir).map_err(|e| format!("创建 M3U 输出目录失败: {e}"))?;
    let m3u_path = unique_output_path(out_dir, base_name, "m3u", "");
    let mut lines = Vec::with_capacity(entries.len());
    for (_, p) in entries {
        let line = if p.parent() == Some(out_dir) {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.to_string_lossy().to_string())
        } else {
            p.to_string_lossy().to_string()
        };
        lines.push(line);
    }
    fs::write(&m3u_path, lines.join("\r\n").as_bytes())
        .map_err(|e| format!("写入自动 M3U 列表失败: {e}"))?;
    Ok(m3u_path)
}

pub async fn execute_single_job(
    app: AppHandle,
    registry: Arc<JobRegistry>,
    req: JobRequest,
    options: JobOptions,
    m3u_tracker: Option<GroupM3uTracker>,
) {
    let src_path = PathBuf::from(&req.disc.path);
    let out_dir = resolve_output_dir(&src_path, &options);
    let temp_root = resolve_temp_root(&out_dir, &options);
    let job_temp = temp_root.join(format!("job_{}", uuid::Uuid::new_v4().simple()));
    let work_dir = job_temp.join("work");
    let stage_out = job_temp.join("out");

    let ctrl = Arc::new(ActiveJobControl {
        cancel: Arc::new(AtomicBool::new(false)),
        pid: Arc::new(Mutex::new(None)),
        temp_dir: job_temp.clone(),
    });
    registry
        .active
        .lock()
        .unwrap()
        .insert(req.job_id.clone(), ctrl.clone());

    let result = async {
        fs::create_dir_all(&work_dir).map_err(|e| format!("无法创建临时工作目录: {e}"))?;
        fs::create_dir_all(&stage_out).map_err(|e| format!("无法创建临时输出目录: {e}"))?;

        let stem = req
            .group_base_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if req.disc.format == ContainerFormat::Ps3Folder {
                    src_path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "PS3_Game".to_string())
                } else {
                    src_path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "game".to_string())
                }
            });

        emit_event(
            &app,
            JobEvent {
                job_id: req.job_id.clone(),
                status: "running".into(),
                progress: 0.0,
                stage: "正在准备镜像与临时空间…".into(),
                output_path: None,
                output_size: None,
                log_line: None,
                error: None,
                trashed_source: false,
            },
        );

        let app_for_log = app.clone();
        let jid_for_log = req.job_id.clone();
        let make_logger = move |stage_label: String, base_pct: f32, span_pct: f32| {
            let app_c = app_for_log.clone();
            let jid_c = jid_for_log.clone();
            move |line: String, pct_opt: Option<f32>| {
                let p = pct_opt
                    .map(|v| (base_pct + v * (span_pct / 100.0)).min(98.0))
                    .unwrap_or(-1.0);
                emit_event(
                    &app_c,
                    JobEvent {
                        job_id: jid_c.clone(),
                        status: "running".into(),
                        progress: if p >= 0.0 { p } else { -1.0 },
                        stage: stage_label.clone(),
                        output_path: None,
                        output_size: None,
                        log_line: Some(line),
                        error: None,
                        trashed_source: false,
                    },
                );
            }
        };

        // Handle optional custom artwork from DesignerView for PS1 -> PBP
        let (icon0_file, pic1_file) = if req.target == "pbp" && options.use_custom_artwork {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD;
            let mut i_path = None;
            let mut p_path = None;
            if let Some(ref ib) = options.custom_icon_base64 {
                if let Ok(bytes) = b64.decode(ib) {
                    let f = work_dir.join("icon0.png");
                    if fs::write(&f, &bytes).is_ok() {
                        i_path = Some(f);
                    }
                }
            }
            if let Some(ref pb) = options.custom_pic1_base64 {
                if let Ok(bytes) = b64.decode(pb) {
                    let f = work_dir.join("pic1.png");
                    if fs::write(&f, &bytes).is_ok() {
                        p_path = Some(f);
                    }
                }
            }
            (i_path, p_path)
        } else {
            (None, None)
        };

        // Multi-disc PS1 combined PBP path (supports uncommon formats via per-disc preprocessing)
        let final_out_path: PathBuf = if req.target == "pbp"
            && (req.group_discs.as_ref().map(|g| g.len() >= 2).unwrap_or(false)
                || req.group_paths.as_ref().map(|g| g.len() >= 2).unwrap_or(false))
        {
            let m3u_path = work_dir.join("multidisc.m3u");
            let mut m3u_lines = Vec::new();
            if let Some(ref discs) = req.group_discs {
                for (i, d) in discs.iter().enumerate() {
                    let disc_work = work_dir.join(format!("disc_{}", i + 1));
                    fs::create_dir_all(&disc_work)
                        .map_err(|e| format!("无法创建第 {} 碟临时目录: {e}", i + 1))?;
                    let (mut prep_p, _, _) =
                        prepare_input_if_needed(d, &disc_work, &ctrl, &app, &req.job_id).await?;
                    let p_ext = prep_p
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if p_ext != "cue" && p_ext != "chd" {
                        // psx to-pbp requires .cue (raw 2352) or CD .chd
                        let rel_in = stage_ascii_rel_for_chdman(
                            &prep_p,
                            &job_temp,
                            &disc_work,
                            &format!("d{}_in.iso", i + 1),
                        )?;
                        let rel_chd = PathBuf::from(format!("work/disc_{}/stage.chd", i + 1));
                        let c_cmd = build_chd_compress_cmd(
                            Platform::Ps1,
                            &rel_in,
                            &rel_chd,
                            Some(job_temp.clone()),
                            false,
                            None,
                        );
                        run_tool_command(
                            &c_cmd,
                            &ctrl,
                            make_logger(
                                format!("正在预处理第 {}/{} 碟…", i + 1, discs.len()),
                                2.0 + (i as f32 * 25.0 / discs.len() as f32),
                                25.0 / discs.len() as f32,
                            ),
                        )
                        .await?;
                        prep_p = job_temp.join(rel_chd);
                    }
                    m3u_lines.push(prep_p.to_string_lossy().to_string());
                }
            } else {
                for p in req.group_paths.as_ref().unwrap() {
                    m3u_lines.push(p.clone());
                }
            }
            fs::write(&m3u_path, m3u_lines.join("\n").as_bytes())
                .map_err(|e| format!("写入合盘 M3U 失败: {e}"))?;

            let staged_pbp = stage_out.join("EBOOT.PBP");
            let cmd = build_psx_to_pbp_cmd(
                &m3u_path,
                &staged_pbp,
                options.custom_title.as_deref().or(Some(&stem)),
                icon0_file.as_deref(),
                pic1_file.as_deref(),
            );
            run_tool_command(&cmd, &ctrl, make_logger("正在合成多碟 EBOOT.PBP…".into(), 28.0, 66.0)).await?;
            if !staged_pbp.is_file() {
                return Err("多碟合盘未生成 EBOOT.PBP（可能缺少多碟密钥或输入格式不支持）。".to_string());
            }
            let target_dir = out_dir.join(sanitize_file_stem(&stem));
            fs::create_dir_all(&target_dir).map_err(|e| format!("创建合盘输出文件夹失败: {e}"))?;
            let final_pbp = target_dir.join("EBOOT.PBP");
            promote_file(&staged_pbp, &final_pbp)?;
            final_pbp
        } else {
            let (prep_input, prep_cwd, _prep_is_iso) =
                prepare_input_if_needed(&req.disc, &work_dir, &ctrl, &app, &req.job_id).await?;
            let base_pct = if matches!(
                req.disc.format,
                ContainerFormat::Ecm | ContainerFormat::Nrg | ContainerFormat::MdfMds
            ) {
                35.0
            } else {
                2.0
            };
            let span_pct = 92.0 - base_pct;

            match req.target.as_str() {
                "chd" => {
                    let staged = stage_out.join("output.chd");
                    let rel_out = PathBuf::from("out/output.chd");
                    let cmd = match req.disc.format {
                        ContainerFormat::Cso | ContainerFormat::Zso | ContainerFormat::Dax => {
                            build_cso_to_chd_cmd(req.disc.platform, &prep_input, &staged)
                        }
                        ContainerFormat::PbpPsp | ContainerFormat::PkgPsp => {
                            let tmp_iso = work_dir.join("psp_dec.iso");
                            let dec_cmd = build_psp_to_iso_cmd(&prep_input, &tmp_iso);
                            run_tool_command(
                                &dec_cmd,
                                &ctrl,
                                make_logger("正在从封包提取 PSP ISO…".into(), 2.0, 40.0),
                            )
                            .await?;
                            build_chd_compress_cmd(
                                Platform::Psp,
                                Path::new("work/psp_dec.iso"),
                                &rel_out,
                                Some(job_temp.clone()),
                                false,
                                None,
                            )
                        }
                        _ if req.disc.platform == Platform::Ps3 || req.disc.platform == Platform::Unknown => {
                            build_chd_compress_cmd(
                                req.disc.platform,
                                &prep_input,
                                &staged,
                                prep_cwd,
                                req.disc.is_encrypted,
                                options.ps3_key_file.as_deref(),
                            )
                        }
                        _ => {
                            let ascii_ext = prep_input
                                .extension()
                                .and_then(|e| e.to_str())
                                .map(|s| s.to_ascii_lowercase())
                                .unwrap_or_else(|| "iso".to_string());
                            let rel_in = stage_ascii_rel_for_chdman(
                                &prep_input,
                                &job_temp,
                                &work_dir,
                                &format!("chd_in.{ascii_ext}"),
                            )?;
                            build_chd_compress_cmd(
                                req.disc.platform,
                                &rel_in,
                                &rel_out,
                                Some(job_temp.clone()),
                                false,
                                None,
                            )
                        }
                    };
                    run_tool_command(
                        &cmd,
                        &ctrl,
                        make_logger("正在压缩生成 CHD 镜像…".into(), base_pct, span_pct),
                    )
                    .await?;
                    let final_p = unique_output_path(&out_dir, &stem, "chd", "");
                    promote_file(&staged, &final_p)?;
                    final_p
                }
                "pbp" => {
                    let staged = stage_out.join("EBOOT.PBP");
                    let mut pbp_input = prep_input.clone();
                    if req.disc.format == ContainerFormat::Iso || prep_input.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("iso")).unwrap_or(false) {
                        // psx to-pbp accepts .cue (raw 2352) or CD .chd; stage a temporary CD CHD via pure-ASCII relative paths
                        let rel_in = stage_ascii_rel_for_chdman(
                            &prep_input,
                            &job_temp,
                            &work_dir,
                            "ps1_in.iso",
                        )?;
                        let rel_chd = PathBuf::from("work/ps1_stage.chd");
                        let c_cmd = build_chd_compress_cmd(
                            Platform::Ps1,
                            &rel_in,
                            &rel_chd,
                            Some(job_temp.clone()),
                            false,
                            None,
                        );
                        run_tool_command(
                            &c_cmd,
                            &ctrl,
                            make_logger("正在预处理为标准 PS1 镜像…".into(), 5.0, 42.0),
                        )
                        .await?;
                        pbp_input = job_temp.join(rel_chd);
                    }
                    let cmd = build_psx_to_pbp_cmd(
                        &pbp_input,
                        &staged,
                        options.custom_title.as_deref().or(req.disc.title.as_deref()).or(Some(&stem)),
                        icon0_file.as_deref(),
                        pic1_file.as_deref(),
                    );
                    run_tool_command(
                        &cmd,
                        &ctrl,
                        make_logger("正在封包生成 EBOOT.PBP…".into(), base_pct, span_pct),
                    )
                    .await?;
                    let target_dir = out_dir.join(sanitize_file_stem(&stem));
                    fs::create_dir_all(&target_dir).map_err(|e| format!("创建 PBP 输出目录失败: {e}"))?;
                    let final_p = if target_dir.join("EBOOT.PBP").exists() {
                        unique_output_path(&target_dir, "EBOOT", "PBP", "_new")
                    } else {
                        target_dir.join("EBOOT.PBP")
                    };
                    promote_file(&staged, &final_p)?;
                    final_p
                }
                "bin_cue_merge" => {
                    let staged = stage_out.join("merged.cue");
                    let cmd = build_cue_merge_cmd(&prep_input, &staged);
                    run_tool_command(
                        &cmd,
                        &ctrl,
                        make_logger("正在合并多轨 BIN + CUE…".into(), base_pct, span_pct),
                    )
                    .await?;
                    promote_cue_bundle(&staged, &out_dir, &format!("{stem}_合并"))?
                }
                "bin_cue" => {
                    if req.disc.format == ContainerFormat::Chd {
                        let staged = stage_out.join("extracted.cue");
                        let rel_in = stage_ascii_rel_for_chdman(
                            &prep_input,
                            &job_temp,
                            &work_dir,
                            "chd_in.chd",
                        )?;
                        let cmd = build_extract_chd_cmd(
                            req.disc.platform,
                            "bin_cue",
                            &rel_in,
                            Path::new("out/extracted.cue"),
                            Some(job_temp.clone()),
                        );
                        run_tool_command(
                            &cmd,
                            &ctrl,
                            make_logger("正在解包 CHD 为 BIN + CUE…".into(), base_pct, span_pct),
                        )
                        .await?;
                        promote_cue_bundle(&staged, &out_dir, &stem)?
                    } else {
                        // Already prepared as clean .cue + .bin inside work_dir
                        promote_cue_bundle(&prep_input, &out_dir, &stem)?
                    }
                }
                "iso" => {
                    let is_direct_iso = matches!(
                        req.disc.format,
                        ContainerFormat::BinCue
                            | ContainerFormat::ImgCcd
                            | ContainerFormat::MdfMds
                            | ContainerFormat::RawImg
                            | ContainerFormat::Ecm
                            | ContainerFormat::Nrg
                    ) && prep_input
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.eq_ignore_ascii_case("iso"))
                        .unwrap_or(false);

                    if is_direct_iso {
                        let final_p = unique_output_path(&out_dir, &stem, "iso", "");
                        promote_file(&prep_input, &final_p)?;
                        final_p
                    } else if req.disc.format == ContainerFormat::Chd
                        && matches!(req.disc.platform, Platform::Ps1 | Platform::Ps2Cd)
                    {
                        // Two-step safe pipeline: CD CHD -> temporary CUE/BIN -> pure 2048B ISO
                        let rel_in = stage_ascii_rel_for_chdman(
                            &prep_input,
                            &job_temp,
                            &work_dir,
                            "chd_cd_in.chd",
                        )?;
                        let ext_cmd = build_extract_chd_cmd(
                            req.disc.platform,
                            "bin_cue",
                            &rel_in,
                            Path::new("work/cd_extract.cue"),
                            Some(job_temp.clone()),
                        );
                        run_tool_command(
                            &ext_cmd,
                            &ctrl,
                            make_logger("正在解包 CD CHD 轨道…".into(), base_pct, span_pct * 0.55),
                        )
                        .await?;
                        let staged_cue = work_dir.join("cd_extract.cue");
                        let staged = stage_out.join("output.iso");
                        let iso_cmd = build_cue_to_iso_cmd(&staged_cue, &staged);
                        run_tool_command(
                            &iso_cmd,
                            &ctrl,
                            make_logger(
                                "正在提取纯净 2048B ISO…".into(),
                                base_pct + span_pct * 0.55,
                                span_pct * 0.45,
                            ),
                        )
                        .await?;
                        let final_p = unique_output_path(&out_dir, &stem, "iso", "");
                        promote_file(&staged, &final_p)?;
                        final_p
                    } else {
                        let staged = stage_out.join("output.iso");
                        let cmd = match req.disc.format {
                            ContainerFormat::Chd => {
                                let rel_in = stage_ascii_rel_for_chdman(
                                    &prep_input,
                                    &job_temp,
                                    &work_dir,
                                    "chd_dvd_in.chd",
                                )?;
                                build_extract_chd_cmd(
                                    req.disc.platform,
                                    "iso",
                                    &rel_in,
                                    Path::new("out/output.iso"),
                                    Some(job_temp.clone()),
                                )
                            }
                            ContainerFormat::Cso | ContainerFormat::Zso | ContainerFormat::Dax => {
                                build_cso_decompress_cmd(&prep_input, &staged)
                            }
                            ContainerFormat::PbpPsp | ContainerFormat::PkgPsp => {
                                build_psp_to_iso_cmd(&prep_input, &staged)
                            }
                            _ => build_cue_to_iso_cmd(&prep_input, &staged),
                        };
                        run_tool_command(
                            &cmd,
                            &ctrl,
                            make_logger("正在还原为标准 ISO 镜像…".into(), base_pct, span_pct),
                        )
                        .await?;
                        let final_p = unique_output_path(&out_dir, &stem, "iso", "");
                        promote_file(&staged, &final_p)?;
                        final_p
                    }
                }
                "cso" | "zso" => {
                    let fmt = req.target.as_str();
                    let ext = target_output_extension(fmt);
                    let staged = stage_out.join(format!("output.{ext}"));
                    let cmd = match req.disc.format {
                        ContainerFormat::Chd => build_iso_to_cso_cmd(&prep_input, &staged, fmt, true),
                        ContainerFormat::Cso | ContainerFormat::Zso | ContainerFormat::Dax => {
                            let tmp_iso = work_dir.join("mid.iso");
                            let dec = build_cso_decompress_cmd(&prep_input, &tmp_iso);
                            run_tool_command(
                                &dec,
                                &ctrl,
                                make_logger("正在解压原压缩容器…".into(), 2.0, 42.0),
                            )
                            .await?;
                            build_iso_to_cso_cmd(&tmp_iso, &staged, fmt, false)
                        }
                        ContainerFormat::PbpPsp | ContainerFormat::PkgPsp => {
                            let tmp_iso = work_dir.join("psp_mid.iso");
                            let dec = build_psp_to_iso_cmd(&prep_input, &tmp_iso);
                            run_tool_command(
                                &dec,
                                &ctrl,
                                make_logger("正在从封包提取 PSP ISO…".into(), 2.0, 42.0),
                            )
                            .await?;
                            build_iso_to_cso_cmd(&tmp_iso, &staged, fmt, false)
                        }
                        _ => build_iso_to_cso_cmd(&prep_input, &staged, fmt, false),
                    };
                    run_tool_command(
                        &cmd,
                        &ctrl,
                        make_logger(format!("正在压缩为 {}…", fmt.to_ascii_uppercase()), base_pct, span_pct),
                    )
                    .await?;
                    let final_p = unique_output_path(&out_dir, &stem, ext, "");
                    promote_file(&staged, &final_p)?;
                    final_p
                }
                "ps3_decrypt_iso" => {
                    if req.disc.format == ContainerFormat::Ps3Folder {
                        let junction = work_dir.join("ps3_src");
                        let (in_arg, cmd_cwd, used_junction) = match create_dir_junction_ascii(&src_path, &junction) {
                            Ok(()) => (PathBuf::from("work/ps3_src"), Some(job_temp.clone()), true),
                            Err(e) if !has_non_ascii(&src_path) => {
                                let _ = e;
                                (src_path.clone(), Some(job_temp.clone()), false)
                            }
                            Err(e) => {
                                return Err(format!("无法为含中文路径的 PS3 文件夹创建临时联接: {e}"));
                            }
                        };
                        let staged = stage_out.join("output.iso");
                        let cmd = build_makeps3iso_cmd(&in_arg, Path::new("out/output.iso"), cmd_cwd);
                        let run_res = run_tool_command(
                            &cmd,
                            &ctrl,
                            make_logger("正在将 PS3 文件夹封装为明文解密 ISO…".into(), base_pct, span_pct),
                        )
                        .await;
                        if used_junction {
                            remove_dir_junction_safe(&junction);
                        }
                        run_res?;
                        let final_p = unique_output_path(&out_dir, &stem, "iso", "");
                        promote_file(&staged, &final_p)?;
                        final_p
                    } else {
                        let staged = stage_out.join("decrypted.iso");
                        let cmd = build_ps3_decrypt_cmd(&prep_input, &staged, options.ps3_key_file.as_deref());
                        run_tool_command(
                            &cmd,
                            &ctrl,
                            make_logger("正在解密 PS3 ISO…".into(), base_pct, span_pct),
                        )
                        .await?;
                        let final_p = unique_output_path(&out_dir, &stem, "iso", "_已解密");
                        promote_file(&staged, &final_p)?;
                        final_p
                    }
                }
                other => return Err(format!("不支持的目标格式: {other}")),
            }
        };

        // Verification stage
        let mut verified = false;
        if options.verify_after {
            emit_event(
                &app,
                JobEvent {
                    job_id: req.job_id.clone(),
                    status: "verifying".into(),
                    progress: 96.0,
                    stage: "正在校验输出文件完整性…".into(),
                    output_path: Some(final_out_path.to_string_lossy().to_string()),
                    output_size: None,
                    log_line: Some("开始完整性校验".into()),
                    error: None,
                    trashed_source: false,
                },
            );
            quick_verify_magic(&req.target, &final_out_path)?;
            let verify_cmd = if req.target == "chd" {
                let rel_v = stage_ascii_rel_for_chdman(
                    &final_out_path,
                    &job_temp,
                    &work_dir,
                    "verify_target.chd",
                )?;
                build_verify_command(&req.target, &rel_v, Some(job_temp.clone()))
            } else {
                build_verify_command(&req.target, &final_out_path, None)
            };
            if let Some(v_cmd) = verify_cmd {
                run_tool_command(
                    &v_cmd,
                    &ctrl,
                    make_logger("正在校验输出完整性…".into(), 96.0, 3.0),
                )
                .await?;
            }
            verified = true;
        }

        // Optional safe trash deletion ONLY after verified success
        let mut trashed = false;
        if options.delete_source_to_trash && verified {
            let mut to_trash: Vec<PathBuf> = vec![src_path.clone()];
            for comp in &req.disc.companion_files {
                let cp = PathBuf::from(comp);
                if cp.is_file() && cp != final_out_path && !to_trash.contains(&cp) {
                    to_trash.push(cp);
                }
            }
            if let Some(ref discs) = req.group_discs {
                for d in discs {
                    let dp = PathBuf::from(&d.path);
                    if dp.is_file() && dp != final_out_path && !to_trash.contains(&dp) {
                        to_trash.push(dp);
                    }
                    for comp in &d.companion_files {
                        let cp = PathBuf::from(comp);
                        if cp.is_file() && cp != final_out_path && !to_trash.contains(&cp) {
                            to_trash.push(cp);
                        }
                    }
                }
            } else if let Some(ref gp) = req.group_paths {
                for g in gp {
                    let gpath = PathBuf::from(g);
                    if gpath.is_file() && !to_trash.contains(&gpath) {
                        to_trash.push(gpath.clone());
                    }
                    if gpath.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("cue")).unwrap_or(false) {
                        for r in parse_cue_referenced_files(&gpath) {
                            if r.is_file() && !to_trash.contains(&r) {
                                to_trash.push(r);
                            }
                        }
                    }
                }
            }
            if trash::delete_all(&to_trash).is_ok() {
                trashed = true;
            }
        }

        Ok::<(PathBuf, bool), String>((final_out_path, trashed))
    }
    .await;

    registry.active.lock().unwrap().remove(&req.job_id);
    cleanup_job_temp_with_retry(&job_temp);

    match result {
        Ok((out_path, trashed)) => {
            // Auto-generate .m3u once the last disc in a CHD+M3U group finishes successfully
            let mut m3u_note: Option<String> = None;
            if req.create_m3u_after && req.target == "chd" {
                if let (Some(tracker), Some(gid)) = (&m3u_tracker, &req.disc.disc_group_id) {
                    let pending = {
                        let mut map = tracker.lock().unwrap();
                        if let Some(state) = map.get_mut(gid) {
                            let dnum = req.disc.disc_number.unwrap_or((state.completed.len() + 1) as u32);
                            state.completed.push((dnum, out_path.clone()));
                            if state.out_dir.is_none() {
                                state.out_dir = out_path.parent().map(|p| p.to_path_buf());
                            }
                            if state.completed.len() >= state.expected {
                                map.remove(gid)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(state) = pending {
                        if let Some(dir) = state.out_dir {
                            match write_group_m3u(&dir, &state.base_name, state.completed) {
                                Ok(mp) => {
                                    let fname = mp
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_else(|| "playlist.m3u".into());
                                    m3u_note = Some(format!("已自动生成 {fname}"));
                                }
                                Err(e) => {
                                    m3u_note = Some(format!("M3U 生成失败: {e}"));
                                }
                            }
                        }
                    }
                }
            }

            let out_size = fs::metadata(&out_path).map(|m| m.len()).ok();
            let mut stage_msg = if trashed {
                "转换并校验完成（原文件已移入回收站）".to_string()
            } else if options.verify_after {
                "转换并校验完成".to_string()
            } else {
                "转换完成".to_string()
            };
            if let Some(note) = m3u_note {
                stage_msg = format!("{stage_msg} · {note}");
            }

            emit_event(
                &app,
                JobEvent {
                    job_id: req.job_id,
                    status: "done".into(),
                    progress: 100.0,
                    stage: stage_msg,
                    output_path: Some(out_path.to_string_lossy().to_string()),
                    output_size: out_size,
                    log_line: None,
                    error: None,
                    trashed_source: trashed,
                },
            );
        }
        Err(e) => {
            let cancelled = ctrl.cancel.load(Ordering::Relaxed) || e.contains("已取消");
            emit_event(
                &app,
                JobEvent {
                    job_id: req.job_id,
                    status: if cancelled { "cancelled".into() } else { "error".into() },
                    progress: 0.0,
                    stage: if cancelled { "已取消并清理临时文件".into() } else { "转换失败".into() },
                    output_path: None,
                    output_size: None,
                    log_line: Some(e.clone()),
                    error: Some(e),
                    trashed_source: false,
                },
            );
        }
    }
}

pub async fn run_patch_job(
    app: AppHandle,
    registry: Arc<JobRegistry>,
    rom_path: PathBuf,
    patch_path: PathBuf,
    out_path: PathBuf,
) -> Result<String, String> {
    let out_dir = out_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let job_temp = out_dir
        .join(".ps_temp")
        .join(format!("patch_{}", uuid::Uuid::new_v4().simple()));
    let stage_out = job_temp.join("out");
    fs::create_dir_all(&stage_out).map_err(|e| format!("无法创建临时目录: {e}"))?;

    let ext = out_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin");
    let staged = stage_out.join(format!("patched.{ext}"));
    let job_id = format!("patch_{}", uuid::Uuid::new_v4().simple());
    let ctrl = Arc::new(ActiveJobControl {
        cancel: Arc::new(AtomicBool::new(false)),
        pid: Arc::new(Mutex::new(None)),
        temp_dir: job_temp.clone(),
    });
    registry.active.lock().unwrap().insert(job_id.clone(), ctrl.clone());

    let cmd = build_patch_apply_cmd(&rom_path, &patch_path, &staged);
    let app_c = app.clone();
    let res = run_tool_command(&cmd, &ctrl, move |line, pct| {
        let _ = app_c.emit(
            "patch-progress",
            serde_json::json!({ "line": line, "progress": pct }),
        );
    })
    .await;

    registry.active.lock().unwrap().remove(&job_id);
    if let Err(e) = res {
        cleanup_job_temp_with_retry(&job_temp);
        return Err(e);
    }

    let final_p = if out_path.exists() {
        let stem = out_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "patched".into());
        unique_output_path(&out_dir, &stem, ext, "")
    } else {
        out_path
    };
    let promote_res = promote_file(&staged, &final_p);
    cleanup_job_temp_with_retry(&job_temp);
    promote_res?;
    Ok(final_p.to_string_lossy().to_string())
}
