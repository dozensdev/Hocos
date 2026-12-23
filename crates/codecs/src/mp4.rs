//! Pure-Rust lossless MP4 / MOV remuxer (zero re-encoding):
//! - `trim_mp4`: cut video + audio on exact video keyframe boundaries into a playable `.mp4`.
//! - `extract_audio_m4a`: copy the audio track into a playable `.m4a`.
//!
//! Uses a clean single-chunk-per-track layout (`stsc = [1, N, 1]`) with exact `stco`
//! offsets into a newly packed `mdat` box while copying `stsd` codec configs verbatim.

fn be_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(off)?, *b.get(off + 1)?, *b.get(off + 2)?, *b.get(off + 3)?]))
}

fn be_u64(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn write_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let total = (8 + body.len()) as u32;
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn write_box_parts(kind: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = parts.iter().map(|p| p.len()).sum();
    let total = (8 + body_len) as u32;
    let mut out = Vec::with_capacity(8 + body_len);
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    for p in parts {
        out.extend_from_slice(p);
    }
    out
}

#[derive(Clone, Copy)]
struct BoxSpan<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

fn iter_boxes(data: &[u8]) -> Vec<BoxSpan<'_>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let raw_size = be_u32(data, pos).unwrap_or(0) as usize;
        let kind = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        let (hdr, size) = if raw_size == 1 && pos + 16 <= data.len() {
            (16usize, be_u64(data, pos + 8).unwrap_or(0) as usize)
        } else if raw_size == 0 {
            (8usize, data.len() - pos)
        } else {
            (8usize, raw_size)
        };
        if size < hdr || pos + size > data.len() {
            break;
        }
        out.push(BoxSpan { kind, body: &data[pos + hdr..pos + size] });
        pos += size;
    }
    out
}

fn find_box<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    iter_boxes(data).into_iter().find(|b| &b.kind == kind).map(|b| b.body)
}

#[derive(Clone)]
struct SampleInfo {
    offset: u64,
    size: u32,
    duration: u32,
    dts: u64,
    cts: i32,
    is_sync: bool,
}

struct ParsedTrack<'a> {
    handler: [u8; 4],
    timescale: u32,
    raw_tkhd: &'a [u8],
    raw_mdhd: &'a [u8],
    raw_hdlr: &'a [u8],
    raw_minf_header: Option<BoxSpan<'a>>, // vmhd / smhd / etc.
    raw_dinf: Option<&'a [u8]>,
    raw_stsd: &'a [u8],
    has_ctts: bool,
    ctts_version: u8,
    has_stss: bool,
    samples: Vec<SampleInfo>,
}

fn parse_mvhd_timescale(mvhd: &[u8]) -> Result<u32, String> {
    if mvhd.len() < 20 {
        return Err("corrupt mvhd box".into());
    }
    let ver = mvhd[0];
    let ts = if ver == 1 {
        be_u32(mvhd, 20).ok_or("truncated mvhd v1")?
    } else {
        be_u32(mvhd, 12).ok_or("truncated mvhd v0")?
    };
    if ts == 0 {
        return Err("invalid mvhd timescale 0".into());
    }
    Ok(ts)
}

fn parse_mdhd_timescale(mdhd: &[u8]) -> Result<u32, String> {
    if mdhd.len() < 20 {
        return Err("corrupt mdhd box".into());
    }
    let ver = mdhd[0];
    let ts = if ver == 1 {
        be_u32(mdhd, 20).ok_or("truncated mdhd v1")?
    } else {
        be_u32(mdhd, 12).ok_or("truncated mdhd v0")?
    };
    if ts == 0 {
        return Err("invalid mdhd timescale 0".into());
    }
    Ok(ts)
}

fn patch_duration(box_body: &[u8], kind: &[u8; 4], new_dur: u64) -> Vec<u8> {
    let mut b = box_body.to_vec();
    if b.is_empty() {
        return b;
    }
    let ver = b[0];
    let off = match (kind, ver) {
        (b"mvhd", 0) => 16,
        (b"mvhd", 1) => 24,
        (b"mdhd", 0) => 16,
        (b"mdhd", 1) => 24,
        (b"tkhd", 0) => 20,
        (b"tkhd", 1) => 28,
        _ => return b,
    };
    if ver == 1 && off + 8 <= b.len() {
        b[off..off + 8].copy_from_slice(&new_dur.to_be_bytes());
    } else if ver == 0 && off + 4 <= b.len() {
        b[off..off + 4].copy_from_slice(&(new_dur.min(u32::MAX as u64) as u32).to_be_bytes());
    }
    b
}

fn parse_track<'a>(trak: &'a [u8], file_len: usize) -> Result<ParsedTrack<'a>, String> {
    let raw_tkhd = find_box(trak, b"tkhd").ok_or("trak missing tkhd")?;
    let mdia = find_box(trak, b"mdia").ok_or("trak missing mdia")?;
    let raw_mdhd = find_box(mdia, b"mdhd").ok_or("mdia missing mdhd")?;
    let raw_hdlr = find_box(mdia, b"hdlr").ok_or("mdia missing hdlr")?;
    if raw_hdlr.len() < 12 {
        return Err("corrupt hdlr box".into());
    }
    let handler = [raw_hdlr[8], raw_hdlr[9], raw_hdlr[10], raw_hdlr[11]];
    let timescale = parse_mdhd_timescale(raw_mdhd)?;
    let minf = find_box(mdia, b"minf").ok_or("mdia missing minf")?;
    let minf_boxes = iter_boxes(minf);
    let raw_minf_header = minf_boxes
        .iter()
        .find(|b| matches!(&b.kind, b"vmhd" | b"smhd" | b"hmhd" | b"nmhd"))
        .copied();
    let raw_dinf = minf_boxes.iter().find(|b| &b.kind == b"dinf").map(|b| b.body);
    let stbl = minf_boxes.iter().find(|b| &b.kind == b"stbl").map(|b| b.body).ok_or("minf missing stbl")?;
    let raw_stsd = find_box(stbl, b"stsd").ok_or("stbl missing stsd")?;

    // stsz: sample sizes
    let stsz = find_box(stbl, b"stsz").ok_or("stbl missing stsz")?;
    if stsz.len() < 12 {
        return Err("corrupt stsz box".into());
    }
    let default_size = be_u32(stsz, 4).unwrap_or(0);
    let sample_count = be_u32(stsz, 8).unwrap_or(0) as usize;
    let mut sizes = Vec::with_capacity(sample_count);
    if default_size > 0 {
        sizes.resize(sample_count, default_size);
    } else {
        for i in 0..sample_count {
            sizes.push(be_u32(stsz, 12 + i * 4).ok_or("truncated stsz table")?);
        }
    }

    // stco / co64: chunk offsets
    let mut chunk_offsets: Vec<u64> = Vec::new();
    if let Some(stco) = find_box(stbl, b"stco") {
        let cnt = be_u32(stco, 4).unwrap_or(0) as usize;
        for i in 0..cnt {
            chunk_offsets.push(be_u32(stco, 8 + i * 4).ok_or("truncated stco")? as u64);
        }
    } else if let Some(co64) = find_box(stbl, b"co64") {
        let cnt = be_u32(co64, 4).unwrap_or(0) as usize;
        for i in 0..cnt {
            chunk_offsets.push(be_u64(co64, 8 + i * 8).ok_or("truncated co64")?);
        }
    } else {
        return Err("stbl missing stco/co64".into());
    }

    // stsc: sample-to-chunk runs
    let stsc = find_box(stbl, b"stsc").ok_or("stbl missing stsc")?;
    let stsc_cnt = be_u32(stsc, 4).unwrap_or(0) as usize;
    let mut stsc_runs = Vec::with_capacity(stsc_cnt);
    for i in 0..stsc_cnt {
        let first_chunk = be_u32(stsc, 8 + i * 12).ok_or("truncated stsc")?;
        let spc = be_u32(stsc, 12 + i * 12).ok_or("truncated stsc")?;
        stsc_runs.push((first_chunk, spc));
    }

    // Resolve sample byte offsets
    let mut offsets = Vec::with_capacity(sample_count);
    let mut si = 0usize;
    for (ci, &chunk_off) in chunk_offsets.iter().enumerate() {
        let chunk_no = (ci + 1) as u32;
        let mut spc = 1u32;
        for &(fc, s) in &stsc_runs {
            if chunk_no >= fc {
                spc = s;
            } else {
                break;
            }
        }
        let mut cur_off = chunk_off;
        for _ in 0..spc {
            if si >= sample_count {
                break;
            }
            let sz = sizes[si] as u64;
            if cur_off.saturating_add(sz) > file_len as u64 {
                return Err("MP4 sample offset out of file bounds".into());
            }
            offsets.push(cur_off);
            cur_off += sz;
            si += 1;
        }
    }
    if offsets.len() != sample_count {
        return Err("MP4 sample offset table length mismatch".into());
    }

    // stts: decoding durations
    let stts = find_box(stbl, b"stts").ok_or("stbl missing stts")?;
    let stts_cnt = be_u32(stts, 4).unwrap_or(0) as usize;
    let mut durations = Vec::with_capacity(sample_count);
    for i in 0..stts_cnt {
        let count = be_u32(stts, 8 + i * 8).ok_or("truncated stts")? as usize;
        let delta = be_u32(stts, 12 + i * 8).ok_or("truncated stts")?;
        for _ in 0..count {
            if durations.len() < sample_count {
                durations.push(delta);
            }
        }
    }
    durations.resize(sample_count, 0);

    // ctts: optional composition offsets
    let mut cts_list = vec![0i32; sample_count];
    let mut has_ctts = false;
    let mut ctts_version = 0u8;
    if let Some(ctts) = find_box(stbl, b"ctts") {
        has_ctts = true;
        ctts_version = ctts[0];
        let cnt = be_u32(ctts, 4).unwrap_or(0) as usize;
        let mut idx = 0usize;
        for i in 0..cnt {
            let c = be_u32(ctts, 8 + i * 8).unwrap_or(0) as usize;
            let off = be_u32(ctts, 12 + i * 8).unwrap_or(0) as i32;
            for _ in 0..c {
                if idx < sample_count {
                    cts_list[idx] = off;
                    idx += 1;
                }
            }
        }
    }

    // stss: optional sync sample (keyframe) table (1-based)
    let mut has_stss = false;
    let mut is_sync_vec = vec![true; sample_count];
    if let Some(stss) = find_box(stbl, b"stss") {
        has_stss = true;
        is_sync_vec.fill(false);
        let cnt = be_u32(stss, 4).unwrap_or(0) as usize;
        for i in 0..cnt {
            let sn = be_u32(stss, 8 + i * 4).unwrap_or(0) as usize;
            if sn >= 1 && sn <= sample_count {
                is_sync_vec[sn - 1] = true;
            }
        }
    }

    let mut samples = Vec::with_capacity(sample_count);
    let mut dts = 0u64;
    for i in 0..sample_count {
        samples.push(SampleInfo {
            offset: offsets[i],
            size: sizes[i],
            duration: durations[i],
            dts,
            cts: cts_list[i],
            is_sync: is_sync_vec[i],
        });
        dts += durations[i] as u64;
    }

    Ok(ParsedTrack {
        handler,
        timescale,
        raw_tkhd,
        raw_mdhd,
        raw_hdlr,
        raw_minf_header,
        raw_dinf,
        raw_stsd,
        has_ctts,
        ctts_version,
        has_stss,
        samples,
    })
}

fn encode_stts(samples: &[&SampleInfo]) -> Vec<u8> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in samples {
        if let Some(last) = runs.last_mut() {
            if last.1 == s.duration {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, s.duration));
    }
    let mut body = Vec::with_capacity(8 + runs.len() * 8);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (cnt, delta) in runs {
        body.extend_from_slice(&cnt.to_be_bytes());
        body.extend_from_slice(&delta.to_be_bytes());
    }
    write_box(b"stts", &body)
}

fn encode_ctts(samples: &[&SampleInfo], version: u8) -> Vec<u8> {
    let mut runs: Vec<(u32, i32)> = Vec::new();
    for s in samples {
        if let Some(last) = runs.last_mut() {
            if last.1 == s.cts {
                last.0 += 1;
                continue;
            }
        }
        runs.push((1, s.cts));
    }
    let mut body = Vec::with_capacity(8 + runs.len() * 8);
    body.extend_from_slice(&[version, 0, 0, 0]);
    body.extend_from_slice(&(runs.len() as u32).to_be_bytes());
    for (cnt, off) in runs {
        body.extend_from_slice(&cnt.to_be_bytes());
        body.extend_from_slice(&(off as u32).to_be_bytes());
    }
    write_box(b"ctts", &body)
}

fn encode_stss(samples: &[&SampleInfo]) -> Vec<u8> {
    let syncs: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter_map(|(i, s)| if s.is_sync { Some((i + 1) as u32) } else { None })
        .collect();
    let mut body = Vec::with_capacity(8 + syncs.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&(syncs.len() as u32).to_be_bytes());
    for sn in syncs {
        body.extend_from_slice(&sn.to_be_bytes());
    }
    write_box(b"stss", &body)
}

fn encode_stsc_single(sample_count: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(20);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&sample_count.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    write_box(b"stsc", &body)
}

fn encode_stsz(samples: &[&SampleInfo]) -> Vec<u8> {
    let mut body = Vec::with_capacity(12 + samples.len() * 4);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&0u32.to_be_bytes()); // variable sizes
    body.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    for s in samples {
        body.extend_from_slice(&s.size.to_be_bytes());
    }
    write_box(b"stsz", &body)
}

fn encode_stco_single(offset: u32) -> Vec<u8> {
    let mut body = Vec::with_capacity(12);
    body.extend_from_slice(&0u32.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&offset.to_be_bytes());
    write_box(b"stco", &body)
}

fn build_mp4(
    brand: &[u8; 4],
    raw_mvhd: &[u8],
    movie_ts: u32,
    tracks: &[(&ParsedTrack<'_>, Vec<&SampleInfo>)],
    src_data: &[u8],
) -> Result<Vec<u8>, String> {
    let ftyp = write_box_parts(b"ftyp", &[brand, &0u32.to_be_bytes(), brand, b"isom"]);

    // Build mdat payload once and track each track's relative offset inside mdat body.
    let mut mdat_body = Vec::new();
    let mut rel_offsets = Vec::with_capacity(tracks.len());
    for (_, sel) in tracks {
        rel_offsets.push(mdat_body.len());
        for s in sel {
            let start = s.offset as usize;
            let end = start.checked_add(s.size as usize).ok_or("sample offset overflow")?;
            let slice = src_data.get(start..end).ok_or("sample out of bounds")?;
            mdat_body.extend_from_slice(slice);
        }
    }

    let max_dur_secs = tracks
        .iter()
        .map(|(t, sel)| {
            let d: u64 = sel.iter().map(|s| s.duration as u64).sum();
            d as f64 / t.timescale as f64
        })
        .fold(0.0f64, f64::max);
    let movie_dur = (max_dur_secs * movie_ts as f64).round() as u64;

    // Two-pass moov build so stco offsets point accurately into mdat (right after ftyp + moov).
    let build_moov = |mdat_data_start: usize| -> Vec<u8> {
        let mut moov_body = Vec::new();
        let mvhd_p = patch_duration(raw_mvhd, b"mvhd", movie_dur);
        moov_body.extend_from_slice(&write_box(b"mvhd", &mvhd_p));
        for (ti, (t, sel)) in tracks.iter().enumerate() {
            let track_dur_md: u64 = sel.iter().map(|s| s.duration as u64).sum();
            let track_dur_mv = ((track_dur_md as f64 / t.timescale as f64) * movie_ts as f64).round() as u64;
            let tkhd_p = patch_duration(t.raw_tkhd, b"tkhd", track_dur_mv);
            let mdhd_p = patch_duration(t.raw_mdhd, b"mdhd", track_dur_md);

            let mut stbl_body = Vec::new();
            stbl_body.extend_from_slice(&write_box(b"stsd", t.raw_stsd));
            stbl_body.extend_from_slice(&encode_stts(sel));
            if t.has_ctts {
                stbl_body.extend_from_slice(&encode_ctts(sel, t.ctts_version));
            }
            if t.has_stss {
                stbl_body.extend_from_slice(&encode_stss(sel));
            }
            stbl_body.extend_from_slice(&encode_stsc_single(sel.len() as u32));
            stbl_body.extend_from_slice(&encode_stsz(sel));
            let chunk_off = mdat_data_start + rel_offsets[ti];
            stbl_body.extend_from_slice(&encode_stco_single(chunk_off as u32));
            let stbl = write_box(b"stbl", &stbl_body);

            let mut minf_body = Vec::new();
            if let Some(mh) = t.raw_minf_header {
                minf_body.extend_from_slice(&write_box(&mh.kind, mh.body));
            }
            if let Some(dinf) = t.raw_dinf {
                minf_body.extend_from_slice(&write_box(b"dinf", dinf));
            }
            minf_body.extend_from_slice(&stbl);
            let minf = write_box(b"minf", &minf_body);

            let mut mdia_body = Vec::new();
            mdia_body.extend_from_slice(&write_box(b"mdhd", &mdhd_p));
            mdia_body.extend_from_slice(&write_box(b"hdlr", t.raw_hdlr));
            mdia_body.extend_from_slice(&minf);
            let mdia = write_box(b"mdia", &mdia_body);

            let mut trak_body = Vec::new();
            trak_body.extend_from_slice(&write_box(b"tkhd", &tkhd_p));
            trak_body.extend_from_slice(&mdia);
            moov_body.extend_from_slice(&write_box(b"trak", &trak_body));
        }
        write_box(b"moov", &moov_body)
    };

    let moov_probe = build_moov(0);
    let mdat_data_start = ftyp.len() + moov_probe.len() + 8;
    if mdat_data_start + mdat_body.len() > u32::MAX as usize {
        return Err("output MP4 exceeds 4 GiB 32-bit stco limit".into());
    }
    let moov = build_moov(mdat_data_start);
    let mdat = write_box(b"mdat", &mdat_body);

    let mut out = Vec::with_capacity(ftyp.len() + moov.len() + mdat.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out.extend_from_slice(&mdat);
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct RemuxResult {
    pub bytes: Vec<u8>,
    pub duration_secs: f64,
    pub track_count: usize,
    pub sample_count: usize,
    pub actual_start_secs: f64,
}

/// Losslessly trim an MP4/MOV file to `[start_ms, end_ms]` snapped to video keyframes.
pub fn trim_mp4(data: &[u8], start_ms: u64, end_ms: Option<u64>) -> Result<RemuxResult, String> {
    let moov = find_box(data, b"moov").ok_or("not a valid MP4: missing moov box")?;
    let mvhd = find_box(moov, b"mvhd").ok_or("MP4 moov missing mvhd")?;
    let movie_ts = parse_mvhd_timescale(mvhd)?;

    let mut parsed = Vec::new();
    for b in iter_boxes(moov) {
        if &b.kind == b"trak" {
            if let Ok(t) = parse_track(b.body, data.len()) {
                if matches!(&t.handler, b"vide" | b"soun") && !t.samples.is_empty() {
                    parsed.push(t);
                }
            }
        }
    }
    if parsed.is_empty() {
        return Err("no supported video/audio tracks found in MP4".into());
    }

    // Snap trim window to the video track's sync sample (keyframe) boundaries.
    let target_start = start_ms as f64 / 1000.0;
    let target_end = end_ms.map(|e| e as f64 / 1000.0);

    let (actual_start, actual_end) = if let Some(vt) = parsed.iter().find(|t| &t.handler == b"vide") {
        let start_tick = (target_start * vt.timescale as f64).round() as u64;
        let start_idx = vt
            .samples
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_sync && s.dts <= start_tick)
            .map(|(i, _)| i)
            .last()
            .unwrap_or(0);
        let a_start = vt.samples[start_idx].dts as f64 / vt.timescale as f64;
        let a_end = match target_end {
            Some(te) => {
                let end_tick = (te * vt.timescale as f64).round() as u64;
                vt.samples
                    .iter()
                    .find(|s| s.dts >= end_tick)
                    .map(|s| s.dts as f64 / vt.timescale as f64)
                    .unwrap_or_else(|| {
                        let last = &vt.samples[vt.samples.len() - 1];
                        (last.dts + last.duration as u64) as f64 / vt.timescale as f64
                    })
            }
            None => {
                let last = &vt.samples[vt.samples.len() - 1];
                (last.dts + last.duration as u64) as f64 / vt.timescale as f64
            }
        };
        (a_start, a_end.max(a_start))
    } else {
        let last_t = &parsed[0];
        let total = last_t.samples.last().map(|s| (s.dts + s.duration as u64) as f64 / last_t.timescale as f64).unwrap_or(0.0);
        (target_start.min(total), target_end.unwrap_or(total).min(total))
    };

    let mut selected: Vec<(&ParsedTrack<'_>, Vec<&SampleInfo>)> = Vec::new();
    let mut total_samples = 0usize;
    for t in &parsed {
        let st = (actual_start * t.timescale as f64).round() as u64;
        let et = (actual_end * t.timescale as f64).round() as u64;
        let sel: Vec<&SampleInfo> = t.samples.iter().filter(|s| s.dts >= st && s.dts < et).collect();
        if !sel.is_empty() {
            total_samples += sel.len();
            selected.push((t, sel));
        }
    }
    if selected.is_empty() {
        return Err("no samples fall within the requested trim range".into());
    }
    let out = build_mp4(b"isom", mvhd, movie_ts, &selected, data)?;
    Ok(RemuxResult {
        bytes: out,
        duration_secs: ((actual_end - actual_start) * 1000.0).round() / 1000.0,
        track_count: selected.len(),
        sample_count: total_samples,
        actual_start_secs: (actual_start * 1000.0).round() / 1000.0,
    })
}

/// Losslessly extract the audio track(s) from an MP4/MOV into a playable `.m4a`.
pub fn extract_audio_m4a(data: &[u8]) -> Result<RemuxResult, String> {
    let moov = find_box(data, b"moov").ok_or("not a valid MP4: missing moov box")?;
    let mvhd = find_box(moov, b"mvhd").ok_or("MP4 moov missing mvhd")?;
    let movie_ts = parse_mvhd_timescale(mvhd)?;

    let mut audio_tracks = Vec::new();
    for b in iter_boxes(moov) {
        if &b.kind == b"trak" {
            if let Ok(t) = parse_track(b.body, data.len()) {
                if &t.handler == b"soun" && !t.samples.is_empty() {
                    audio_tracks.push(t);
                }
            }
        }
    }
    if audio_tracks.is_empty() {
        return Err("no audio track found in MP4".into());
    }
    let selected: Vec<(&ParsedTrack<'_>, Vec<&SampleInfo>)> = audio_tracks
        .iter()
        .map(|t| (t, t.samples.iter().collect()))
        .collect();
    let total_samples: usize = selected.iter().map(|(_, s)| s.len()).sum();
    let dur_secs = selected
        .iter()
        .map(|(t, sel)| sel.iter().map(|s| s.duration as u64).sum::<u64>() as f64 / t.timescale as f64)
        .fold(0.0f64, f64::max);
    let out = build_mp4(b"M4A ", mvhd, movie_ts, &selected, data)?;
    Ok(RemuxResult {
        bytes: out,
        duration_secs: (dur_secs * 1000.0).round() / 1000.0,
        track_count: selected.len(),
        sample_count: total_samples,
        actual_start_secs: 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_trak(handler: &[u8; 4], ts: u32, sample_sizes: &[u32], delta: u32, offset: u32, syncs: Option<&[u32]>) -> Vec<u8> {
        let tkhd = vec![0u8; 84];
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&ts.to_be_bytes());
        let mut hdlr = vec![0u8; 24];
        hdlr[8..12].copy_from_slice(handler);
        let stsd = vec![0u8; 8];
        let mut stts = vec![0u8; 16];
        stts[4..8].copy_from_slice(&1u32.to_be_bytes());
        stts[8..12].copy_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
        stts[12..16].copy_from_slice(&delta.to_be_bytes());
        let mut stsc = vec![0u8; 20];
        stsc[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsc[8..12].copy_from_slice(&1u32.to_be_bytes());
        stsc[12..16].copy_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
        stsc[16..20].copy_from_slice(&1u32.to_be_bytes());
        let mut stsz = Vec::with_capacity(12 + sample_sizes.len() * 4);
        stsz.extend_from_slice(&0u32.to_be_bytes());
        stsz.extend_from_slice(&0u32.to_be_bytes());
        stsz.extend_from_slice(&(sample_sizes.len() as u32).to_be_bytes());
        for &s in sample_sizes {
            stsz.extend_from_slice(&s.to_be_bytes());
        }
        let mut stco = vec![0u8; 12];
        stco[4..8].copy_from_slice(&1u32.to_be_bytes());
        stco[8..12].copy_from_slice(&offset.to_be_bytes());

        let mut stbl_body = Vec::new();
        stbl_body.extend_from_slice(&write_box(b"stsd", &stsd));
        stbl_body.extend_from_slice(&write_box(b"stts", &stts));
        if let Some(sy) = syncs {
            let mut stss = vec![0u8; 8 + sy.len() * 4];
            stss[4..8].copy_from_slice(&(sy.len() as u32).to_be_bytes());
            for (i, &n) in sy.iter().enumerate() {
                stss[8 + i * 4..12 + i * 4].copy_from_slice(&n.to_be_bytes());
            }
            stbl_body.extend_from_slice(&write_box(b"stss", &stss));
        }
        stbl_body.extend_from_slice(&write_box(b"stsc", &stsc));
        stbl_body.extend_from_slice(&write_box(b"stsz", &stsz));
        stbl_body.extend_from_slice(&write_box(b"stco", &stco));
        let minf = write_box(b"minf", &write_box(b"stbl", &stbl_body));
        let mut mdia_body = Vec::new();
        mdia_body.extend_from_slice(&write_box(b"mdhd", &mdhd));
        mdia_body.extend_from_slice(&write_box(b"hdlr", &hdlr));
        mdia_body.extend_from_slice(&minf);
        let mdia = write_box(b"mdia", &mdia_body);
        let mut trak_body = Vec::new();
        trak_body.extend_from_slice(&write_box(b"tkhd", &tkhd));
        trak_body.extend_from_slice(&mdia);
        write_box(b"trak", &trak_body)
    }

    #[test]
    fn trims_video_keyframe_and_extracts_audio() {
        let ftyp = write_box_parts(b"ftyp", &[b"isom", &0u32.to_be_bytes(), b"isom"]);
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        let vsizes = [10u32; 4]; // 4 frames @ 1s each, keyframes at 1 and 3
        let asizes = [8u32; 4];  // 4 audio samples @ 1s each
        let mdat_payload = vec![0xABu8; 40 + 32];
        let probe_v = make_trak(b"vide", 1000, &vsizes, 1000, 0, Some(&[1, 3]));
        let probe_a = make_trak(b"soun", 1000, &asizes, 1000, 0, None);
        let moov_len = write_box(b"moov", &[write_box(b"mvhd", &mvhd), probe_v, probe_a].concat()).len();
        let mdat_start = (ftyp.len() + moov_len + 8) as u32;
        let vt = make_trak(b"vide", 1000, &vsizes, 1000, mdat_start, Some(&[1, 3]));
        let at = make_trak(b"soun", 1000, &asizes, 1000, mdat_start + 40, None);
        let moov = write_box(b"moov", &[write_box(b"mvhd", &mvhd), vt, at].concat());
        let mdat = write_box(b"mdat", &mdat_payload);
        let mp4 = [ftyp, moov, mdat].concat();

        let trimmed = trim_mp4(&mp4, 2500, Some(4000)).unwrap();
        assert_eq!(trimmed.actual_start_secs, 2.0); // snapped back to keyframe #3
        assert_eq!(trimmed.duration_secs, 2.0);
        assert_eq!(trimmed.track_count, 2);
        assert_eq!(trimmed.sample_count, 4); // 2 video + 2 audio

        let audio = extract_audio_m4a(&mp4).unwrap();
        assert_eq!(audio.track_count, 1);
        assert_eq!(audio.sample_count, 4);
        assert_eq!(&audio.bytes[8..12], b"M4A ");
    }
}
