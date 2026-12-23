//! Optional local JSONL token-savings tracker (`cli gain`).
//!
//! Writes only when tracking is explicitly enabled (`--track`, `--gain-log`,
//! or `HOCOS_GAIN_LOG` / `HOCOS_GAIN=1`) and never writes in `--read-only` mode.

use hocos_core::json::{obj, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn default_log_path() -> PathBuf {
    if let Ok(p) = std::env::var("HOCOS_GAIN_LOG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(base) = std::env::var("XDG_DATA_HOME") {
        if !base.trim().is_empty() {
            return PathBuf::from(base).join("hocos").join("gain.jsonl");
        }
    }
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        if !base.trim().is_empty() {
            return PathBuf::from(base).join("hocos").join("gain.jsonl");
        }
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".hocos").join("gain.jsonl");
        }
    }
    std::env::temp_dir().join("hocos-gain.jsonl")
}

pub fn active_log_path(explicit: Option<&Path>, track_flag: bool) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Ok(p) = std::env::var("HOCOS_GAIN_LOG") {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if track_flag || std::env::var("HOCOS_GAIN").ok().as_deref() == Some("1") {
        return Some(default_log_path());
    }
    None
}

pub fn record(path: &Path, tool: &str, mode: &str, raw_bytes: usize, emitted_bytes: usize) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let saved = raw_bytes as i64 - emitted_bytes as i64;
    let rec = obj(vec![
        ("ts", Value::from(ts)),
        ("tool", Value::from(tool)),
        ("mode", Value::from(mode)),
        ("raw_bytes", Value::from(raw_bytes)),
        ("emitted_bytes", Value::from(emitted_bytes)),
        ("saved_bytes", Value::from(saved)),
    ]);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", rec.to_json());
    }
}

#[derive(Default)]
struct ToolStat {
    calls: u64,
    raw_bytes: u64,
    emitted_bytes: u64,
    saved_bytes: i64,
}

pub fn run_gain(args: &[String], explicit_log: Option<&Path>, read_only: bool, pretty: bool) -> Result<i32, String> {
    let mut json_mode = false;
    let mut by_tool = false;
    let mut reset = false;
    let mut assume_yes = false;
    let mut limit: usize = 20;
    let mut log_path = explicit_log.map(|p| p.to_path_buf()).unwrap_or_else(default_log_path);

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json_mode = true,
            "--by-tool" => by_tool = true,
            "--reset" => reset = true,
            "--yes" | "-y" => assume_yes = true,
            "--limit" => {
                i += 1;
                let s = args.get(i).ok_or("missing value for --limit")?;
                limit = s.parse().map_err(|_| "invalid --limit")?;
            }
            "--file" | "--gain-log" => {
                i += 1;
                let s = args.get(i).ok_or("missing value for --file")?;
                log_path = PathBuf::from(s);
            }
            other => return Err(format!("unknown option for gain: {}", other)),
        }
        i += 1;
    }

    if reset {
        if read_only {
            return Err("cannot reset gain log in --read-only mode".into());
        }
        if !assume_yes {
            return Err(format!("refusing to delete '{}' without --yes", log_path.display()));
        }
        if log_path.exists() {
            fs::remove_file(&log_path).map_err(|e| format!("failed to remove '{}': {}", log_path.display(), e))?;
        }
        println!("reset {}", log_path.display());
        return Ok(0);
    }

    let mut total_calls = 0u64;
    let mut total_raw = 0u64;
    let mut total_emitted = 0u64;
    let mut total_saved = 0i64;
    let mut stats: HashMap<String, ToolStat> = HashMap::new();

    if log_path.exists() {
        let f = fs::File::open(&log_path).map_err(|e| format!("failed to read '{}': {}", log_path.display(), e))?;
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let Ok(v) = hocos_core::json::parse(t) else {
                continue;
            };
            let tool = v.get("tool").and_then(|x| x.as_str()).unwrap_or("unknown").to_string();
            let raw = v.get("raw_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
            let emit = v.get("emitted_bytes").and_then(|x| x.as_u64()).unwrap_or(0);
            let saved = v.get("saved_bytes").and_then(|x| x.as_i64()).unwrap_or(raw as i64 - emit as i64);
            total_calls += 1;
            total_raw += raw;
            total_emitted += emit;
            total_saved += saved;
            let st = stats.entry(tool).or_default();
            st.calls += 1;
            st.raw_bytes += raw;
            st.emitted_bytes += emit;
            st.saved_bytes += saved;
        }
    }

    let pct = if total_raw > 0 {
        (total_saved as f64 / total_raw as f64) * 100.0
    } else {
        0.0
    };
    let est_tokens_saved = total_saved / 4;

    let mut ranked: Vec<(String, ToolStat)> = stats.into_iter().collect();
    ranked.sort_by(|a, b| b.1.saved_bytes.cmp(&a.1.saved_bytes));
    ranked.truncate(limit);

    if json_mode {
        let per_tool = Value::Arr(
            ranked
                .iter()
                .map(|(tool, st)| {
                    obj(vec![
                        ("tool", Value::from(tool.as_str())),
                        ("calls", Value::from(st.calls)),
                        ("raw_bytes", Value::from(st.raw_bytes)),
                        ("emitted_bytes", Value::from(st.emitted_bytes)),
                        ("saved_bytes", Value::from(st.saved_bytes)),
                        ("est_tokens_saved", Value::from(st.saved_bytes / 4)),
                    ])
                })
                .collect(),
        );
        let out = obj(vec![
            ("log_path", Value::from(log_path.display().to_string())),
            ("calls", Value::from(total_calls)),
            ("raw_bytes", Value::from(total_raw)),
            ("emitted_bytes", Value::from(total_emitted)),
            ("saved_bytes", Value::from(total_saved)),
            ("saved_pct", Value::from((pct * 10.0).round() / 10.0)),
            ("est_tokens_saved", Value::from(est_tokens_saved)),
            ("by_tool", per_tool),
        ]);
        if pretty {
            println!("{}", out.to_json_pretty());
        } else {
            println!("{}", out.to_json());
        }
        return Ok(0);
    }

    println!(
        "gain ({}) — {} calls | raw {} B | emitted {} B | saved {} B ({:.1}%) | ~{} tokens saved",
        log_path.display(),
        total_calls,
        total_raw,
        total_emitted,
        total_saved,
        pct,
        est_tokens_saved
    );
    if by_tool && !ranked.is_empty() {
        for (tool, st) in ranked {
            let tp = if st.raw_bytes > 0 {
                (st.saved_bytes as f64 / st.raw_bytes as f64) * 100.0
            } else {
                0.0
            };
            println!(
                "  {:<22} {:>4} calls  saved {:>8} B ({:>5.1}%)  ~{} tok",
                tool,
                st.calls,
                st.saved_bytes,
                tp,
                st.saved_bytes / 4
            );
        }
    } else if total_calls == 0 {
        println!("  (no records yet — pass --track or set HOCOS_GAIN_LOG=<path>)");
    }
    Ok(0)
}
