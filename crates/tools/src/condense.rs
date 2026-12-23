//! Token-efficiency tools: `text.condense`, `logs.condense`, `code.outline`, `data.to_toon`.

use crate::common::{finish_text, input_text};
use hocos_codecs::{cmd_condense, condense, outline, toon};
use hocos_core::json::{obj, Value};
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

fn text_condense(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mode_str = args.get("mode").and_then(|v| v.as_str()).unwrap_or("auto");
    let mode = condense::CondenseMode::parse(mode_str).map_err(|e| ToolError::invalid_param("mode", e))?;

    let head = args
        .get("head")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(condense::DEFAULT_HEAD_LINES);
    let tail = args
        .get("tail")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(condense::DEFAULT_TAIL_LINES);
    let max_line_chars = args
        .get("max_line_chars")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(condense::DEFAULT_MAX_LINE_CHARS);
    let opts = condense::CondenseOpts {
        head_lines: head,
        tail_lines: tail,
        max_line_chars,
    };

    let rep = if let Some(arr) = args.get("methods").and_then(|v| v.as_arr()) {
        let mut names = Vec::with_capacity(arr.len());
        for item in arr {
            let s = item
                .as_str()
                .ok_or_else(|| ToolError::invalid_param("methods", "methods entries must be strings"))?;
            let info = condense::method_info(s).ok_or_else(|| {
                ToolError::invalid_param(
                    "methods",
                    format!(
                        "unknown method '{}' (valid: ansi, progress, dedup, base64-elide, grep-group, web-md, md-slim, toon, lockfile, cap)",
                        s
                    ),
                )
            })?;
            names.push(info.name);
        }
        condense::run_methods(&input, "custom", &names, &opts)
    } else {
        condense::condense(&input, mode, &opts)
    };

    let methods_val = Value::Arr(rep.methods.iter().map(|m| Value::from(*m)).collect());
    finish_text(
        ctx,
        args,
        &rep.text,
        vec![
            ("mode", Value::from(rep.mode)),
            ("methods", methods_val),
            ("raw_bytes", Value::from(rep.raw_bytes)),
            ("emitted_bytes", Value::from(rep.emitted_bytes)),
            ("est_tokens_saved", Value::from(rep.est_tokens_saved)),
            ("short_circuited", Value::Bool(rep.short_circuited)),
        ],
    )
}

fn logs_condense(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let normalize = args.get("normalize").and_then(|v| v.as_bool()).unwrap_or(true);
    let sort_mode = args.get("sort").and_then(|v| v.as_str()).unwrap_or("count");
    let sort_by_count = sort_mode != "order";
    let top = args.get("top").and_then(|v| v.as_u64()).map(|n| n as usize);
    let include_samples = args.get("include_samples").and_then(|v| v.as_bool()).unwrap_or(false);

    let res = cmd_condense::condense_logs(&input, normalize, sort_by_count, top, include_samples);
    let raw_bytes = input.len();
    let emitted_bytes = res.text.len();
    let est_tokens_saved =
        condense::estimate_tokens(&input) as i64 - condense::estimate_tokens(&res.text) as i64;
    let groups_val = Value::Arr(
        res.groups
            .iter()
            .take(50)
            .map(|g| {
                let mut pairs = vec![
                    ("count", Value::from(g.count)),
                    ("pattern", Value::from(g.pattern.as_str())),
                ];
                if include_samples {
                    pairs.push(("sample", Value::from(g.sample.as_str())));
                }
                obj(pairs)
            })
            .collect(),
    );

    finish_text(
        ctx,
        args,
        &res.text,
        vec![
            ("total_lines", Value::from(res.total_lines)),
            ("unique_groups", Value::from(res.unique_groups)),
            ("raw_bytes", Value::from(raw_bytes)),
            ("emitted_bytes", Value::from(emitted_bytes)),
            ("est_tokens_saved", Value::from(est_tokens_saved)),
            ("groups", groups_val),
        ],
    )
}

fn code_outline(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let lang = args.get("lang").and_then(|v| v.as_str()).unwrap_or("auto");
    let path_hint = args
        .get("input_path")
        .and_then(|v| v.as_str())
        .or_else(|| args.get("path").and_then(|v| v.as_str()));
    let line_numbers = args.get("line_numbers").and_then(|v| v.as_bool()).unwrap_or(true);
    let include_imports = args.get("include_imports").and_then(|v| v.as_bool()).unwrap_or(true);

    let res = outline::extract_outline(&input, lang, path_hint, line_numbers, include_imports);
    finish_text(
        ctx,
        args,
        &res.text,
        vec![
            ("lang", Value::from(res.lang)),
            ("total_lines", Value::from(res.total_lines)),
            ("outline_lines", Value::from(res.outline_lines)),
            ("raw_bytes", Value::from(res.raw_bytes)),
            ("emitted_bytes", Value::from(res.emitted_bytes)),
            ("saved_pct", Value::from((res.saved_pct * 10.0).round() / 10.0)),
        ],
    )
}

fn data_to_toon(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let val = hocos_core::json::parse(&input).map_err(|e| ToolError::parse(format!("invalid JSON: {}", e)))?;
    let (out, used_toon) = toon::encode_toon_or_json(&val, force);
    let raw_bytes = input.len();
    let emitted_bytes = out.len();
    let est_tokens_saved =
        condense::estimate_tokens(&input) as i64 - condense::estimate_tokens(&out) as i64;
    let format = if used_toon { "toon" } else { "json" };

    finish_text(
        ctx,
        args,
        &out,
        vec![
            ("format", Value::from(format)),
            ("raw_bytes", Value::from(raw_bytes)),
            ("emitted_bytes", Value::from(emitted_bytes)),
            ("est_tokens_saved", Value::from(est_tokens_saved)),
        ],
    )
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("text.condense", "text", "Condense noisy CLI, web, JSON, grep, or lockfile output to save LLM tokens")
            .description("Runs safe pure-Rust condensation chains (term, json, web, matches, lockfile) or domain condensers (cargo, clippy, pytest, jest, go_test, tsc, git_status, git_diff) with auto-detection, ShortCircuit protection for structured data, and a token-growth guard.")
            .param(Param::any("input", "Inline text or JSON value to condense").optional())
            .param(Param::string("input_path", "File path to read input from").optional())
            .param(Param::string("mode", "auto|term|json|web|matches|lockfile|cargo|clippy|pytest|jest|go_test|tsc|git_status|git_diff|none").default("auto"))
            .param(Param::array("methods", "Explicit method chain (overrides mode): ansi, progress, dedup, base64-elide, grep-group, web-md, md-slim, toon, lockfile, cap").optional())
            .param(Param::integer("head", "Head lines kept by tail-biased cap (default 50)").default(50i64))
            .param(Param::integer("tail", "Tail lines kept by tail-biased cap (default 200)").default(200i64))
            .param(Param::integer("max_line_chars", "Per-line char cap (default 2000)").default(2000i64))
            .param(Param::string("output_path", "Optional path to write condensed text").optional())
            .permission(Permission::Read)
            .handler(text_condense),
        Tool::new("logs.condense", "text", "Deduplicate and group log lines with dynamic token normalization")
            .description("Replaces timestamps, UUIDs, IPs, hex values, numbers, and durations with placeholders and collapses repeated lines into [xN] groups.")
            .param(Param::string("input", "Inline log text").optional())
            .param(Param::string("input_path", "Log file path").optional())
            .param(Param::boolean("normalize", "Normalize timestamps/UUIDs/IPs/hex/numbers (default true)").default(true))
            .param(Param::string("sort", "count|order (default count)").default("count"))
            .param(Param::integer("top", "Keep only top N groups").optional())
            .param(Param::boolean("include_samples", "Include one raw sample per group (default false)").default(false))
            .param(Param::string("output_path", "Optional output file path").optional())
            .permission(Permission::Read)
            .handler(logs_condense),
        Tool::new("code.outline", "code", "Extract imports, types, and function signatures without bodies")
            .description("Lightweight code outline reader for Rust, JS/TS, Python, and Go files to map large files at low token cost.")
            .param(Param::string("input", "Inline source code").optional())
            .param(Param::string("input_path", "Source file path").optional())
            .param(Param::string("lang", "auto|rust|js|ts|python|go (default auto)").default("auto"))
            .param(Param::boolean("line_numbers", "Prefix lines with source line numbers (default true)").default(true))
            .param(Param::boolean("include_imports", "Include import/use statements (default true)").default(true))
            .param(Param::string("output_path", "Optional output file path").optional())
            .permission(Permission::Read)
            .handler(code_outline),
        Tool::new("data.to_toon", "data", "Encode uniform JSON arrays as compact TOON tabular notation")
            .description("Shape-gated TOON encoder: emits compact [N]{k1,k2}: rows when smaller than minified JSON, else falls back to minified JSON unless force=true.")
            .param(Param::any("input", "Inline JSON text, array, or object").optional())
            .param(Param::string("input_path", "JSON file path").optional())
            .param(Param::boolean("force", "Emit TOON even if not smaller than JSON (default false)").default(false))
            .param(Param::string("output_path", "Optional output file path").optional())
            .permission(Permission::Read)
            .handler(data_to_toon),
    ]
}
