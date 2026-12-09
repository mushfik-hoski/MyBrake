#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::{json, Value};
use std::ffi::c_void;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

const NO_WINDOW: u32 = 0x0800_0000;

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
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Running::default())
        .invoke_handler(tauri::generate_handler![probe, user_presets, encode, pause, cancel, exists, check_update, install_update, extract_frames, preview_frame, reveal])
        .build(tauri::generate_context!())
        .expect("failed to start MyBrake")
        .run(|app, e| {
            if let RunEvent::Exit = e {
                kill(&app.state::<Running>()); // don't leave HandBrakeCLI running (or paused) after closing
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
}
