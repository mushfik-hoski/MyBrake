//! AI mode (`mybrake.exe --mcp`): an MCP server on stdin/stdout, so Codex, Claude and similar apps can use the tools.
//! No window, no network. The AI app starts it and closes it. One JSON-RPC message per line.

use crate::{jobs, media_info, run_tool, stop_tool, Tool};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// AI apps give up on a call after about a minute, so a longer job is answered with "running" and asked about again.
const WAIT: Duration = Duration::from_secs(25);
static VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MEDIA: [&str; 31] = ["mp4", "mov", "mkv", "avi", "m4v", "webm", "wmv", "mts", "m2ts", "ts", "flv", "3gp", "mpg", "mpeg", "mp3", "wav",
    "m4a", "aac", "flac", "ogg", "opus", "jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "heic", "avif", "gif"];

enum State { Queued, Running, Done(Value), Failed(String) }

struct Entry { kind: String, input: String, opts: Value, pct: f64, state: State }

/// Jobs run one at a time, in order. A job's id is its place in the list, counted from 1.
#[derive(Default)]
struct Server { jobs: Mutex<Vec<Entry>>, changed: Condvar, tool: Tool }

impl Server {
    fn work(&self, ffmpeg: &Path) {
        loop {
            let (i, kind, input, opts) = {
                let mut jobs = self.jobs.lock().unwrap();
                loop {
                    if let Some(i) = jobs.iter().position(|j| matches!(j.state, State::Queued)) {
                        jobs[i].state = State::Running;
                        self.tool.cancelled.store(false, Ordering::SeqCst);
                        break (i, jobs[i].kind.clone(), jobs[i].input.clone(), jobs[i].opts.clone());
                    }
                    jobs = self.changed.wait(jobs).unwrap();
                }
            };
            let result = run_tool(ffmpeg, &self.tool, &kind, &input, &opts, &|pct| self.jobs.lock().unwrap()[i].pct = pct);
            let state = match result {
                Ok(out) => {
                    let size = |p: &str| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    let mut v = json!({ "job_id": i + 1, "status": "done", "saved": out, "size_mb": mb(size(&out)), "original_size_mb": mb(size(&input)) });
                    if let Some(limit) = opts["mb"].as_f64() { v["under_limit"] = json!(size(&out) as f64 <= limit * 1_048_576.0); }
                    State::Done(v)
                }
                Err(e) => State::Failed(e),
            };
            self.jobs.lock().unwrap()[i].state = state;
            self.changed.notify_all();
        }
    }

    /// Waits a little for the job, then says how it is going.
    fn report(&self, i: usize, wait: Duration) -> Result<Value, String> {
        let end = Instant::now() + wait;
        let mut jobs = self.jobs.lock().unwrap();
        loop {
            match &jobs.get(i).ok_or("There is no job with that id")?.state {
                State::Done(v) => return Ok(v.clone()),
                State::Failed(e) => return Err(e.clone()),
                _ => {}
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let status = if matches!(jobs[i].state, State::Queued) { "waiting for the job before it" } else { "running" };
                return Ok(json!({ "job_id": i + 1, "status": status, "percent": jobs[i].pct.round(), "next": "Not finished yet. Call job_status with this job_id until it is done." }));
            }
            jobs = self.changed.wait_timeout(jobs, left).unwrap().0;
        }
    }

    fn cancel(&self, i: usize) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.get_mut(i).ok_or("There is no job with that id")?;
        match job.state {
            State::Queued => job.state = State::Failed("Cancelled".into()),
            State::Running => stop_tool(&self.tool),
            _ => return Err("That job has already ended".into()),
        }
        self.changed.notify_all();
        Ok(())
    }

    fn call(&self, ffmpeg: &Path, name: &str, args: &Value) -> Result<Value, String> {
        let kind = match name {
            "media_info" => return info(ffmpeg, args),
            "job_status" => return self.report(job_index(args)?, WAIT),
            "cancel_job" => {
                let i = job_index(args)?;
                self.cancel(i)?;
                return Ok(json!({ "job_id": i + 1, "status": "cancelled" }));
            }
            "convert_video" => "convert",
            "compress_to_size" => "size",
            "trim_video" => "trim",
            "extract_audio" => "audio",
            "compress_image" => "image",
            "hdr_to_sdr" => "hdr",
            _ => return Err(format!("Unknown tool: {name}")),
        };
        let input = full_path(args)?;
        if !Path::new(&input).is_file() { return Err(format!("There is no file at {input}")); }
        let i = {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.push(Entry { kind: kind.into(), input, opts: args.clone(), pct: 0.0, state: State::Queued });
            jobs.len() - 1
        };
        self.changed.notify_all();
        self.report(i, WAIT)
    }

    /// The AI app has closed: stop the job that is running and let it remove its half-made file.
    fn shut_down(&self) {
        let n = self.jobs.lock().unwrap().len();
        for i in 0..n { let _ = self.cancel(i); }
        let end = Instant::now() + Duration::from_secs(10);
        while self.jobs.lock().unwrap().iter().any(|j| matches!(j.state, State::Running)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn mb(bytes: u64) -> f64 { (bytes as f64 / 1_048_576.0 * 100.0).round() / 100.0 }

fn job_index(args: &Value) -> Result<usize, String> {
    args["job_id"].as_u64().filter(|n| *n > 0).map(|n| n as usize - 1).ok_or_else(|| "job_id is needed".into())
}

/// Only full local paths, never a web address or an ffmpeg option.
fn full_path(args: &Value) -> Result<String, String> {
    let p = args["path"].as_str().unwrap_or("").replace('/', "\\");
    if Path::new(&p).is_absolute() { Ok(p) } else { Err(r"path must be a full path, like C:\Videos\clip.mp4".into()) }
}

fn info(ffmpeg: &Path, args: &Value) -> Result<Value, String> {
    let path = full_path(args)?;
    let p = Path::new(&path);
    if p.is_dir() {
        let mut files: Vec<(String, f64)> = std::fs::read_dir(p).map_err(|e| e.to_string())?.flatten().map(|e| e.path())
            .filter(|f| f.is_file() && f.extension().map_or(false, |x| MEDIA.contains(&x.to_string_lossy().to_lowercase().as_str())))
            .map(|f| (f.to_string_lossy().into_owned(), mb(f.metadata().map(|m| m.len()).unwrap_or(0)))).collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let total = files.len();
        let list: Vec<Value> = files.into_iter().take(500).map(|(path, size)| json!({ "path": path, "size_mb": size })).collect();
        return Ok(json!({ "folder": path, "files_found": total, "files": list }));
    }
    if !p.is_file() { return Err(format!("There is nothing at {path}")); }
    let i = media_info(ffmpeg, &path)?;
    Ok(json!({ "path": path, "size_mb": mb(i["size"].as_u64().unwrap_or(0)), "seconds": i["duration"], "width": i["w"], "height": i["h"],
               "video_codec": i["vcodec"], "audio_codec": i["acodec"], "has_video": i["hasVideo"], "has_audio": i["hasAudio"], "hdr": i["hdr"] != "" }))
}

fn tools() -> Value {
    let path = json!({ "type": "string", "description": "Full path of the file on this PC" });
    let tool = |name: &str, title: &str, text: &str, read_only: bool, mut props: Value, required: &[&str]| {
        if required.contains(&"path") && props.get("path").is_none() { props["path"] = path.clone(); }
        let text = if read_only || name == "cancel_job" { text.to_string() } else {
            format!("{text} Saves a new file next to the original; the original is never changed and nothing is overwritten. Long jobs return a job_id to check with job_status.")
        };
        json!({ "name": name, "title": title, "description": text,
                "inputSchema": { "type": "object", "properties": props, "required": required, "additionalProperties": false },
                "annotations": { "readOnlyHint": read_only, "destructiveHint": false, "openWorldHint": false } })
    };
    let pick = |values: &[&str], text: &str| json!({ "type": "string", "enum": values, "description": text });
    let job = json!({ "job_id": { "type": "integer", "minimum": 1 } });
    json!([
        tool("media_info", "Read media details", "Length, size, resolution, codecs and HDR of one video, audio or picture file. Given a folder, lists the media files in it.", true,
            json!({ "path": { "type": "string", "description": "Full path of a file or a folder on this PC" } }), &["path"]),
        tool("convert_video", "Convert", "Convert a video or audio file to another format. GIF is cut to 15 seconds and 720 px wide.", false,
            json!({ "format": pick(&jobs::FORMATS, "Default MP4 (H.264), which plays everywhere"), "quality": pick(&jobs::QUALITIES, "Default Balanced"),
                    "copy": { "type": "boolean", "description": "Default true: when the video already fits the new format, keep it as it is (instant, no quality loss, quality is ignored). Use false to force a re-encode" } }), &["path"]),
        tool("compress_to_size", "Compress to a size", "Shrink a video to fit under a size limit, at the best quality that fits.", false,
            json!({ "mb": { "type": "number", "minimum": 0.1, "description": "Size limit in megabytes, for example 10 for Discord" } }), &["path", "mb"]),
        tool("trim_video", "Trim", "Keep one part of a video and cut away the rest.", false,
            json!({ "start": { "type": "number", "minimum": 0, "description": "Seconds from the beginning. Default 0" },
                    "end": { "type": "number", "minimum": 0, "description": "Seconds from the beginning. Default: the end of the video" },
                    "exact": { "type": "boolean", "description": "Default false: fast, no quality loss, but may start a moment off. True re-encodes so the cut lands on the frame" } }), &["path"]),
        tool("extract_audio", "Extract audio", "Save the sound of a video as an audio file.", false,
            json!({ "format": pick(&jobs::AUDIO_FORMATS, "Default MP3"), "bitrate": { "type": "integer", "minimum": 32, "maximum": 320, "description": "kbps for MP3 and AAC. Default 192" },
                    "copy": { "type": "boolean", "description": "True keeps the original sound untouched and ignores format and bitrate. Default false" } }), &["path"]),
        tool("compress_image", "Compress a picture", "Make a photo or picture file smaller.", false,
            json!({ "format": pick(&jobs::IMAGE_FORMATS, "Default JPG. WebP and AVIF are smallest"), "quality": { "type": "number", "minimum": 10, "maximum": 100, "description": "Default 75" },
                    "longest_side": { "type": "integer", "minimum": 0, "description": "Longest side in pixels, never enlarged. Default 1920, 0 keeps the size" },
                    "remove_metadata": { "type": "boolean", "description": "Remove location and camera info. Default true" } }), &["path"]),
        tool("hdr_to_sdr", "HDR to SDR", "Turn an HDR video into a normal SDR video, so colours don't look washed out. Check media_info first: only useful when hdr is true.", false,
            json!({ "look": pick(&jobs::LOOKS, "Default Natural"), "codec": pick(&jobs::CODECS, "Default H.264") }), &["path"]),
        tool("job_status", "Check a job", "Wait for a running job and get its progress or result. Call again until it is done.", true, job.clone(), &["job_id"]),
        tool("cancel_job", "Cancel a job", "Stop a job and remove its unfinished file.", false, job, &["job_id"]),
    ])
}

fn send(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub fn serve() {
    let ffmpeg: PathBuf = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("ffmpeg.exe"))).unwrap_or_default();
    let ffmpeg: &'static Path = Box::leak(ffmpeg.into_boxed_path());
    let server: &'static Server = Box::leak(Box::new(Server::default())); // lives as long as the process
    std::thread::spawn(move || server.work(ffmpeg));
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if line.trim().is_empty() { continue; }
        let Ok(mut msg) = serde_json::from_str::<Value>(&line) else { send(error(Value::Null, -32700, "Not valid JSON")); continue };
        let Some(id) = msg.get("id").cloned() else { continue }; // notifications need no answer
        let ok = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        let method = msg["method"].as_str().unwrap_or("").to_string();
        match method.as_str() {
            "initialize" => {
                let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
                let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
                send(ok(json!({ "protocolVersion": version, "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mybrake", "title": "MyBrake", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "MyBrake converts, compresses and trims video, audio and pictures on this Windows PC. Originals are never changed. Jobs run one at a time." })));
            }
            "ping" => send(ok(json!({}))),
            "tools/list" => send(ok(json!({ "tools": tools() }))),
            "tools/call" => {
                let params = msg["params"].take();
                // on its own thread, so cancel_job and ping are heard while a job runs
                std::thread::spawn(move || {
                    let (text, failed) = match server.call(ffmpeg, params["name"].as_str().unwrap_or(""), &params["arguments"]) {
                        Ok(v) => (v.to_string(), false),
                        Err(e) => (e, true),
                    };
                    send(json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": text }], "isError": failed } }));
                });
            }
            _ => send(error(id, -32601, "MyBrake does not know this request")),
        }
    }
    server.shut_down();
}
