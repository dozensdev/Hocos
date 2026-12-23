//! Audio (pure-Rust WAV) and Video (optional ffmpeg/ffprobe backend) tools.

use crate::common::*;
use hocos_codecs::wav;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, ErrorCode, Param, Permission, Tool, ToolError};
use std::process::Command;

fn wav_info_value(w: &wav::Wav) -> Value {
    obj(vec![
        ("sample_rate", Value::from(w.sample_rate)),
        ("channels", Value::from(w.channels)),
        ("bits", Value::from(w.bits)),
        ("is_float", Value::Bool(w.is_float)),
        ("frames", Value::from(w.frames())),
        ("duration_secs", Value::from(w.duration_secs())),
        ("samples", Value::from(w.samples.len())),
    ])
}

fn require_ffmpeg(ctx: &Ctx, tool: &str, op: &str) -> Result<std::path::PathBuf, ToolError> {
    if !ctx.policy.allow_exec {
        return Err(ToolError::new(
            ErrorCode::Unsupported,
            format!("{} requires the external '{}' backend (disabled by policy)", op, tool),
        )
        .with_hint("re-run with --allow-exec and ensure ffmpeg/ffprobe is installed on PATH"));
    }
    find_in_path(tool).ok_or_else(|| {
        ToolError::new(ErrorCode::Unsupported, format!("external backend '{}' not found on PATH", tool))
            .with_hint(format!("install ffmpeg or set {}_PATH", tool.to_ascii_uppercase()))
    })
}

fn save_wav(ctx: &mut Ctx, args: &Value, w: &wav::Wav) -> Result<Value, ToolError> {
    let bits = args.get("bits").and_then(|v| v.as_u64()).map(|b| b as u16);
    let encoded = wav::encode_wav(w, bits).map_err(ToolError::invalid)?;
    let mut res = finish_bytes(ctx, args, &encoded)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("info".to_string(), wav_info_value(w)));
    }
    Ok(res)
}

fn t_audio_info(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    if bytes.starts_with(b"fLaC") {
        return hocos_codecs::media::flac_info(&bytes).map_err(ToolError::parse);
    }
    if bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0) {
        return hocos_codecs::media::mp3_info(&bytes).map_err(ToolError::parse);
    }
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let peak = w.samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    let rms = if w.samples.is_empty() {
        0.0
    } else {
        (w.samples.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / w.samples.len() as f64).sqrt()
    };
    let mut res = wav_info_value(&w);
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("peak".to_string(), Value::from(peak as f64)));
        pairs.push(("rms".to_string(), Value::from(rms)));
        pairs.push(("format".to_string(), Value::from("wav")));
    }
    Ok(res)
}

fn is_mp3(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0)
}

fn t_audio_trim(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let start_ms = opt_u64(args, "start_ms", 0);
    let end_ms = args.get("end_ms").and_then(|v| v.as_u64());
    if is_mp3(&bytes) {
        let (out, frames, dur) = hocos_codecs::mp3::trim(&bytes, start_ms, end_ms).map_err(ToolError::parse)?;
        let mut res = finish_bytes(ctx, args, &out)?;
        if let Value::Obj(ref mut pairs) = res {
            pairs.push(("format".to_string(), Value::from("mp3")));
            pairs.push(("lossless".to_string(), Value::Bool(true)));
            pairs.push(("frames".to_string(), Value::from(frames)));
            pairs.push(("duration_secs".to_string(), Value::from(dur)));
        }
        return Ok(res);
    }
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let out = wav::trim(&w, start_ms, end_ms).map_err(ToolError::invalid)?;
    save_wav(ctx, args, &out)
}

fn t_audio_merge(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let paths = opt_arr(args, "paths").ok_or_else(|| ToolError::invalid_param("paths", "provide paths=[...] of WAV or MP3 files"))?;
    let mut raw_parts = Vec::with_capacity(paths.len());
    for p in paths {
        let s = p.as_str().ok_or_else(|| ToolError::invalid_param("paths", "paths must be strings"))?;
        let resolved = ctx.resolve_read(s)?;
        raw_parts.push((s.to_string(), ctx.read_bytes(&resolved)?));
    }
    if let Some((_, first)) = raw_parts.first() {
        if is_mp3(first) {
            let bufs: Vec<Vec<u8>> = raw_parts.into_iter().map(|(_, b)| b).collect();
            let (out, frames, dur) = hocos_codecs::mp3::concat(&bufs).map_err(ToolError::parse)?;
            let mut res = finish_bytes(ctx, args, &out)?;
            if let Value::Obj(ref mut pairs) = res {
                pairs.push(("format".to_string(), Value::from("mp3")));
                pairs.push(("lossless".to_string(), Value::Bool(true)));
                pairs.push(("frames".to_string(), Value::from(frames)));
                pairs.push(("duration_secs".to_string(), Value::from(dur)));
            }
            return Ok(res);
        }
    }
    let mut parts = Vec::with_capacity(raw_parts.len());
    for (s, bytes) in raw_parts {
        let w = wav::decode_wav(&bytes).map_err(|e| ToolError::parse(format!("{}: {}", s, e)))?;
        parts.push(w);
    }
    let merged = wav::concat(&parts).map_err(ToolError::invalid)?;
    save_wav(ctx, args, &merged)
}

fn t_audio_split(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let part_secs = opt_f64(args, "part_secs", 10.0);
    let parts = wav::split(&w, part_secs).map_err(ToolError::invalid)?;
    let out_dir = opt_str(args, "output_dir");
    let prefix = opt_str(args, "prefix").unwrap_or("part");
    let mut items = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let encoded = wav::encode_wav(part, None).map_err(ToolError::invalid)?;
        if let Some(dir) = out_dir {
            let rel = format!("{}/{}_{:03}.wav", dir.trim_end_matches('/'), prefix, i + 1);
            let resolved = ctx.resolve_write(&rel)?;
            ctx.write_bytes(&resolved, &encoded)?;
            items.push(obj(vec![
                ("index", Value::from(i + 1)),
                ("output_path", Value::from(resolved.display().to_string())),
                ("duration_secs", Value::from(part.duration_secs())),
                ("bytes", Value::from(encoded.len())),
            ]));
        } else {
            items.push(obj(vec![
                ("index", Value::from(i + 1)),
                ("duration_secs", Value::from(part.duration_secs())),
                ("bytes", Value::from(encoded.len())),
            ]));
        }
    }
    Ok(obj(vec![("part_count", Value::from(items.len())), ("parts", Value::Arr(items))]))
}

fn t_audio_normalize(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let target = opt_f64(args, "target_peak", 0.95).clamp(0.01, 1.0) as f32;
    let out = wav::normalize(&w, target).map_err(ToolError::invalid)?;
    save_wav(ctx, args, &out)
}

fn t_audio_resample(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let rate = args.get("sample_rate").and_then(|v| v.as_u64()).ok_or_else(|| ToolError::invalid_param("sample_rate", "missing integer 'sample_rate'"))? as u32;
    let out = wav::resample(&w, rate).map_err(ToolError::invalid)?;
    save_wav(ctx, args, &out)
}

fn t_audio_channels(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let ch = args.get("channels").and_then(|v| v.as_u64()).ok_or_else(|| ToolError::invalid_param("channels", "missing integer 'channels'"))? as u16;
    let out = wav::convert_channels(&w, ch).map_err(ToolError::invalid)?;
    save_wav(ctx, args, &out)
}

fn t_audio_waveform(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
    let points = opt_u64(args, "points", 128).clamp(4, 4096) as usize;
    let wf = wav::waveform(&w, points);
    let data: Vec<Value> = wf.into_iter().map(|(min, max)| Value::Arr(vec![Value::from(min as f64), Value::from(max as f64)])).collect();
    Ok(obj(vec![
        ("duration_secs", Value::from(w.duration_secs())),
        ("points", Value::from(data.len())),
        ("waveform", Value::Arr(data)),
    ]))
}

fn t_audio_convert(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let in_path = req_str(args, "input_path")?;
    let out_path = req_str(args, "output_path")?;
    let in_abs = ctx.resolve_read(in_path)?;
    let out_abs = ctx.resolve_write(out_path)?;
    let in_ext = extension_of(in_path);
    let ext = extension_of(out_path);
    if in_ext == "wav" && ext == "wav" {
        let bytes = ctx.read_bytes(&in_abs)?;
        let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
        let bits = args.get("bits").and_then(|v| v.as_u64()).map(|b| b as u16);
        let encoded = wav::encode_wav(&w, bits).map_err(ToolError::invalid)?;
        ctx.write_bytes(&out_abs, &encoded)?;
        return Ok(obj(vec![
            ("output_path", Value::from(out_abs.display().to_string())),
            ("bytes", Value::from(encoded.len())),
            ("backend", Value::from("native")),
            ("info", wav_info_value(&w)),
        ]));
    }
    if in_ext == "wav" && ext == "flac" {
        let bytes = ctx.read_bytes(&in_abs)?;
        let w = wav::decode_wav(&bytes).map_err(ToolError::parse)?;
        let encoded = hocos_codecs::flac::encode_flac(&w).map_err(ToolError::invalid)?;
        ctx.write_bytes(&out_abs, &encoded)?;
        return Ok(obj(vec![
            ("output_path", Value::from(out_abs.display().to_string())),
            ("bytes", Value::from(encoded.len())),
            ("backend", Value::from("native")),
            ("lossless", Value::Bool(true)),
            ("info", wav_info_value(&w)),
        ]));
    }
    if in_ext == "flac" && ext == "wav" {
        let bytes = ctx.read_bytes(&in_abs)?;
        if let Ok(w) = hocos_codecs::flac::decode_flac(&bytes) {
            let bits = args.get("bits").and_then(|v| v.as_u64()).map(|b| b as u16);
            let encoded = wav::encode_wav(&w, bits).map_err(ToolError::invalid)?;
            ctx.write_bytes(&out_abs, &encoded)?;
            return Ok(obj(vec![
                ("output_path", Value::from(out_abs.display().to_string())),
                ("bytes", Value::from(encoded.len())),
                ("backend", Value::from("native")),
                ("lossless", Value::Bool(true)),
                ("info", wav_info_value(&w)),
            ]));
        }
    }
    let ffmpeg = require_ffmpeg(ctx, "ffmpeg", &format!("converting audio to '{}'", ext))?;
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-y").arg("-i").arg(&in_abs);
    if let Some(br) = opt_str(args, "bitrate") {
        cmd.arg("-b:a").arg(br);
    }
    if let Some(sr) = args.get("sample_rate").and_then(|v| v.as_u64()) {
        cmd.arg("-ar").arg(sr.to_string());
    }
    if let Some(ch) = args.get("channels").and_then(|v| v.as_u64()) {
        cmd.arg("-ac").arg(ch.to_string());
    }
    cmd.arg(&out_abs);
    let output = cmd.output().map_err(|e| ToolError::io(format!("failed to run ffmpeg: {}", e)))?;
    if !output.status.success() {
        return Err(ToolError::internal(format!("ffmpeg failed: {}", String::from_utf8_lossy(&output.stderr))));
    }
    let size = std::fs::metadata(&out_abs).map(|m| m.len()).unwrap_or(0);
    Ok(obj(vec![
        ("output_path", Value::from(out_abs.display().to_string())),
        ("bytes", Value::from(size)),
        ("backend", Value::from("ffmpeg")),
    ]))
}

fn t_video_info(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let in_path = req_str(args, "input_path")?;
    let in_abs = ctx.resolve_read(in_path)?;
    if ctx.policy.allow_exec {
        if let Some(ffprobe) = find_in_path("ffprobe") {
            let output = Command::new(ffprobe)
                .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
                .arg(&in_abs)
                .output()
                .map_err(|e| ToolError::io(format!("failed to run ffprobe: {}", e)))?;
            if !output.status.success() {
                return Err(ToolError::internal(format!("ffprobe failed: {}", String::from_utf8_lossy(&output.stderr))));
            }
            let text = String::from_utf8_lossy(&output.stdout);
            return hocos_core::json::parse(&text).map_err(|e| ToolError::parse(format!("invalid ffprobe JSON: {}", e)));
        }
    }
    if let Ok(bytes) = ctx.read_bytes(&in_abs) {
        if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
            if let Ok(info) = hocos_codecs::media::mp4_info(&bytes) {
                return Ok(info);
            }
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"AVI " {
            if let Ok(info) = hocos_codecs::containers::avi_info(&bytes) {
                return Ok(info);
            }
        } else if bytes.len() >= 4 && &bytes[..4] == &[0x1A, 0x45, 0xDF, 0xA3] {
            if let Ok(info) = hocos_codecs::containers::mkv_info(&bytes) {
                return Ok(info);
            }
        }
    }
    let _ = require_ffmpeg(ctx, "ffprobe", "video.info")?;
    Err(ToolError::unsupported("unsupported video container format"))
}

fn t_video_convert(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let in_path = req_str(args, "input_path")?;
    let out_path = req_str(args, "output_path")?;
    let in_abs = ctx.resolve_read(in_path)?;
    let out_abs = ctx.resolve_write(out_path)?;
    let ffmpeg = require_ffmpeg(ctx, "ffmpeg", "video.convert")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-y").arg("-i").arg(&in_abs);
    if let Some(start) = opt_str(args, "start") {
        cmd.arg("-ss").arg(start);
    }
    if let Some(dur) = opt_str(args, "duration") {
        cmd.arg("-t").arg(dur);
    }
    if let Some(scale) = opt_str(args, "scale") {
        cmd.arg("-vf").arg(format!("scale={}", scale));
    }
    if let Some(crf) = args.get("crf").and_then(|v| v.as_u64()) {
        cmd.arg("-crf").arg(crf.clamp(0, 51).to_string());
    }
    cmd.arg(&out_abs);
    let output = cmd.output().map_err(|e| ToolError::io(format!("failed to run ffmpeg: {}", e)))?;
    if !output.status.success() {
        return Err(ToolError::internal(format!("ffmpeg failed: {}", String::from_utf8_lossy(&output.stderr))));
    }
    let size = std::fs::metadata(&out_abs).map(|m| m.len()).unwrap_or(0);
    Ok(obj(vec![
        ("output_path", Value::from(out_abs.display().to_string())),
        ("bytes", Value::from(size)),
        ("backend", Value::from("ffmpeg")),
    ]))
}

fn t_video_trim(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let start_ms = opt_u64(args, "start_ms", 0);
    let end_ms = args.get("end_ms").and_then(|v| v.as_u64());
    let remux = hocos_codecs::mp4::trim_mp4(&bytes, start_ms, end_ms).map_err(ToolError::parse)?;
    let mut res = finish_bytes(ctx, args, &remux.bytes)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("format".to_string(), Value::from("mp4")));
        pairs.push(("backend".to_string(), Value::from("native")));
        pairs.push(("lossless".to_string(), Value::Bool(true)));
        pairs.push(("actual_start_secs".to_string(), Value::from(remux.actual_start_secs)));
        pairs.push(("duration_secs".to_string(), Value::from(remux.duration_secs)));
        pairs.push(("track_count".to_string(), Value::from(remux.track_count)));
        pairs.push(("sample_count".to_string(), Value::from(remux.sample_count)));
    }
    Ok(res)
}

fn t_video_extract_audio(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let remux = hocos_codecs::mp4::extract_audio_m4a(&bytes).map_err(ToolError::parse)?;
    let mut res = finish_bytes(ctx, args, &remux.bytes)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("format".to_string(), Value::from("m4a")));
        pairs.push(("backend".to_string(), Value::from("native")));
        pairs.push(("lossless".to_string(), Value::Bool(true)));
        pairs.push(("duration_secs".to_string(), Value::from(remux.duration_secs)));
        pairs.push(("track_count".to_string(), Value::from(remux.track_count)));
        pairs.push(("sample_count".to_string(), Value::from(remux.sample_count)));
    }
    Ok(res)
}

fn t_media_backends(ctx: &mut Ctx, _args: &Value) -> Result<Value, ToolError> {
    let check = |name: &'static str| {
        let path = find_in_path(name);
        (
            name,
            obj(vec![
                ("installed", Value::Bool(path.is_some())),
                ("path", path.map(|p| Value::from(p.display().to_string())).unwrap_or(Value::Null)),
            ]),
        )
    };
    Ok(obj(vec![
        ("allow_exec", Value::Bool(ctx.policy.allow_exec)),
        ("native_audio", Value::Arr(vec![Value::from("wav"), Value::from("flac (constant/verbatim)"), Value::from("mp3 (info/lossless trim & merge)")])),
        ("native_video_info", Value::Arr(vec![Value::from("mp4"), Value::from("mov"), Value::from("avi"), Value::from("mkv"), Value::from("webm")])),
        ("native_video_remux", Value::Arr(vec![Value::from("mp4 lossless trim (keyframe-snapped)"), Value::from("mp4 -> m4a audio extract")])),
        ("external", obj(vec![check("ffmpeg"), check("ffprobe"), check("sqlite3"), check("7z"), check("curl")])),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("audio.info", "audio", "Inspect WAV, MP3 (ID3 + frame), or FLAC metadata natively")
            .param(Param::string("input_path", "audio file path (WAV/MP3/FLAC)").optional())
            .param(Param::string("input_base64", "audio bytes in base64").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "wav", "mp3", "flac", "id3", "duration", "metadata", "sample rate"])
            .returns("{format, sample_rate, channels, duration_secs, ...}")
            .handler(t_audio_info),
        Tool::new("audio.trim", "audio", "Trim a WAV or MP3 (lossless frame-boundary) between start_ms and end_ms")
            .param(Param::string("input_path", "WAV or MP3 file path").optional())
            .param(Param::string("input_base64", "audio bytes in base64").optional())
            .param(Param::integer("start_ms", "start offset in milliseconds").default(0))
            .param(Param::integer("end_ms", "end offset in milliseconds").optional())
            .param(Param::integer("bits", "WAV output bit depth (8,16,24,32)").optional())
            .param(Param::string("output_path", "destination audio path").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "trim", "cut", "wav", "mp3", "lossless"])
            .returns("{output_path|base64, bytes, info|frames}")
            .handler(t_audio_trim),
        Tool::new("audio.merge", "audio", "Concatenate multiple WAV or MP3 (lossless frame-boundary) files")
            .param(Param::array("paths", "ordered list of WAV or MP3 file paths"))
            .param(Param::integer("bits", "WAV output bit depth (8,16,24,32)").optional())
            .param(Param::string("output_path", "destination audio path").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "merge", "concat", "join wav", "join mp3"])
            .returns("{output_path|base64, bytes, info|frames}")
            .handler(t_audio_merge),
        Tool::new("audio.split", "audio", "Split a WAV file into fixed-duration segments")
            .param(Param::string("input_path", "WAV file path").optional())
            .param(Param::string("input_base64", "WAV bytes in base64").optional())
            .param(Param::number("part_secs", "segment length in seconds").default(10.0).min(0.1))
            .param(Param::string("output_dir", "directory to write part files").optional())
            .param(Param::string("prefix", "filename prefix").default("part"))
            .permission(Permission::Read)
            .keywords(&["audio", "split", "segment", "wav"])
            .returns("{part_count, parts}")
            .handler(t_audio_split),
        Tool::new("audio.normalize", "audio", "Peak-normalize a WAV file")
            .param(Param::string("input_path", "WAV file path").optional())
            .param(Param::string("input_base64", "WAV bytes in base64").optional())
            .param(Param::number("target_peak", "target peak amplitude (0.01..1.0)").default(0.95).min(0.01).max(1.0))
            .param(Param::integer("bits", "output bit depth (8,16,24,32)").optional())
            .param(Param::string("output_path", "destination WAV path").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "normalize", "volume", "loudness", "wav"])
            .returns("{output_path|base64, bytes, info}")
            .handler(t_audio_normalize),
        Tool::new("audio.resample", "audio", "Change the sample rate of a WAV file")
            .param(Param::string("input_path", "WAV file path").optional())
            .param(Param::string("input_base64", "WAV bytes in base64").optional())
            .param(Param::integer("sample_rate", "target sample rate in Hz").min(8000.0).max(192000.0))
            .param(Param::string("output_path", "destination WAV path").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "resample", "sample rate", "wav"])
            .returns("{output_path|base64, bytes, info}")
            .handler(t_audio_resample),
        Tool::new("audio.channels", "audio", "Convert channel count (e.g. stereo to mono)")
            .param(Param::string("input_path", "WAV file path").optional())
            .param(Param::string("input_base64", "WAV bytes in base64").optional())
            .param(Param::integer("channels", "target channels (1 or 2)").min(1.0).max(8.0))
            .param(Param::string("output_path", "destination WAV path").optional())
            .permission(Permission::Read)
            .keywords(&["audio", "channels", "mono", "stereo", "wav"])
            .returns("{output_path|base64, bytes, info}")
            .handler(t_audio_channels),
        Tool::new("audio.waveform", "audio", "Compute min/max waveform envelope points from a WAV")
            .param(Param::string("input_path", "WAV file path").optional())
            .param(Param::string("input_base64", "WAV bytes in base64").optional())
            .param(Param::integer("points", "number of envelope points").default(128).min(4.0).max(4096.0))
            .permission(Permission::Read)
            .keywords(&["audio", "waveform", "envelope", "peaks", "wav"])
            .returns("{duration_secs, points, waveform:[[min,max]]}")
            .handler(t_audio_waveform),
        Tool::new("audio.convert", "audio", "Convert audio format (native WAV bit-depth; mp3/flac/ogg via optional ffmpeg)")
            .param(Param::string("input_path", "source audio path"))
            .param(Param::string("output_path", "destination audio path"))
            .param(Param::integer("bits", "WAV bit depth override").optional())
            .param(Param::string("bitrate", "ffmpeg bitrate, e.g. 192k").optional())
            .param(Param::integer("sample_rate", "target sample rate").optional())
            .param(Param::integer("channels", "target channel count").optional())
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["audio", "convert", "wav", "mp3", "flac", "ogg", "ffmpeg"])
            .returns("{output_path, bytes, backend}")
            .handler(t_audio_convert),
        Tool::new("video.info", "video", "Inspect video metadata (native MP4/MOV header, or full ffprobe with --allow-exec)")
            .param(Param::string("input_path", "video file path"))
            .permission(Permission::Read)
            .keywords(&["video", "info", "metadata", "mp4", "mov", "ffprobe", "duration"])
            .returns("MP4/MOV metadata or ffprobe JSON")
            .handler(t_video_info),
        Tool::new("video.convert", "video", "Convert, trim or resize video (via optional ffmpeg backend)")
            .param(Param::string("input_path", "source video path"))
            .param(Param::string("output_path", "destination video or audio path"))
            .param(Param::string("start", "start timestamp (e.g. 00:00:05)").optional())
            .param(Param::string("duration", "clip duration (e.g. 10)").optional())
            .param(Param::string("scale", "ffmpeg scale filter (e.g. 1280:-1)").optional())
            .param(Param::integer("crf", "quality factor 0..51 (lower = better)").optional())
            .permission(Permission::Read)
            .permission(Permission::Write)
            .permission(Permission::Execute)
            .keywords(&["video", "convert", "trim", "resize", "extract audio", "ffmpeg"])
            .returns("{output_path, bytes, backend}")
            .handler(t_video_convert),
        Tool::new("video.trim", "video", "Losslessly trim an MP4/MOV clip on keyframe boundaries into a playable .mp4 (pure Rust, no ffmpeg)")
            .param(Param::string("input_path", "source MP4/MOV file path").optional())
            .param(Param::string("input_base64", "MP4 bytes in base64").optional())
            .param(Param::integer("start_ms", "target start time in ms (snaps to preceding keyframe)").default(0))
            .param(Param::integer("end_ms", "target end time in ms (omit for end of file)").optional())
            .param(Param::string("output_path", "destination .mp4 path").optional())
            .permission(Permission::Read)
            .keywords(&["video", "trim", "cut", "clip", "mp4", "lossless", "no ffmpeg"])
            .returns("{output_path|base64, bytes, actual_start_secs, duration_secs, track_count, lossless}")
            .handler(t_video_trim),
        Tool::new("video.extract_audio", "video", "Losslessly extract audio track from an MP4/MOV into a playable .m4a (pure Rust, no ffmpeg)")
            .param(Param::string("input_path", "source MP4/MOV file path").optional())
            .param(Param::string("input_base64", "MP4 bytes in base64").optional())
            .param(Param::string("output_path", "destination .m4a path").optional())
            .permission(Permission::Read)
            .keywords(&["video", "extract audio", "mp4 to m4a", "audio track", "lossless", "no ffmpeg"])
            .returns("{output_path|base64, bytes, duration_secs, track_count, lossless}")
            .handler(t_video_extract_audio),
        Tool::new("media.backends", "audio", "Report native media capabilities and installed external backends (ffmpeg/ffprobe/sqlite3/7z/curl)")
            .permission(Permission::Read)
            .keywords(&["media", "backends", "ffmpeg", "ffprobe", "capabilities", "probe"])
            .returns("{allow_exec, native_audio, native_video_info, external}")
            .handler(t_media_backends),
    ]
}
