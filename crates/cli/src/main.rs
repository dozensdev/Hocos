//! `cli`: fast, zero-dependency universal conversion and automation engine.

mod gain;
mod http;
mod mcp;
mod recipe;

use hocos_core::json::{obj, Value};
use hocos_core::{CallOptions, CancelToken, Engine, Policy, BRAND, VERSION};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

struct GlobalOpts {
    policy: Policy,
    pretty: bool,
    compact: bool,
    toon: bool,
    track: bool,
    gain_log: Option<PathBuf>,
    max_chars: Option<usize>,
    pick: Option<String>,
}

fn usage() {
    println!(
        "{brand} {ver} — universal tool engine (Rust, zero external crates)

USAGE:
  {brand} [OPTIONS] <COMMAND> [ARGS]

COMMANDS:
  list [--category C] [--search S] [--names|--brief|--categories|--full|--json]
                                                       List available tools
  search <query> [--category C] [--limit N] [--json]   Search tools by task
  info <tool> [--json]                                 Show tool schema & docs
  route <task> [--limit N] [--json]                    Pick best tool for a task
  plan <steps-json|@file> [--mode chain|batch]         Preview workflow & permissions
  chain <steps-json|@file> [--continue]                Execute tools sequentially
  batch <ops-json|@file> [--parallel] [--max-concurrency N] [--stop-on-error]
                                                       Execute operations together
  call <tool> [--arg k=v ...] [--json OBJ|@file] [--stdin] [--raw]
                                                       Execute one tool
  recipe <list|show|run> [name] [--input-path P|--stdin]
                                                       Zero-config named pipelines
  gain [--json] [--by-tool] [--limit N] [--reset --yes]
                                                       Show token-savings log
  metrics                                              Show engine metrics
  rpc [--compact]                                      JSON-RPC 2.0 over stdio
  mcp [--compact] [--categories a,b]                   MCP server over stdio
  serve [--addr 127.0.0.1:8787] [--token T] [--max-body N]
                                                       HTTP/1.1 API server
  version                                              Print version
  help                                                 Print this help

POLICY & OUTPUT OPTIONS:
  --root <dir>          Add allowed sandbox root (repeatable)
  --read-only           Deny all write/delete operations
  --allow-net           Allow outbound network tools
  --net-allow <host>    Allowlist hostname (repeatable)
  --allow-private-net   Allow loopback/private network targets
  --allow-exec          Allow optional external backends (ffmpeg, sqlite3, 7z)
  --yes, -y             Skip destructive confirmation prompts
  --max-input <bytes>   Max input bytes (default 64 MiB)
  --max-output <bytes>  Max output bytes (default 16 MiB)
  --max-chars <n>       Hard-cap printed output chars (LLM token guard)
  --timeout <ms>        Per-call timeout in ms (default 30000)
  --audit-log <path>    Append JSONL audit records to path
  --rate-limit <n>      HTTP requests per minute per IP (0 = unlimited)
  --pick <path>         Project a dotted field from result
  --format toon|--toon  Encode uniform JSON arrays as TOON when smaller
  --compact, --bare     Omit meta envelope (print result or error only)
  --track               Append token-savings entry to gain JSONL log
  --gain-log <path>     Override gain JSONL log path (implies --track)
  --pretty              Pretty-print JSON output",
        brand = BRAND,
        ver = VERSION
    );
}

fn next_val<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(|s| s.as_str()).ok_or_else(|| format!("missing value for {}", flag))
}

fn parse_global(raw: &[String]) -> Result<(GlobalOpts, Vec<String>), String> {
    let mut policy = Policy::default();
    let mut roots_set = false;
    let mut pretty = false;
    let mut compact = false;
    let mut toon = false;
    let mut track = false;
    let mut gain_log = None;
    let mut max_chars = None;
    let mut pick = None;
    let mut rest = Vec::new();
    let mut i = 0;

    while i < raw.len() {
        let a = raw[i].as_str();
        match a {
            "--root" => {
                let dir = PathBuf::from(next_val(raw, &mut i, a)?);
                if !roots_set {
                    policy.roots.clear();
                    roots_set = true;
                    if let Ok(canon) = std::fs::canonicalize(&dir) {
                        policy.base = canon;
                    }
                }
                policy.allow_dir(&dir).map_err(|e| format!("invalid --root '{}': {}", dir.display(), e))?;
            }
            "--read-only" => policy.read_only = true,
            "--allow-net" => policy.allow_network = true,
            "--net-allow" => policy.net_allowlist.push(next_val(raw, &mut i, a)?.to_string()),
            "--allow-private-net" => policy.allow_private_net = true,
            "--allow-exec" => policy.allow_exec = true,
            "--yes" | "-y" => policy.assume_yes = true,
            "--max-input" => {
                policy.max_input_bytes = next_val(raw, &mut i, a)?.parse().map_err(|_| "invalid --max-input")?;
            }
            "--max-output" => {
                policy.max_output_bytes = next_val(raw, &mut i, a)?.parse().map_err(|_| "invalid --max-output")?;
            }
            "--max-chars" => {
                max_chars = Some(next_val(raw, &mut i, a)?.parse().map_err(|_| "invalid --max-chars")?);
            }
            "--timeout" => {
                policy.timeout_ms = next_val(raw, &mut i, a)?.parse().map_err(|_| "invalid --timeout")?;
            }
            "--audit-log" => policy.audit_log = Some(PathBuf::from(next_val(raw, &mut i, a)?)),
            "--rate-limit" => {
                policy.rate_limit_per_min = next_val(raw, &mut i, a)?.parse().map_err(|_| "invalid --rate-limit")?;
            }
            "--pretty" => pretty = true,
            "--compact" | "--bare" => compact = true,
            "--toon" => toon = true,
            "--format" => {
                let fmt = next_val(raw, &mut i, a)?;
                match fmt.to_ascii_lowercase().as_str() {
                    "toon" => toon = true,
                    "json" => toon = false,
                    other => return Err(format!("invalid --format '{}' (valid: json, toon)", other)),
                }
            }
            "--track" => track = true,
            "--gain-log" => {
                gain_log = Some(PathBuf::from(next_val(raw, &mut i, a)?));
                track = true;
            }
            "--pick" => pick = Some(next_val(raw, &mut i, a)?.to_string()),
            "--" => {
                rest.extend_from_slice(&raw[i + 1..]);
                break;
            }
            _ => rest.push(raw[i].clone()),
        }
        i += 1;
    }
    Ok((GlobalOpts { policy, pretty, compact, toon, track, gain_log, max_chars, pick }, rest))
}

fn load_json_arg(spec: &str) -> Result<Value, String> {
    let text = if let Some(path) = spec.strip_prefix('@') {
        std::fs::read_to_string(path).map_err(|e| format!("failed to read '{}': {}", path, e))?
    } else if spec == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).map_err(|e| format!("failed to read stdin: {}", e))?;
        buf
    } else {
        spec.to_string()
    };
    hocos_core::json::parse(&text).map_err(|e| format!("invalid JSON: {}", e))
}

fn parse_scalar_arg(v: &str) -> Value {
    match v {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => {
            if (v.starts_with('{') && v.ends_with('}')) || (v.starts_with('[') && v.ends_with(']')) {
                if let Ok(parsed) = hocos_core::json::parse(v) {
                    return parsed;
                }
            }
            if let Ok(i) = v.parse::<i64>() {
                return Value::from(i);
            }
            if v.contains('.') || v.contains('e') || v.contains('E') {
                if let Ok(f) = v.parse::<f64>() {
                    if f.is_finite() {
                        return Value::from(f);
                    }
                }
            }
            Value::from(v)
        }
    }
}

fn format_and_print_env(env: &Value, global: &GlobalOpts, tool_label: &str) {
    let gain_log = if !global.policy.read_only {
        gain::active_log_path(global.gain_log.as_deref(), global.track)
    } else {
        None
    };
    let compact_val;
    let target: &Value = if global.compact {
        compact_val = mcp::compact_envelope(env);
        &compact_val
    } else {
        env
    };
    let (mut text, mode) = if global.toon {
        let (t, used) = hocos_codecs::toon::encode_toon_or_json(target, false);
        (t, if used { "toon" } else if global.compact { "compact" } else { "json" })
    } else if global.pretty {
        (target.to_json_pretty(), if global.compact { "compact-pretty" } else { "pretty" })
    } else {
        (target.to_json(), if global.compact { "compact" } else { "json" })
    };
    if let Some(cap) = global.max_chars {
        let mut chars = text.chars();
        let taken: String = chars.by_ref().take(cap).collect();
        if chars.next().is_some() {
            text = format!("{}... [truncated to {} chars]", taken, cap);
        }
    }
    if let Some(log_path) = gain_log {
        // Avoid serializing raw envelope unless needed for gain comparison.
        let raw_len = if !global.compact && !global.toon && !global.pretty && global.max_chars.is_none() {
            text.len()
        } else {
            env.to_json().len()
        };
        let tool_raw = env
            .get("result")
            .and_then(|r| r.get("raw_bytes"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let tool_emit = env
            .get("result")
            .and_then(|r| r.get("emitted_bytes"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let (raw_b, emit_b) = match (tool_raw, tool_emit) {
            (Some(r), Some(e)) if !global.compact && !global.toon && global.max_chars.is_none() => (r, e),
            (Some(r), _) if r > raw_len => (r, text.len()),
            _ => (raw_len, text.len()),
        };
        gain::record(&log_path, tool_label, mode, raw_b, emit_b);
    }
    println!("{}", text);
}

fn print_env(env: &Value, global: &GlobalOpts) {
    format_and_print_env(env, global, "cli");
}

fn print_val(v: &Value, pretty: bool) {
    if pretty {
        println!("{}", v.to_json_pretty());
    } else {
        println!("{}", v.to_json());
    }
}

fn exit_for(env: &Value) -> i32 {
    if env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        0
    } else {
        1
    }
}

fn run_list(engine: &Engine, args: &[String], global: &GlobalOpts) -> Result<i32, String> {
    let mut category = None;
    let mut search = None;
    let mut full = false;
    let mut json_mode = false;
    let mut names_only = false;
    let mut brief = false;
    let mut categories_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" => category = Some(next_val(args, &mut i, "--category")?.to_string()),
            "--search" => search = Some(next_val(args, &mut i, "--search")?.to_string()),
            "--full" => full = true,
            "--json" => json_mode = true,
            "--names" => names_only = true,
            "--brief" => brief = true,
            "--categories" => categories_only = true,
            other => return Err(format!("unknown option for list: {}", other)),
        }
        i += 1;
    }
    if categories_only {
        for (cat, count) in engine.registry().categories() {
            println!("{} ({})", cat, count);
        }
        return Ok(0);
    }
    let mut pairs = Vec::new();
    if let Some(c) = &category {
        pairs.push(("category", Value::from(c.as_str())));
    }
    if let Some(s) = &search {
        pairs.push(("search", Value::from(s.as_str())));
    }
    if full {
        pairs.push(("full", Value::Bool(true)));
    }
    let env = engine.execute("tool.list", &obj(pairs), &CancelToken::new(), &CallOptions::client("cli"));
    if json_mode || full {
        print_env(&env, global);
        return Ok(exit_for(&env));
    }
    if let Some(tools) = env.get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_arr()) {
        if names_only {
            for t in tools {
                println!("{}", t.get("name").and_then(|v| v.as_str()).unwrap_or(""));
            }
            return Ok(0);
        }
        if brief {
            for t in tools {
                let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let sum = t.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                println!("{}: {}", name, sum);
            }
            return Ok(0);
        }
        for t in tools {
            let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let cat = t.get("category").and_then(|v| v.as_str()).unwrap_or("");
            let sum = t.get("summary").and_then(|v| v.as_str()).unwrap_or("");
            println!("{:<24} [{:<8}] {}", name, cat, sum);
        }
        println!("\n{} tools", tools.len());
    }
    Ok(0)
}

fn run_search(engine: &Engine, args: &[String], pretty: bool) -> Result<i32, String> {
    let mut query_parts = Vec::new();
    let mut category = None;
    let mut limit = 10u64;
    let mut json_mode = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--category" => category = Some(next_val(args, &mut i, "--category")?.to_string()),
            "--limit" => limit = next_val(args, &mut i, "--limit")?.parse().map_err(|_| "invalid --limit")?,
            "--json" => json_mode = true,
            other => query_parts.push(other.to_string()),
        }
        i += 1;
    }
    let query = query_parts.join(" ");
    if query.is_empty() {
        return Err("usage: search <query>".into());
    }
    let mut pairs = vec![("query", Value::from(query)), ("limit", Value::from(limit))];
    if let Some(c) = &category {
        pairs.push(("category", Value::from(c.as_str())));
    }
    let env = engine.execute("tool.search", &obj(pairs), &CancelToken::new(), &CallOptions::client("cli"));
    if json_mode {
        print_val(&env, pretty);
        return Ok(exit_for(&env));
    }
    if let Some(res) = env.get("result").and_then(|r| r.get("results")).and_then(|a| a.as_arr()) {
        for r in res {
            let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let score = r.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let sum = r.get("summary").and_then(|v| v.as_str()).unwrap_or("");
            println!("{:<24} {:>5.1}  {}", name, score, sum);
        }
    }
    Ok(0)
}

fn run_call(engine: &Engine, args: &[String], global: &GlobalOpts) -> Result<i32, String> {
    let tool = args.first().ok_or("usage: call <tool> [--arg k=v ...] [--json OBJ|@file] [--stdin] [--raw]")?;
    let mut map: Vec<(String, Value)> = Vec::new();
    let mut raw = false;
    let mut use_stdin = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--arg" | "-a" => {
                let kv = next_val(args, &mut i, "--arg")?;
                let (k, v) = kv.split_once('=').ok_or_else(|| format!("expected k=v for --arg, got '{}'", kv))?;
                let val = if let Some(s) = v.strip_prefix('@') {
                    Value::from(std::fs::read_to_string(s).map_err(|e| format!("failed to read '{}': {}", s, e))?)
                } else {
                    parse_scalar_arg(v)
                };
                map.retain(|(ek, _)| ek != k);
                map.push((k.to_string(), val));
            }
            "--json" | "-j" => {
                let spec = next_val(args, &mut i, "--json")?;
                let v = load_json_arg(spec)?;
                if let Value::Obj(entries) = v {
                    for (k, val) in entries {
                        map.retain(|(ek, _)| ek != &k);
                        map.push((k, val));
                    }
                } else {
                    return Err("--json must be a JSON object".into());
                }
            }
            "--stdin" => use_stdin = true,
            "--raw" => raw = true,
            other => return Err(format!("unknown option for call: {}", other)),
        }
        i += 1;
    }
    if use_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).map_err(|e| format!("failed to read stdin: {}", e))?;
        map.retain(|(ek, _)| ek != "input");
        map.push(("input".to_string(), Value::from(buf)));
    }
    let opts = CallOptions {
        client: "cli",
        pick: global.pick.clone(),
        max_output_bytes: None,
    };
    let env = engine.execute(tool, &Value::obj_owned(map), &CancelToken::new(), &opts);
    if raw && env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        if let Some(res) = env.get("result") {
            match res {
                Value::Str(s) => print!("{}", s),
                Value::Obj(_) => {
                    if let Some(s) = res.get("text").and_then(|v| v.as_str()) {
                        print!("{}", s);
                    } else if let Some(s) = res.get("output").and_then(|v| v.as_str()) {
                        print!("{}", s);
                    } else {
                        print_val(res, global.pretty);
                    }
                }
                other => print_val(other, global.pretty),
            }
            return Ok(0);
        }
    }
    format_and_print_env(&env, global, tool);
    Ok(exit_for(&env))
}

fn run_mcp_cmd(engine: &Engine, rest: &[String], mcp_mode: bool, global_compact: bool) -> Result<i32, String> {
    let mut opts = mcp::McpOpts { compact: global_compact, categories: Vec::new() };
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--compact" | "--bare" => opts.compact = true,
            "--categories" => {
                let raw = next_val(rest, &mut i, "--categories")?;
                for c in raw.split(',') {
                    let t = c.trim();
                    if !t.is_empty() {
                        opts.categories.push(t.to_string());
                    }
                }
            }
            other => return Err(format!("unknown option: {}", other)),
        }
        i += 1;
    }
    mcp::run_stdio(engine, mcp_mode, &opts).map_err(|e| e.to_string())?;
    Ok(0)
}

fn run() -> Result<i32, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.is_empty() {
        usage();
        return Ok(0);
    }
    let (global, args) = parse_global(&raw)?;
    let cmd = match args.first() {
        Some(c) => c.as_str(),
        None => {
            usage();
            return Ok(0);
        }
    };
    let rest = &args[1..];
    match cmd {
        "help" | "-h" | "--help" => {
            usage();
            return Ok(0);
        }
        "version" | "-V" | "--version" => {
            println!("{}", hocos_core::version_line());
            return Ok(0);
        }
        _ => {}
    }

    let registry = hocos_tools::registry();
    let engine = Arc::new(Engine::new(registry, global.policy.clone()).map_err(|e| e.message)?);
    let cancel = CancelToken::new();
    let opts = CallOptions { client: "cli", pick: global.pick.clone(), max_output_bytes: None };

    match cmd {
        "list" => run_list(&engine, rest, &global),
        "search" => run_search(&engine, rest, global.pretty),
        "info" => {
            let tool = rest.first().ok_or("usage: info <tool>")?;
            let env = engine.execute("tool.info", &obj(vec![("tool", Value::from(tool.as_str()))]), &cancel, &opts);
            print_env(&env, &global);
            Ok(exit_for(&env))
        }
        "route" => {
            let mut limit = 5u64;
            let mut task_parts = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--limit" => limit = next_val(rest, &mut i, "--limit")?.parse().map_err(|_| "invalid --limit")?,
                    "--json" => {}
                    other => task_parts.push(other.to_string()),
                }
                i += 1;
            }
            if task_parts.is_empty() {
                return Err("usage: route <task>".into());
            }
            let env = engine.execute(
                "route",
                &obj(vec![("task", Value::from(task_parts.join(" "))), ("limit", Value::from(limit))]),
                &cancel,
                &opts,
            );
            print_env(&env, &global);
            Ok(exit_for(&env))
        }
        "plan" => {
            let spec = rest.first().ok_or("usage: plan <steps-json|@file> [--mode chain|batch]")?;
            let steps = load_json_arg(spec)?;
            let mut mode = "chain".to_string();
            let mut i = 1;
            while i < rest.len() {
                if rest[i] == "--mode" {
                    mode = next_val(rest, &mut i, "--mode")?.to_string();
                }
                i += 1;
            }
            let env = engine.execute("plan", &obj(vec![("steps", steps), ("mode", Value::from(mode))]), &cancel, &opts);
            print_env(&env, &global);
            Ok(exit_for(&env))
        }
        "chain" => {
            let spec = rest.first().ok_or("usage: chain <steps-json|@file> [--continue]")?;
            let steps = load_json_arg(spec)?;
            let stop_on_error = !rest.iter().any(|a| a == "--continue");
            let env = engine.execute(
                "chain",
                &obj(vec![("steps", steps), ("stop_on_error", Value::Bool(stop_on_error))]),
                &cancel,
                &opts,
            );
            print_env(&env, &global);
            Ok(exit_for(&env))
        }
        "batch" => {
            let spec = rest.first().ok_or("usage: batch <ops-json|@file> [--parallel] [--max-concurrency N] [--stop-on-error]")?;
            let ops = load_json_arg(spec)?;
            let mut parallel = false;
            let mut stop_on_error = false;
            let mut max_conc = 8u64;
            let mut i = 1;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--parallel" => parallel = true,
                    "--stop-on-error" => stop_on_error = true,
                    "--max-concurrency" => max_conc = next_val(rest, &mut i, "--max-concurrency")?.parse().map_err(|_| "invalid --max-concurrency")?,
                    other => return Err(format!("unknown option for batch: {}", other)),
                }
                i += 1;
            }
            let env = engine.execute(
                "batch",
                &obj(vec![
                    ("operations", ops),
                    ("parallel", Value::Bool(parallel)),
                    ("stop_on_error", Value::Bool(stop_on_error)),
                    ("max_concurrency", Value::from(max_conc)),
                ]),
                &cancel,
                &opts,
            );
            print_env(&env, &global);
            Ok(exit_for(&env))
        }
        "call" => run_call(&engine, rest, &global),
        "recipe" => {
            let (maybe_env, label) = recipe::run_recipe(&engine, rest, global.pretty)?;
            if let Some(env) = maybe_env {
                format_and_print_env(&env, &global, &label);
                Ok(exit_for(&env))
            } else {
                Ok(0)
            }
        }
        "gain" => gain::run_gain(rest, global.gain_log.as_deref(), global.policy.read_only, global.pretty),
        "metrics" => {
            print_val(&engine.metrics_snapshot(), global.pretty);
            Ok(0)
        }
        "rpc" => run_mcp_cmd(&engine, rest, false, global.compact),
        "mcp" => run_mcp_cmd(&engine, rest, true, global.compact),
        "serve" => {
            let mut addr = "127.0.0.1:8787".to_string();
            let mut token = std::env::var("HOCOS_API_TOKEN").ok().filter(|s| !s.is_empty());
            let mut max_body = (global.policy.max_input_bytes as usize).min(64 * 1024 * 1024);
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--addr" => addr = next_val(rest, &mut i, "--addr")?.to_string(),
                    "--token" => token = Some(next_val(rest, &mut i, "--token")?.to_string()),
                    "--max-body" => max_body = next_val(rest, &mut i, "--max-body")?.parse().map_err(|_| "invalid --max-body")?,
                    other => return Err(format!("unknown option for serve: {}", other)),
                }
                i += 1;
            }
            http::serve(engine, &addr, token, max_body)?;
            Ok(0)
        }
        other => {
            // Convenience: if the first positional arg is a registered tool name, treat it like `call <tool>`.
            if engine.registry().contains(other) {
                run_call(&engine, &args, &global)
            } else {
                Err(format!("unknown command '{}' (run '{} help' for usage)", other, BRAND))
            }
        }
    }
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("error: {}", e);
            std::process::exit(2);
        }
    }
}
