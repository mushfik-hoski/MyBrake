//! What each tool asks ffmpeg to do. Used by the Tools window and by the AI mode, so both always behave the same.

use serde_json::Value;
use std::path::Path;

pub const FORMATS: [&str; 8] = ["MP4 (H.264)", "MP4 (H.265)", "MOV", "MKV", "WebM", "GIF", "MP3 (audio only)", "WAV (audio only)"];
pub const QUALITIES: [&str; 3] = ["Small", "Balanced", "High"];
pub const LOOKS: [&str; 3] = ["Natural", "Brighter", "Keep detail"];
pub const CODECS: [&str; 2] = ["H.264", "H.265"];
pub const AUDIO_FORMATS: [&str; 4] = ["MP3", "AAC (M4A)", "WAV", "FLAC"];
pub const IMAGE_FORMATS: [&str; 4] = ["JPG", "WebP", "AVIF", "PNG"];

pub struct Job {
    /// Tried in order until one works; each attempt is one or more ffmpeg runs.
    pub attempts: Vec<Vec<Vec<String>>>,
    pub out: String,
    pub duration: f64,
}

fn choice<'a>(o: &'a Value, key: &str, default: &'a str, allowed: &[&str]) -> Result<&'a str, String> {
    match &o[key] {
        Value::Null => Ok(default),
        x => x.as_str().filter(|s| allowed.contains(s)).ok_or_else(|| format!("{key} must be one of: {}", allowed.join(", "))),
    }
}

fn number(o: &Value, key: &str, default: f64, min: f64, max: f64) -> Result<f64, String> {
    match &o[key] {
        Value::Null => Ok(default),
        x => x.as_f64().filter(|n| (min..=max).contains(n)).ok_or_else(|| format!("{key} must be a number from {min} to {max}")),
    }
}

fn flag(o: &Value, key: &str, default: bool) -> Result<bool, String> {
    match &o[key] {
        Value::Null => Ok(default),
        x => x.as_bool().ok_or_else(|| format!("{key} must be true or false")),
    }
}

/// Can the streams just be copied into the new wrapper?
fn can_copy(format: &str, vcodec: &str, acodec: &str) -> bool {
    let mp4_sound = ["aac", "mp3", ""].contains(&acodec);
    match format {
        "MP4 (H.264)" => vcodec == "h264" && mp4_sound,
        "MP4 (H.265)" => vcodec == "hevc" && mp4_sound,
        "MOV" => vcodec == "h264" || vcodec == "hevc",
        "MKV" => true,
        _ => false,
    }
}

/// `info` is what `media_info` read from the file.
pub fn plan(kind: &str, input: &str, o: &Value, info: &Value) -> Result<Job, String> {
    let duration = info["duration"].as_f64().unwrap_or(0.0);
    let has_video = info["hasVideo"] == true;
    let has_audio = info["hasAudio"] == true;
    let (vcodec, acodec) = (info["vcodec"].as_str().unwrap_or(""), info["acodec"].as_str().unwrap_or(""));
    let name = |suffix: &str, ext: &str| crate::out_path(input, suffix, ext);
    // one ffmpeg run: read the input, then these groups of arguments, then the output file
    let run = |groups: &[&[&str]], out: &str| -> Vec<String> {
        ["-i", input].iter().chain(groups.iter().copied().flatten()).chain([&out]).map(|s| s.to_string()).collect()
    };
    const MAP: &[&str] = &["-map", "0:v:0", "-map", "0:a:0?"];
    const FAST: &[&str] = &["-movflags", "+faststart"];
    let picture = || if has_video { Ok(()) } else { Err("This file has no picture.".to_string()) };

    let (attempts, out, length) = match kind {
        "convert" => {
            let format = choice(o, "format", FORMATS[0], &FORMATS)?;
            let quality = choice(o, "quality", "Balanced", &QUALITIES)?;
            let q = QUALITIES.iter().position(|x| *x == quality).unwrap_or(1);
            let copy = flag(o, "copy", true)?;
            let audio_only = format.ends_with("(audio only)");
            if !audio_only && !has_video { return Err("This file has no picture. Choose an audio format.".into()); }
            if audio_only && !has_audio { return Err("This file has no sound.".into()); }
            let ext = match format { "MOV" => "mov", "MKV" => "mkv", "WebM" => "webm", "GIF" => "gif", "MP3 (audio only)" => "mp3", "WAV (audio only)" => "wav", _ => "mp4" };
            let out = name("_converted", ext);
            let h264 = ["28", "23", "18"][q];
            let encode = match format {
                "GIF" => run(&[&["-an", "-t", "15", "-vf", "fps=12,scale=720:-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse", "-loop", "0"]], &out),
                "MP3 (audio only)" => run(&[&["-vn", "-map", "0:a:0", "-c:a", "libmp3lame", "-q:a", ["5", "2", "0"][q]]], &out),
                "WAV (audio only)" => run(&[&["-vn", "-map", "0:a:0", "-c:a", "pcm_s16le"]], &out),
                "WebM" => run(&[MAP, &["-c:v", "libvpx-vp9", "-crf", ["38", "32", "28"][q], "-b:v", "0", "-row-mt", "1", "-c:a", "libopus", "-b:a", "128k"]], &out),
                "MP4 (H.265)" => run(&[MAP, &["-c:v", "libx265", "-crf", ["30", "26", "22"][q], "-preset", "medium", "-pix_fmt", "yuv420p", "-tag:v", "hvc1", "-c:a", "aac", "-b:a", "160k"], FAST], &out),
                _ => run(&[MAP, &["-c:v", "libx264", "-crf", h264, "-preset", "medium", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k"], if ext == "mp4" { FAST } else { &[] }], &out),
            };
            let mut attempts = Vec::new();
            if copy && can_copy(format, vcodec, acodec) {
                let tag: &[&str] = if format == "MP4 (H.265)" { &["-tag:v", "hvc1"] } else { &[] };
                attempts.push(vec![run(&[MAP, &["-c", "copy"], tag, if ext == "mp4" { FAST } else { &[] }], &out)]);
            }
            attempts.push(vec![encode]);
            (attempts, out, if format == "GIF" { duration.min(15.0) } else { duration })
        }

        "hdr" => {
            let (npl, map) = match choice(o, "look", "Natural", &LOOKS)? { "Brighter" => ("60", "hable"), "Keep detail" => ("100", "mobius"), _ => ("100", "hable") };
            let codec: &[&str] = if choice(o, "codec", "H.264", &CODECS)? == "H.265" { &["-c:v", "libx265", "-crf", "22", "-tag:v", "hvc1"] } else { &["-c:v", "libx264", "-crf", "18"] };
            picture()?;
            let vf = format!("zscale=t=linear:npl={npl},format=gbrpf32le,zscale=p=bt709,tonemap=tonemap={map}:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p");
            let out = name("_SDR", "mp4");
            let pass = run(&[MAP, &["-vf", &vf], codec, &["-preset", "medium", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-c:a", "aac", "-b:a", "192k"], FAST], &out);
            (vec![vec![pass]], out, duration)
        }

        "trim" => {
            let start = number(o, "start", 0.0, 0.0, 1e6)?;
            let mut end = number(o, "end", duration, 0.0, 1e6)?;
            let exact = flag(o, "exact", false)?;
            picture()?;
            if duration > 0.0 { end = end.min(duration); }
            if end - start < 0.05 { return Err(format!("Nothing to keep: start is {start} s, end is {end} s")); }
            let ext = if exact { "mp4".to_string() } else { Path::new(input).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "mp4".into()) };
            let out = name("_cut", &ext);
            let len = (end - start).to_string();
            let how: &[&str] = if exact { &["-c:v", "libx264", "-crf", "18", "-preset", "medium", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"] }
                else { &["-c", "copy", "-avoid_negative_ts", "make_zero"] };
            let mut pass = vec!["-ss".to_string(), start.to_string()]; // before -i, so ffmpeg jumps straight to the start
            pass.extend(run(&[&["-t", &len], MAP, how], &out));
            (vec![vec![pass]], out, end - start)
        }

        "audio" => {
            let format = choice(o, "format", "MP3", &AUDIO_FORMATS)?;
            let rate = format!("{}k", number(o, "bitrate", 192.0, 32.0, 320.0)?.round());
            let copy = flag(o, "copy", false)?;
            if !has_audio { return Err("This file has no sound.".into()); }
            let (ext, enc): (&str, Vec<&str>) = if copy {
                let ext = match acodec { "aac" => "m4a", "mp3" => "mp3", "opus" => "opus", "flac" => "flac", "vorbis" => "ogg", _ => return Err("This sound format can't be copied as it is. Choose a format instead.".into()) };
                (ext, vec!["-c:a", "copy"])
            } else {
                match format {
                    "AAC (M4A)" => ("m4a", vec!["-c:a", "aac", "-b:a", &rate]),
                    "WAV" => ("wav", vec!["-c:a", "pcm_s16le"]),
                    "FLAC" => ("flac", vec!["-c:a", "flac"]),
                    _ => ("mp3", vec!["-c:a", "libmp3lame", "-b:a", &rate]),
                }
            };
            let out = name("_audio", ext);
            let pass = run(&[&["-vn", "-map", "0:a:0"], &enc], &out);
            (vec![vec![pass]], out, duration)
        }

        "size" => {
            let mb = number(o, "mb", f64::NAN, 0.1, 100_000.0)?;
            if mb.is_nan() { return Err("mb is needed: the size limit in megabytes".into()); }
            picture()?;
            if duration <= 0.0 { return Err("The length of this video is unknown, so a size can't be planned.".into()); }
            if mb * 1_048_576.0 >= info["size"].as_f64().unwrap_or(0.0) { return Err("This video is already smaller than that.".into()); }
            let kbps = (mb * 0.95 * 8192.0 / duration).floor() - 128.0; // 5% safety margin, 128 kbps sound
            if kbps < 100.0 { return Err("That size is too small for this length of video. Try a larger size.".into()); }
            let height = if kbps > 3500.0 { 0 } else if kbps > 1500.0 { 720 } else if kbps > 600.0 { 480 } else { 360 }; // 0 = keep
            let (rate, scale) = (format!("{kbps}k"), format!("scale=-2:{height}"));
            let smaller: Vec<&str> = if height > 0 && height < info["h"].as_u64().unwrap_or(0) { vec!["-vf", &scale] } else { vec![] };
            let video: &[&str] = &["-c:v", "libx264", "-b:v", &rate, "-preset", "medium", "-pix_fmt", "yuv420p", "-passlogfile", "{TMP}"];
            let out = name(&format!("_{mb}MB"), "mp4");
            let first = run(&[&["-map", "0:v:0"], video, &smaller, &["-pass", "1", "-an", "-f", "null"]], "NUL");
            let second = run(&[MAP, video, &smaller, &["-pass", "2", "-c:a", "aac", "-b:a", "128k"], FAST], &out);
            (vec![vec![first, second]], out, duration)
        }

        "image" => {
            let format = choice(o, "format", "JPG", &IMAGE_FORMATS)?;
            let q = number(o, "quality", 75.0, 10.0, 100.0)?;
            let side = number(o, "longest_side", 1920.0, 0.0, 20_000.0)?.round(); // 0 = keep the size
            let strip: &[&str] = if flag(o, "remove_metadata", true)? { &["-map_metadata", "-1"] } else { &[] };
            picture()?;
            let (jpg, webp, avif) = ((31.0 - q / 100.0 * 29.0).round().to_string(), q.round().to_string(), (63.0 - q * 0.5).round().to_string());
            let (ext, enc): (&str, Vec<&str>) = match format {
                "WebP" => ("webp", vec!["-c:v", "libwebp", "-quality", &webp]),
                "AVIF" => ("avif", vec!["-c:v", "libaom-av1", "-crf", &avif, "-cpu-used", "6", "-still-picture", "1", "-pix_fmt", "yuv420p"]),
                "PNG" => ("png", vec!["-compression_level", "9"]),
                _ => ("jpg", vec!["-q:v", &jpg]),
            };
            let vf = format!("scale='if(gt(iw,ih),min({side},iw),-2)':'if(gt(iw,ih),-2,min({side},ih))'");
            let scale: Vec<&str> = if side > 0.0 { vec!["-vf", &vf] } else { vec![] };
            let out = name("_small", ext);
            let pass = run(&[&["-frames:v", "1"], &scale, strip, &enc], &out);
            (vec![vec![pass]], out, 0.0)
        }

        _ => return Err(format!("Unknown tool: {kind}")),
    };
    Ok(Job { attempts, out, duration: length })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plans() {
        let i = r"C:\nowhere\clip.mov";
        let info = json!({ "duration": 100.0, "w": 1920, "h": 1080, "vcodec": "h264", "acodec": "aac", "hasVideo": true, "hasAudio": true, "size": 200_000_000u64 });
        // h264 + aac fits in MP4, so copying comes first and a full encode is the fallback
        let j = plan("convert", i, &json!({}), &info).unwrap();
        assert_eq!((j.attempts.len(), j.out.as_str()), (2, r"C:\nowhere\clip_converted.mp4"));
        assert!(j.attempts[0][0].contains(&"copy".to_string()));
        assert_eq!(plan("convert", i, &json!({ "copy": false }), &info).unwrap().attempts.len(), 1);
        assert!(plan("convert", i, &json!({ "format": "EXE" }), &info).is_err());
        assert!(plan("convert", i, &json!({ "quality": "Best" }), &info).is_err());
        // 25 MB over 100 s: floor(1945.6) - 128 = 1817 kbps, so 720p
        let j = plan("size", i, &json!({ "mb": 25 }), &info).unwrap();
        assert_eq!((j.attempts[0].len(), j.out.as_str()), (2, r"C:\nowhere\clip_25MB.mp4"));
        assert!(j.attempts[0][1].contains(&"1817k".to_string()) && j.attempts[0][1].contains(&"scale=-2:720".to_string()));
        assert!(plan("size", i, &json!({}), &info).is_err());
        assert!(plan("size", i, &json!({ "mb": 1 }), &info).is_err()); // too small for 100 s
        assert!(plan("size", i, &json!({ "mb": 500 }), &info).is_err()); // already smaller
        let j = plan("trim", i, &json!({ "start": 10, "end": 500 }), &info).unwrap();
        assert_eq!((j.duration, j.out.as_str()), (90.0, r"C:\nowhere\clip_cut.mov"));
        assert!(plan("trim", i, &json!({ "start": 20, "end": 10 }), &info).is_err());
        assert!(plan("image", i, &json!({ "quality": 900 }), &info).is_err());
        assert!(plan("audio", i, &json!({}), &json!({ "hasVideo": true })).is_err());
    }
}
