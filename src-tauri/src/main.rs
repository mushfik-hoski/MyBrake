#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod jobs;
mod mcp;
mod shot;

use base64::Engine;
use serde_json::{json, Value};
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, ShortcutState};

const NO_WINDOW: u32 = 0x0800_0000;

/// When true, closing the main window hides it to the tray so the screenshot shortcut keeps working.
static KEEP_RUNNING: AtomicBool = AtomicBool::new(false);
/// True once the tray icon exists, because only then is it safe to hide the window instead of quitting.
static HAS_TRAY: AtomicBool = AtomicBool::new(false);

/// The ffmpeg job started from the Tools window (convert, trim, compress, ...).
#[derive(Default)]
struct Tool {
    child: Mutex<Option<Arc<Mutex<Child>>>>,
    cancelled: AtomicBool,
}

/// The screenshot taken for the shot window: file, position and size in real pixels.
#[derive(Default)]
struct ShotInfo(Mutex<Option<Value>>);

#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(h: *mut c_void) -> i32;
    fn NtResumeProcess(h: *mut c_void) -> i32;
}

#[derive(Default)]
struct Running {
    child: Mutex<Option<Arc<Mutex<Child>>>>,
    cancelled: AtomicBool,
}

fn cli(app: &AppHandle) -> Result<PathBuf, String> {
    let p = app.path().resource_dir().map_err(|e| e.to_string())?.join("HandBrakeCLI.exe");
    if p.exists() { Ok(p) } else { Err("HandBrakeCLI is missing. Please reinstall MyBrake.".into()) }
}

fn presets_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| Path::new(&a).join("HandBrake").join("presets.json"))
}

/// Reads one video with `HandBrakeCLI --scan --json`.
#[tauri::command]
async fn probe(app: AppHandle, path: String) -> Result<Value, String> {
    let exe = cli(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let out = Command::new(exe)
            .args(["--scan", "--json", "-i", &path])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(NO_WINDOW)
            .output()
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let i = text.find("JSON Title Set:").ok_or("This file is not a video MyBrake can read")?;
        let set: Value = serde_json::Deserializer::from_str(&text[i + 15..])
            .into_iter::<Value>()
            .next()
            .ok_or("Could not read the video")?
            .map_err(|e| e.to_string())?;
        let title = set["TitleList"][0].clone();
        if title.is_null() {
            return Err("This file has no video in it".to_string());
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Ok(json!({ "title": title, "size": size }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reads %AppData%\HandBrake\presets.json. Read-only: this file is never written or deleted.
#[tauri::command]
fn user_presets() -> Value {
    let path = presets_file().filter(|p| p.exists());
    let data: Value = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let (mut custom, mut groups) = (vec![], vec![]);
    for folder in data["PresetList"].as_array().into_iter().flatten() {
        let kids: Vec<&Value> = if folder["Folder"].as_bool() == Some(true) {
            folder["ChildrenArray"].as_array().map(|a| a.iter().collect()).unwrap_or_default()
        } else {
            vec![folder]
        };
        let mut names = vec![];
        for p in kids {
            let Some(name) = p["PresetName"].as_str() else { continue };
            names.push(name.to_string());
            if p["Type"].as_i64() == Some(1) {
                let (angle, hflip) = parse_rotate(p["PictureRotate"].as_str().unwrap_or(""));
                custom.push(json!({ "name": name, "angle": angle, "hflip": hflip }));
            }
        }
        let gname = folder["PresetName"].as_str().unwrap_or("Presets");
        if !names.is_empty() {
            groups.push(json!({ "name": gname, "presets": names }));
        }
    }
    json!({ "path": path, "custom": custom, "groups": groups })
}

/// "270:1" (saved by the HandBrake app) or "angle=270:hflip=1" -> (270, 1)
fn parse_rotate(s: &str) -> (u32, u32) {
    let mut n = s.split(':').map(|p| p.rsplit('=').next().unwrap_or("").trim().parse::<u32>().unwrap_or(0));
    let angle = n.next().unwrap_or(0) % 360;
    (angle - angle % 90, n.next().unwrap_or(0).min(1))
}

/// "Encoding: task 1 of 1, 45.67 % (120.5 fps, avg 118.2 fps, ETA 00h01m10s)" -> (45.67, "1m 10s")
fn parse_progress(line: &str) -> Option<(f64, String)> {
    let rest = line.trim().strip_prefix("Encoding:")?;
    let p = rest.find(" %")?;
    let start = rest[..p].rfind(' ').map(|i| i + 1).unwrap_or(0);
    let pct: f64 = rest[start..p].parse().ok()?;
    let eta = rest.find("ETA ").and_then(|i| {
        let t = rest.get(i + 4..i + 13)?; // 00h01m10s
        let h: u32 = t.get(0..2)?.parse().ok()?;
        let m: u32 = t.get(3..5)?.parse().ok()?;
        let s: u32 = t.get(6..8)?.parse().ok()?;
        Some(if h > 0 { format!("{h}h {m:02}m") } else if m > 0 { format!("{m}m {s:02}s") } else { format!("{s}s") })
    });
    Some((pct, eta.unwrap_or_default()))
}

#[tauri::command]
fn encode(app: AppHandle, state: State<Running>, id: u64, args: Vec<String>) -> Result<(), String> {
    let mut slot = state.child.lock().unwrap();
    if slot.is_some() {
        return Err("Another video is already encoding".into());
    }
    let out_path = args.iter().position(|a| a == "-o").and_then(|i| args.get(i + 1)).cloned().ok_or("No output file")?;
    let mut child = Command::new(cli(&app)?)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().unwrap();
    let child = Arc::new(Mutex::new(child));
    *slot = Some(child.clone());
    state.cancelled.store(false, Ordering::SeqCst);
    drop(slot);

    std::thread::spawn(move || {
        let (mut buf, mut line, mut last) = ([0u8; 4096], Vec::<u8>::new(), -1.0f64);
        while let Ok(n) = stdout.read(&mut buf) {
            if n == 0 { break }
            for &b in &buf[..n] {
                if b != b'\r' && b != b'\n' { line.push(b); continue }
                if let Some((pct, eta)) = parse_progress(&String::from_utf8_lossy(&line)) {
                    if pct - last >= 0.1 {
                        last = pct;
                        let _ = app.emit("encode-progress", json!({ "id": id, "pct": pct, "eta": eta }));
                    }
                }
                line.clear();
            }
        }
        // stdout closed means the process is exiting, so this wait is short
        let exited_ok = child.lock().unwrap().wait().map(|s| s.success()).unwrap_or(false);
        let state = app.state::<Running>();
        *state.child.lock().unwrap() = None;
        let cancelled = state.cancelled.load(Ordering::SeqCst);
        // HandBrakeCLI can exit 0 when a job fails to start, so also check the file was written
        let wrote = std::fs::metadata(&out_path).map(|m| m.len() > 0).unwrap_or(false);
        let ok = exited_ok && wrote && !cancelled;
        if !ok {
            let _ = std::fs::remove_file(&out_path); // only the half-written output of this job
        }
        let _ = app.emit("encode-done", json!({ "id": id, "ok": ok, "cancelled": cancelled }));
    });
    Ok(())
}

#[tauri::command]
fn pause(state: State<Running>, on: bool) -> Result<(), String> {
    let slot = state.child.lock().unwrap();
    let child = slot.as_ref().ok_or("Nothing is encoding")?;
    let h = child.lock().unwrap().as_raw_handle() as *mut c_void;
    let r = unsafe { if on { NtSuspendProcess(h) } else { NtResumeProcess(h) } };
    if r == 0 { Ok(()) } else { Err(format!("Could not {} (code {r:#x})", if on { "pause" } else { "resume" })) }
}

fn kill(state: &Running) {
    if let Some(c) = state.child.lock().unwrap().as_ref() {
        state.cancelled.store(true, Ordering::SeqCst);
        let _ = c.lock().unwrap().kill();
    }
}

#[tauri::command]
fn cancel(state: State<Running>) {
    kill(&state);
}

#[tauri::command]
fn exists(path: String) -> bool {
    Path::new(&path).exists()
}

/// First name that is not taken: `base.ext`, `base (2).ext`, ... (never overwrites anything)
fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") }))
        .find(|p| !p.exists())
        .unwrap()
}

fn ffmpeg_exe(app: &AppHandle) -> Result<PathBuf, String> {
    let p = app.path().resource_dir().map_err(|e| e.to_string())?.join("ffmpeg.exe");
    if p.exists() { Ok(p) } else { Err("ffmpeg is missing. Please reinstall MyBrake.".into()) }
}

/// A small picture of the video at `at` seconds, for the preview when the video can't play in the window
/// (for example iPhone HEVC). Returns the temp file's path.
#[tauri::command]
async fn preview_frame(app: AppHandle, input: String, at: f64) -> Result<String, String> {
    let ffmpeg = ffmpeg_exe(&app)?;
    if !(at >= 0.0 && at.is_finite()) { return Err("Bad time".into()) }
    tauri::async_runtime::spawn_blocking(move || {
        let out = std::env::temp_dir().join("mybrake-preview.jpg");
        let ok = Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-ss", &at.to_string(), "-i", &input,
                   "-frames:v", "1", "-an", "-vf", "scale='min(960,iw)':-2", "-q:v", "4"])
            .arg(&out).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW)
            .status().map(|s| s.success()).unwrap_or(false);
        if ok && out.exists() { Ok(out.to_string_lossy().into_owned()) } else { Err("No preview".into()) }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Saves pictures from a video with ffmpeg. mode: "one" (the frame at `at` seconds) or "every".
/// Returns {path, count}: the picture, or the new folder that holds them.
#[tauri::command]
async fn extract_frames(app: AppHandle, input: String, mode: String, at: f64, format: String, out_dir: String) -> Result<Value, String> {
    let ffmpeg = ffmpeg_exe(&app)?;
    let ext = match format.as_str() { "png" => ".png", "jpg" => ".jpg", _ => return Err("Unknown picture format".into()) };
    if !(at >= 0.0 && at.is_finite()) { return Err("Bad time".into()) }
    tauri::async_runtime::spawn_blocking(move || {
        let dir = PathBuf::from(&out_dir);
        let stem = Path::new(&input).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "video".into());
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        let target;
        match mode.as_str() {
            "one" => {
                target = free_name(&dir, &format!("{stem}_frame_{at:.2}s"), ext);
                cmd.args(["-ss", &at.to_string(), "-i", &input, "-frames:v", "1", "-an"]);
                if ext == ".jpg" { cmd.args(["-q:v", "2"]); }
                cmd.arg(&target);
            }
            "every" => {
                target = free_name(&dir, &format!("{stem}_frames"), "");
                std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                cmd.args(["-i", &input, "-an", "-fps_mode", "passthrough"]);
                if ext == ".jpg" { cmd.args(["-q:v", "2"]); }
                cmd.arg(target.join(format!("frame_%05d{ext}")));
            }
            _ => return Err("Unknown mode".into()),
        }
        let out = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
        let count = if target.is_dir() { std::fs::read_dir(&target).map(|d| d.count()).unwrap_or(0) } else { target.exists() as usize };
        if !out.status.success() || count == 0 {
            if target.is_dir() && count == 0 { let _ = std::fs::remove_dir(&target); } // only the empty folder made for this job
            let msg = String::from_utf8_lossy(&out.stderr);
            return Err(msg.lines().last().filter(|l| !l.is_empty()).unwrap_or("No pictures were made (is the time past the end?)").to_string());
        }
        Ok(json!({ "path": target, "count": count }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Opens Explorer with the file or folder selected.
#[tauri::command]
fn reveal(path: String) {
    let _ = Command::new("explorer.exe").arg(format!("/select,{path}")).spawn();
}

/* ---------------- Tools window: ffmpeg jobs ---------------- */

/// "00:02:30.05" -> 150.05
fn parse_hms(s: &str) -> Option<f64> {
    let mut p = s.trim().split(':');
    let (h, m, sec) = (p.next()?.parse::<f64>().ok()?, p.next()?.parse::<f64>().ok()?, p.next()?.parse::<f64>().ok()?);
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Reads what `ffmpeg -i file` prints about a media file.
fn parse_info(t: &str) -> Value {
    let duration = t.find("Duration: ").and_then(|i| parse_hms(t.get(i + 10..i + 21)?)).unwrap_or(0.0);
    let (mut v, mut a) = (None::<&str>, None::<&str>);
    for l in t.lines() {
        let l = l.trim();
        if v.is_none() && l.contains("Video:") && !l.contains("attached pic") { v = Some(l); }
        if a.is_none() && l.contains("Audio:") { a = Some(l); }
    }
    let codec = |l: Option<&str>, key: &str| -> String {
        l.and_then(|l| l.split(key).nth(1))
            .and_then(|r| r.split(|c: char| c == ' ' || c == ',' || c == '(').next())
            .unwrap_or("")
            .to_string()
    };
    let (mut w, mut h) = (0u64, 0u64);
    if let Some(l) = v {
        for tok in l.split(", ") {
            let first = tok.split_whitespace().next().unwrap_or("");
            if let Some((x, y)) = first.split_once('x') {
                if let (Ok(x), Ok(y)) = (x.parse::<u64>(), y.parse::<u64>()) { if x > 0 && y > 0 { w = x; h = y; break; } }
            }
        }
    }
    let hdr = match v { Some(l) if l.contains("smpte2084") => "pq", Some(l) if l.contains("arib-std-b67") => "hlg", _ => "" };
    json!({ "duration": duration, "w": w, "h": h, "vcodec": codec(v, "Video: "), "acodec": codec(a, "Audio: "),
            "hasVideo": v.is_some(), "hasAudio": a.is_some(), "hdr": hdr })
}

/// Duration, size, codecs and HDR flag of a video, audio or picture file (read with ffmpeg).
fn media_info(ffmpeg: &Path, path: &str) -> Result<Value, String> {
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-nostdin", "-i", path])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).creation_flags(NO_WINDOW)
        .output().map_err(|e| e.to_string())?;
    let mut info = parse_info(&String::from_utf8_lossy(&out.stderr));
    if !info["hasVideo"].as_bool().unwrap_or(false) && !info["hasAudio"].as_bool().unwrap_or(false) {
        return Err("MyBrake cannot read this file".to_string());
    }
    info["size"] = json!(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
    Ok(info)
}

#[tauri::command]
async fn ffmpeg_info(app: AppHandle, path: String) -> Result<Value, String> {
    let ffmpeg = ffmpeg_exe(&app)?;
    tauri::async_runtime::spawn_blocking(move || media_info(&ffmpeg, &path)).await.map_err(|e| e.to_string())?
}

/// A free output name next to the input: `<name><suffix>.<ext>`, `<name><suffix> (2).<ext>`, ... Never overwrites.
fn out_path(input: &str, suffix: &str, ext: &str) -> String {
    let p = Path::new(input);
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    let ext = format!(".{}", ext.trim_start_matches('.'));
    free_name(&dir, &format!("{stem}{suffix}"), &ext).to_string_lossy().into_owned()
}

/// Runs ffmpeg once per entry in `passes` (two entries = two-pass encode). `{TMP}` in an argument becomes a
/// temp log path. Removes the output file if the job fails or is cancelled.
fn run_passes(ffmpeg: &Path, tool: &Tool, passes: &[Vec<String>], out: &str, duration: f64, progress: &dyn Fn(f64)) -> Result<(), String> {
    // take the name first, so two MyBrakes (the window and the AI mode) can never write to the same file
    std::fs::OpenOptions::new().write(true).create_new(true).open(out).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => "The output file already exists".to_string(),
        _ => format!("Cannot save in this folder: {e}"),
    })?;
    let log_name = format!("mybrake-pass-{}-", std::process::id());
    let log = std::env::temp_dir().join(&log_name).to_string_lossy().into_owned();
    let n = passes.len().max(1) as f64;
    let mut failure: Option<String> = None;
    for (i, pass) in passes.iter().enumerate() {
        if tool.cancelled.load(Ordering::SeqCst) { break; }
        let args: Vec<String> = pass.iter().map(|a| if a == "{TMP}" { log.clone() } else { a.clone() }).collect();
        let spawned = Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-progress", "pipe:1", "-nostats"])
            .args(&args)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW)
            .spawn();
        let mut child = match spawned { Ok(c) => c, Err(e) => { failure = Some(e.to_string()); break } };
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        *tool.child.lock().unwrap() = Some(child.clone());
        if tool.cancelled.load(Ordering::SeqCst) { stop_tool(tool); } // cancelled while ffmpeg was starting
        let err_thread = std::thread::spawn(move || { let mut s = String::new(); let _ = stderr.read_to_string(&mut s); s });
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok()) {
                if duration > 0.0 {
                    progress((i as f64 + (us / 1e6 / duration).clamp(0.0, 1.0)) / n * 100.0);
                }
            }
        }
        let ok = child.lock().unwrap().wait().map(|s| s.success()).unwrap_or(false);
        *tool.child.lock().unwrap() = None;
        let err = err_thread.join().unwrap_or_default();
        if !ok {
            failure = Some(err.lines().last().filter(|l| !l.is_empty()).unwrap_or("ffmpeg stopped").to_string());
            break;
        }
    }
    // only the pass-log files this job made
    if let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&log_name) { let _ = std::fs::remove_file(e.path()); }
        }
    }
    let wrote = std::fs::metadata(out).map(|m| m.len() > 0).unwrap_or(false);
    if tool.cancelled.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(out);
        return Err("Cancelled".to_string());
    }
    if failure.is_some() || !wrote {
        let _ = std::fs::remove_file(out); // the half-written file of this job (the name was free)
        return Err(failure.unwrap_or_else(|| "No file was made".to_string()));
    }
    Ok(())
}

/// Runs one tool on one file and returns the new file's path. The next attempt only runs if the one before failed.
fn run_tool(ffmpeg: &Path, tool: &Tool, kind: &str, input: &str, opts: &Value, progress: &dyn Fn(f64)) -> Result<String, String> {
    let job = jobs::plan(kind, input, opts, &media_info(ffmpeg, input)?)?;
    let mut result = Err("Nothing to do".to_string());
    for passes in &job.attempts {
        result = run_passes(ffmpeg, tool, passes, &job.out, job.duration, progress);
        if result.is_ok() || tool.cancelled.load(Ordering::SeqCst) { break; }
    }
    result.map(|_| job.out)
}

/// A job from the Tools window. Sends `tool-progress` {id, pct} and returns the new file's path.
#[tauri::command]
async fn ffmpeg_run(app: AppHandle, id: u64, kind: String, input: String, opts: Value) -> Result<String, String> {
    let ffmpeg = ffmpeg_exe(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let tool = app.state::<Tool>();
        if tool.child.lock().unwrap().is_some() { return Err("Another tool is already running".to_string()); }
        tool.cancelled.store(false, Ordering::SeqCst);
        run_tool(&ffmpeg, &tool, &kind, &input, &opts, &|pct| { let _ = app.emit("tool-progress", json!({ "id": id, "pct": pct })); })
    })
    .await
    .map_err(|e| e.to_string())?
}

fn stop_tool(tool: &Tool) {
    tool.cancelled.store(true, Ordering::SeqCst);
    if let Some(c) = tool.child.lock().unwrap().as_ref() { let _ = c.lock().unwrap().kill(); }
}

#[tauri::command]
fn tool_cancel(state: State<Tool>) {
    stop_tool(&state);
}

/// Where this app is installed, for the setup text of the AI apps.
#[tauri::command]
fn app_path() -> Result<String, String> {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string())
}

/* ---------------- Screenshot shortcut ---------------- */

/// The shot window is built once at start and kept hidden, so Ctrl+Shift+S can freeze the screen
/// at once instead of waiting for a new window to open.
fn build_shot_window(app: &AppHandle) -> Result<(), String> {
    WebviewWindowBuilder::new(app, "shot", WebviewUrl::App("shot.html".into()))
        .title("MyBrake screenshot")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .visible(false)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// pick = open straight into the colour picker (Alt+C)
fn start_shot(app: &AppHandle, pick: bool) -> Result<(), String> {
    let win = match app.get_webview_window("shot") {
        Some(w) => w,
        None => {
            build_shot_window(app)?;
            app.get_webview_window("shot").ok_or("Could not open the screenshot window")?
        }
    };
    if win.is_visible().unwrap_or(false) {
        let _ = win.set_focus();
        return Ok(());
    }
    let windows = shot::window_rects(); // before our own window can appear
    let cap = shot::capture_screen()?;
    let file = std::env::temp_dir().join("mybrake-shot.bmp");
    shot::write_bmp(&file, &cap)?;
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    *app.state::<ShotInfo>().0.lock().unwrap() = Some(json!({ "id": id, "pick": pick, "x": cap.x, "y": cap.y, "w": cap.w, "h": cap.h, "windows": windows }));
    let _ = win.emit("shot-begin", ()); // the page loads the picture, then asks to be shown (shot_show)
    Ok(())
}

#[tauri::command]
fn shot_bytes() -> Result<tauri::ipc::Response, String> {
    std::fs::read(std::env::temp_dir().join("mybrake-shot.bmp")).map(tauri::ipc::Response::new).map_err(|e| e.to_string())
}

#[tauri::command]
fn shot_show(app: AppHandle, state: State<ShotInfo>) {
    let info = state.0.lock().unwrap().clone();
    if let (Some(w), Some(i)) = (app.get_webview_window("shot"), info) {
        let n = |k: &str| i[k].as_i64().unwrap_or(0) as i32;
        let _ = w.set_position(PhysicalPosition::new(n("x"), n("y")));
        let _ = w.set_size(PhysicalSize::new(n("w").max(1) as u32, n("h").max(1) as u32));
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Which shortcut is really active, so the Tools window never names the wrong one.
#[tauri::command]
fn shot_shortcut(app: AppHandle) -> Value {
    let gs = app.global_shortcut();
    json!({ "shot": if gs.is_registered("super+c") { "Win+C" } else { "Ctrl+Shift+S" }, "pick": gs.is_registered("alt+c") })
}

/// Starts a screenshot (the shortcut does the same). Done off the UI thread so the window can be built.
#[tauri::command]
fn shot_start(app: AppHandle) {
    tauri::async_runtime::spawn(async move { let _ = start_shot(&app, false); });
}

#[tauri::command]
fn shot_info(state: State<ShotInfo>) -> Value {
    state.0.lock().unwrap().clone().unwrap_or(Value::Null)
}

#[tauri::command]
fn shot_close(app: AppHandle, state: State<ShotInfo>) {
    if let Some(w) = app.get_webview_window("shot") { let _ = w.hide(); }
    *state.0.lock().unwrap() = None;
    let _ = std::fs::remove_file(std::env::temp_dir().join("mybrake-shot.bmp"));
}

fn decode(data: &str) -> Result<Vec<u8>, String> {
    let b64 = data.rsplit(',').next().unwrap_or(data);
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "The picture data was damaged".to_string())
}

/// Saves a finished screenshot (base64 PNG or JPG) in Pictures\MyBrake and returns its path.
#[tauri::command]
fn shot_save(data: String, ext: String, name: String) -> Result<String, String> {
    let ext = match ext.as_str() { "png" => ".png", "jpg" => ".jpg", _ => return Err("Unknown picture type".into()) };
    let stem: String = name.chars().filter(|c| c.is_alphanumeric() || " -._".contains(*c)).take(60).collect();
    let stem = if stem.trim().is_empty() { "Screenshot".to_string() } else { stem };
    let pics = std::env::var_os("USERPROFILE").map(|u| Path::new(&u).join("Pictures")).ok_or("No Pictures folder")?;
    let dir = pics.join("MyBrake");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let target = free_name(&dir, &stem, ext);
    std::fs::write(&target, decode(&data)?).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

/// Puts a PNG (base64) on the clipboard. Used when the window's own clipboard access is refused.
#[tauri::command]
async fn shot_copy(data: String) -> Result<(), String> {
    let bytes = decode(&data)?;
    tauri::async_runtime::spawn_blocking(move || {
        let file = std::env::temp_dir().join("mybrake-clip.png");
        std::fs::write(&file, bytes).map_err(|e| e.to_string())?;
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $i=[System.Drawing.Image]::FromFile('{}'); [System.Windows.Forms.Clipboard]::SetImage($i); $i.Dispose()",
            file.to_string_lossy().replace('\'', "''"));
        let ok = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW)
            .status().map(|s| s.success()).unwrap_or(false);
        let _ = std::fs::remove_file(&file);
        if ok { Ok(()) } else { Err("Could not copy to the clipboard".to_string()) }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Copies text (a colour code, or words read from a screenshot). Fallback when the window's own clipboard access is refused.
#[tauri::command]
async fn copy_text(text: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        // the text goes through a file, never the command line, so nothing in it can run as a command
        let file = std::env::temp_dir().join("mybrake-clip.txt");
        std::fs::write(&file, text.as_bytes()).map_err(|e| e.to_string())?;
        let done = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Set-Clipboard -Value (Get-Content -Raw -Encoding UTF8 -LiteralPath $env:MYBRAKE_FILE)"])
            .env("MYBRAKE_FILE", &file)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW)
            .status().map(|s| s.success()).unwrap_or(false);
        let _ = std::fs::remove_file(&file);
        if done { Ok(()) } else { Err("Could not copy to the clipboard".to_string()) }
    })
    .await
    .map_err(|e| e.to_string())?
}

// Windows' own text reader (Windows.Media.Ocr), offline. One word per output line: line-no TAB x TAB y TAB w TAB h TAB word
const OCR_PS: &str = r#"$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null=[Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics,ContentType=WindowsRuntime]
$asTask=([System.WindowsRuntimeSystemExtensions].GetMethods()|?{$_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'})[0]
function Wait-Op($op,$type){$t=$asTask.MakeGenericMethod($type).Invoke($null,@($op));$t.Wait(-1)|Out-Null;$t.Result}
$f=Wait-Op ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:MYBRAKE_FILE)) ([Windows.Storage.StorageFile])
$s=Wait-Op ($f.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$d=Wait-Op ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($s)) ([Windows.Graphics.Imaging.BitmapDecoder])
$b=Wait-Op ($d.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$e=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if(-not $e){[Console]::Error.WriteLine('No text-reading language is installed in Windows');exit 2}
$r=Wait-Op ($e.RecognizeAsync($b)) ([Windows.Media.Ocr.OcrResult])
$n=0
foreach($l in $r.Lines){$n++;foreach($w in $l.Words){$q=$w.BoundingRect;"$n`t$([int]$q.X)`t$([int]$q.Y)`t$([int]$q.Width)`t$([int]$q.Height)`t$($w.Text)"}}
"#;

/// Reads the words on the frozen screenshot with Windows' built-in text reader. Nothing leaves the PC.
#[tauri::command]
async fn shot_ocr() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        // -EncodedCommand (UTF-16LE base64) so the script's quotes survive the Windows command line unchanged
        let utf16: Vec<u8> = OCR_PS.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let enc = base64::engine::general_purpose::STANDARD.encode(utf16);
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &enc])
            .env("MYBRAKE_FILE", std::env::temp_dir().join("mybrake-shot.bmp"))
            .stdin(Stdio::null()).creation_flags(NO_WINDOW)
            .output().map_err(|e| e.to_string())?;
        if out.status.success() { return Ok(String::from_utf8_lossy(&out.stdout).into_owned()); }
        let err = String::from_utf8_lossy(&out.stderr);
        Err(if err.contains("language") { "No text-reading language is installed in Windows".into() } else { "Could not read the text".into() })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Keep MyBrake running in the tray when its window is closed (so the screenshot shortcut still works).
#[tauri::command]
fn set_background(on: bool) {
    KEEP_RUNNING.store(on && HAS_TRAY.load(Ordering::SeqCst), Ordering::SeqCst);
}

/// Start MyBrake with Windows, hidden in the tray. Only touches MyBrake's own Run entry.
#[tauri::command]
fn set_autostart(on: bool) -> Result<(), String> {
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new("reg.exe");
    if on {
        cmd.args(["add", KEY, "/v", "MyBrake", "/t", "REG_SZ", "/d", &format!("\"{}\" --tray", exe.display()), "/f"]);
    } else {
        cmd.args(["delete", KEY, "/v", "MyBrake", "/f"]);
    }
    let ok = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW)
        .status().map(|s| s.success()).unwrap_or(false);
    // deleting an entry that is not there fails, and that is fine
    if ok || !on { Ok(()) } else { Err("Could not change Windows startup".into()) }
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

const RELEASES_LATEST: &str = "https://github.com/mushfik-hoski/MyBrake/releases/latest";
const RELEASES_DL: &str = "https://github.com/mushfik-hoski/MyBrake/releases/download/";

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    // curl.exe ships with Windows 10 1803+ and 11, so no HTTP library is needed
    let out = Command::new("curl.exe")
        .args(["-fsSL", "--max-time", "600"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out.stdout) } else { Err("Could not reach GitHub".into()) }
}

fn version_parts(v: &str) -> Vec<u64> {
    v.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Returns {version, url} when GitHub has a newer installer than this app, otherwise null.
#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Value, String> {
    let current = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        // follow the releases/latest redirect instead of the API, which allows only 60 checks an hour per network
        let end = curl(&["-I", "-o", "NUL", "-w", "%{url_effective}", RELEASES_LATEST])?;
        let end = String::from_utf8_lossy(&end);
        let version = end.rsplit_once("/tag/v").map(|(_, v)| v.trim()).unwrap_or("");
        if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.')
            || version_parts(version) <= version_parts(&current) {
            return Ok(Value::Null);
        }
        let url = format!("{RELEASES_DL}v{version}/MyBrake_{version}_x64-setup.exe");
        Ok(json!({ "version": version, "url": url }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Downloads the new installer from this app's own GitHub releases, starts it, and closes MyBrake.
#[tauri::command]
async fn install_update(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with(RELEASES_DL) || !url.ends_with("-setup.exe") || url.contains("..") {
        return Err("Unexpected update address".into());
    }
    let file = std::env::temp_dir().join("MyBrake-update-setup.exe");
    let f = file.clone();
    tauri::async_runtime::spawn_blocking(move || curl(&["-o", &f.to_string_lossy(), &url]))
        .await
        .map_err(|e| e.to_string())??;
    Command::new(&file).spawn().map_err(|e| format!("Could not start the installer: {e}"))?;
    app.exit(0);
    Ok(())
}

fn main() {
    if std::env::args().any(|a| a == "--mcp") { return mcp::serve(); } // AI mode: no window
    let hidden_start = std::env::args().any(|a| a == "--tray");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        let app = app.clone();
                        let pick = shortcut.matches(Modifiers::ALT, Code::KeyC) || shortcut.matches(Modifiers::SUPER | Modifiers::SHIFT, Code::KeyC);
                        tauri::async_runtime::spawn(async move { let _ = start_shot(&app, pick); });
                    }
                })
                .build(),
        )
        .manage(Running::default())
        .manage(Tool::default())
        .manage(ShotInfo::default())
        .setup(move |app| {
            // The shortcut and tray are extras: if either can't be set up (another program owns the
            // shortcut, no tray on this PC), MyBrake must still start and work as before.
            // Win+C is the shortcut; if Windows or another program keeps it, fall back to Ctrl+Shift+S so there is always one
            if app.global_shortcut().register("super+c").is_err() {
                let _ = app.global_shortcut().register("ctrl+shift+s");
            }
            let _ = app.global_shortcut().register("alt+c"); // colour picker; optional like the rest
            let _ = app.global_shortcut().register("super+shift+c"); // PowerToys' colour picker keys; fails quietly if PowerToys holds them
            let tray_ok = (|| -> Result<(), Box<dyn std::error::Error>> {
                let open = MenuItem::with_id(app, "open", "Open MyBrake", true, None::<&str>)?;
                let shot = MenuItem::with_id(app, "shot", "Take a screenshot", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "quit", "Quit MyBrake", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&open, &shot, &quit])?;
                let mut tray = TrayIconBuilder::new().tooltip("MyBrake").menu(&menu).on_menu_event(|app, ev| match ev.id.as_ref() {
                    "open" => show_main(app),
                    "shot" => { let app = app.clone(); tauri::async_runtime::spawn(async move { let _ = start_shot(&app, false); }); }
                    "quit" => app.exit(0),
                    _ => {}
                });
                if let Some(icon) = app.default_window_icon() { tray = tray.icon(icon.clone()); }
                tray.build(app)?;
                Ok(())
            })()
            .is_ok();
            HAS_TRAY.store(tray_ok, Ordering::SeqCst); // without a tray, closing the window always quits
            let _ = build_shot_window(app.handle());
            if hidden_start && tray_ok {
                if let Some(w) = app.get_webview_window("main") { let _ = w.hide(); }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    if KEEP_RUNNING.load(Ordering::SeqCst) {
                        api.prevent_close();
                        let _ = window.hide();
                    } else {
                        window.app_handle().exit(0); // the hidden screenshot window must not keep the app alive
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![probe, user_presets, encode, pause, cancel, exists, check_update, install_update, extract_frames, preview_frame, reveal,
            ffmpeg_info, ffmpeg_run, tool_cancel, app_path, shot_start, shot_shortcut, shot_info, shot_close, shot_show, shot_bytes, shot_save, shot_copy, copy_text, shot_ocr, set_background, set_autostart])
        .build(tauri::generate_context!())
        .expect("failed to start MyBrake")
        .run(|app, e| {
            if let RunEvent::Exit = e {
                kill(&app.state::<Running>()); // don't leave HandBrakeCLI running (or paused) after closing
                tool_cancel(app.state::<Tool>());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_and_rotate() {
        let (p, eta) = parse_progress("Encoding: task 1 of 1, 45.67 % (120.5 fps, avg 118.2 fps, ETA 00h01m10s)").unwrap();
        assert_eq!((p, eta.as_str()), (45.67, "1m 10s"));
        assert_eq!(parse_progress("Encoding: task 1 of 1, 0.50 %").unwrap().0, 0.5);
        assert!(parse_progress("Muxing: this may take awhile...").is_none());
        assert_eq!(parse_rotate("270:1"), (270, 1));
        assert_eq!(parse_rotate("angle=90:hflip=0"), (90, 0));
        assert_eq!(parse_rotate(""), (0, 0));
        assert!(version_parts("v1.0.10") > version_parts("1.0.9"));
        assert!(version_parts("v1.0.2") <= version_parts("1.0.2"));
    }

    #[test]
    fn reads_ffmpeg_info() {
        let t = "Input #0, mov,mp4, from 'a.mov':\n  Duration: 00:02:30.05, start: 0.0, bitrate: 22000 kb/s\n  Stream #0:0: Video: hevc (Main 10) (hvc1 / 0x31637668), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160 [SAR 1:1 DAR 16:9], 30 fps\n  Stream #0:1: Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp\n";
        let v = parse_info(t);
        assert_eq!((v["duration"].as_f64().unwrap(), v["w"].as_u64().unwrap(), v["h"].as_u64().unwrap()), (150.05, 3840, 2160));
        assert_eq!((v["vcodec"].as_str().unwrap(), v["acodec"].as_str().unwrap(), v["hdr"].as_str().unwrap()), ("hevc", "aac", "pq"));
        assert_eq!(parse_info("Stream #0:0: Audio: mp3, 44100 Hz")["hasVideo"], json!(false));
    }
}
