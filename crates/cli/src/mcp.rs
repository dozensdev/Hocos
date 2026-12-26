//! MCP (Model Context Protocol) and generic JSON-RPC 2.0 handler over stdio and HTTP.

use hocos_core::json::{obj, Value};
use hocos_core::{CallOptions, CancelToken, Engine, BRAND, VERSION};
use std::io::{self, BufRead, Write};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Clone, Debug, Default)]
pub struct McpOpts {
    /// Expose only 7 lean meta-tools (`tool.search`, `tool.info`, `route`, `plan`, `chain`, `batch`, `call`)
    /// and strip `meta` wrappers from tool responses to minimize LLM token usage.
    pub compact: bool,
    /// If non-empty, only expose tools in these categories via `tools/list`.
    pub categories: Vec<String>,
}

fn rpc_ok(id: Value, result: Value) -> Value {
    obj(vec![
        ("jsonrpc", Value::from("2.0")),
        ("id", id),
        ("result", result),
    ])
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err = vec![
        ("code", Value::from(code)),
        ("message", Value::from(message.into())),
    ];
    if let Some(d) = data {
        err.push(("data", d));
    }
    obj(vec![
        ("jsonrpc", Value::from("2.0")),
        ("id", id),
        ("error", obj(err)),
    ])
}

fn compact_meta_tools() -> Vec<Value> {
    let schema = |props: Vec<(&str, &str, &str)>, req: &[&str]| -> Value {
        let mut p = Vec::with_capacity(props.len());
        for (name, ty, desc) in props {
            p.push((name, obj(vec![("type", Value::from(ty)), ("description", Value::from(desc))])));
        }
        let mut out = vec![("type", Value::from("object")), ("properties", obj(p))];
        if !req.is_empty() {
            out.push(("required", Value::Arr(req.iter().map(|s| Value::from(*s)).collect())));
        }
        obj(out)
    };
    vec![
        obj(vec![
            ("name", Value::from("tool.search")),
            ("description", Value::from("Find tools matching a task description.")),
            ("inputSchema", schema(vec![("query", "string", "task"), ("limit", "integer", "max")], &["query"])),
        ]),
        obj(vec![
            ("name", Value::from("tool.info")),
            ("description", Value::from("Get schema and params for one tool.")),
            ("inputSchema", schema(vec![("tool", "string", "tool name")], &["tool"])),
        ]),
        obj(vec![
            ("name", Value::from("route")),
            ("description", Value::from("Pick best tool and suggested args for a task.")),
            ("inputSchema", schema(vec![("task", "string", "task")], &["task"])),
        ]),
        obj(vec![
            ("name", Value::from("call")),
            ("description", Value::from("Execute any tool by name with JSON args and optional pick projection.")),
            ("inputSchema", schema(vec![
                ("tool", "string", "tool name"),
                ("args", "object", "tool arguments"),
                ("pick", "string", "optional dotted field projection"),
            ], &["tool"])),
        ]),
        obj(vec![
            ("name", Value::from("plan")),
            ("description", Value::from("Validate and preview a multi-step workflow.")),
            ("inputSchema", schema(vec![("steps", "array", "[{tool,args}]")], &["steps"])),
        ]),
        obj(vec![
            ("name", Value::from("chain")),
            ("description", Value::from("Run tools sequentially using $prev refs.")),
            ("inputSchema", schema(vec![("steps", "array", "[{tool,args}]"), ("stop_on_error", "boolean", "stop on fail")], &["steps"])),
        ]),
        obj(vec![
            ("name", Value::from("batch")),
            ("description", Value::from("Run independent tool calls together.")),
            ("inputSchema", schema(vec![("operations", "array", "[{tool,args}]"), ("parallel", "boolean", "run concurrent")], &["operations"])),
        ]),
    ]
}

fn mcp_tool_descriptor(tool: &hocos_core::Tool, compact: bool) -> Value {
    let info = tool.info_value();
    let input_schema = info.get("input_schema").cloned().unwrap_or_else(|| {
        obj(vec![("type", Value::from("object")), ("properties", obj(vec![]))])
    });
    let desc = if compact || tool.description.is_empty() {
        tool.summary.to_string()
    } else {
        format!("{} — {}", tool.summary, tool.description)
    };
    obj(vec![
        ("name", Value::from(tool.name)),
        ("description", Value::from(desc)),
        ("inputSchema", input_schema),
    ])
}

/// Strip envelope `meta` when `compact` is enabled so LLMs only read payload or error.
pub fn compact_envelope(envelope: &Value) -> Value {
    let ok = envelope.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if ok {
        envelope.get("result").cloned().unwrap_or(Value::Null)
    } else {
        obj(vec![("error", envelope.get("error").cloned().unwrap_or(Value::Null))])
    }
}

fn mcp_call_result(envelope: &Value, compact: bool) -> Value {
    let ok = envelope.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let text = if compact {
        compact_envelope(envelope).to_json()
    } else {
        envelope.to_json()
    };
    obj(vec![
        (
            "content",
            Value::Arr(vec![obj(vec![
                ("type", Value::from("text")),
                ("text", Value::from(text)),
            ])]),
        ),
        ("isError", Value::Bool(!ok)),
    ])
}

/// Handle a single JSON-RPC 2.0 request. Returns `None` for notifications.
pub fn handle_rpc_opts(
    engine: &Engine,
    req: &Value,
    mcp_mode: bool,
    client: &'static str,
    mcp_opts: &McpOpts,
) -> Option<Value> {
    if req.as_obj().is_none() {
        return Some(rpc_err(Value::Null, -32600, "invalid request: expected JSON object", None));
    }
    let has_id = req.get("id").is_some();
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = match req.get("method").and_then(|v| v.as_str()) {
        Some(m) => m,
        None => {
            return if has_id {
                Some(rpc_err(id, -32600, "invalid request: missing string 'method'", None))
            } else {
                None
            };
        }
    };
    if !has_id || method.starts_with("notifications/") {
        return None;
    }
    let params = req.get("params").cloned().unwrap_or_else(|| obj(vec![]));
    let cancel = CancelToken::new();

    match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let version = if matches!(client_ver, "2024-11-05" | "2025-03-26" | "2025-06-18") {
                client_ver
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            Some(rpc_ok(
                id,
                obj(vec![
                    ("protocolVersion", Value::from(version)),
                    (
                        "capabilities",
                        obj(vec![("tools", obj(vec![("listChanged", Value::Bool(false))]))]),
                    ),
                    (
                        "serverInfo",
                        obj(vec![
                            ("name", Value::from(BRAND)),
                            ("version", Value::from(VERSION)),
                        ]),
                    ),
                ]),
            ))
        }
        "ping" => Some(rpc_ok(id, obj(vec![]))),
        "resources/list" => Some(rpc_ok(id, obj(vec![("resources", Value::Arr(Vec::new()))]))),
        "prompts/list" => Some(rpc_ok(id, obj(vec![("prompts", Value::Arr(Vec::new()))]))),
        "tools/list" => {
            if mcp_opts.compact && mcp_opts.categories.is_empty() {
                return Some(rpc_ok(id, obj(vec![("tools", Value::Arr(compact_meta_tools()))])));
            }
            let cat = params.get("category").and_then(|v| v.as_str());
            let tools: Vec<Value> = engine
                .registry()
                .tools()
                .iter()
                .filter(|t| cat.map(|c| t.category == c).unwrap_or(true))
                .filter(|t| {
                    mcp_opts.categories.is_empty()
                        || mcp_opts.categories.iter().any(|c| c == t.category)
                })
                .map(|t| mcp_tool_descriptor(t, mcp_opts.compact))
                .collect();
            Some(rpc_ok(id, obj(vec![("tools", Value::Arr(tools))])))
        }
        "tools/call" => {
            let raw_name = match params.get("name").and_then(|v| v.as_str()) {
                Some(n) => n,
                None => return Some(rpc_err(id, -32602, "missing params.name", None)),
            };
            let raw_args = params
                .get("arguments")
                .or_else(|| params.get("args"))
                .cloned()
                .unwrap_or_else(|| obj(vec![]));
            // Unwrap meta-tool `call` -> real tool execution.
            let (name, args, pick) = if raw_name == "call" {
                let target = match raw_args.get("tool").or_else(|| raw_args.get("name")).and_then(|v| v.as_str()) {
                    Some(t) => t.to_string(),
                    None => return Some(rpc_err(id, -32602, "call requires arguments.tool", None)),
                };
                let inner = raw_args
                    .get("args")
                    .or_else(|| raw_args.get("arguments"))
                    .cloned()
                    .unwrap_or_else(|| obj(vec![]));
                let p = raw_args.get("pick").and_then(|v| v.as_str()).map(|s| s.to_string());
                (target, inner, p)
            } else {
                let p = params.get("pick").and_then(|v| v.as_str()).map(|s| s.to_string());
                (raw_name.to_string(), raw_args, p)
            };
            let opts = CallOptions { client, pick, max_output_bytes: None };
            let env = engine.execute(&name, &args, &cancel, &opts);
            if mcp_mode {
                Some(rpc_ok(id, mcp_call_result(&env, mcp_opts.compact)))
            } else {
                Some(rpc_ok(id, if mcp_opts.compact { compact_envelope(&env) } else { env }))
            }
        }
        "call" | "tool.call" => {
            let name = match params.get("tool").or_else(|| params.get("name")).and_then(|v| v.as_str()) {
                Some(n) => n,
                None => return Some(rpc_err(id, -32602, "missing params.tool", None)),
            };
            let args = params
                .get("args")
                .or_else(|| params.get("arguments"))
                .cloned()
                .unwrap_or_else(|| obj(vec![]));
            let opts = CallOptions {
                client,
                pick: params.get("pick").and_then(|v| v.as_str()).map(|s| s.to_string()),
                max_output_bytes: None,
            };
            let env = engine.execute(name, &args, &cancel, &opts);
            Some(rpc_ok(id, if mcp_opts.compact { compact_envelope(&env) } else { env }))
        }
        "metrics" => Some(rpc_ok(id, engine.metrics_snapshot())),
        other if engine.registry().contains(other) => {
            let opts = CallOptions::client(client);
            let env = engine.execute(other, &params, &cancel, &opts);
            Some(rpc_ok(id, if mcp_opts.compact { compact_envelope(&env) } else { env }))
        }
        other => Some(rpc_err(id, -32601, format!("method not found: {}", other), None)),
    }
}

/// Read one newline-terminated line up to `max_bytes`.
/// Returns `Ok(None)` on EOF, `Ok(Some(line))` on normal line, or
/// `Err(true)` if the line exceeded `max_bytes` (draining through '\n').
fn read_line_limited<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<Option<Result<String, ()>>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut exceeded = false;
    loop {
        let avail = reader.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() && !exceeded {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let chunk = &avail[..=pos];
            if !exceeded {
                if buf.len() + chunk.len() > max_bytes {
                    exceeded = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(chunk);
                }
            }
            let consume = chunk.len();
            reader.consume(consume);
            break;
        } else {
            let consume = avail.len();
            if !exceeded {
                if buf.len() + consume > max_bytes {
                    exceeded = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(avail);
                }
            }
            reader.consume(consume);
        }
    }
    if exceeded {
        return Ok(Some(Err(())));
    }
    let s = String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(Ok(s)))
}

/// Run newline-delimited JSON-RPC 2.0 loop over stdin/stdout.
pub fn run_stdio(engine: &Engine, mcp_mode: bool, mcp_opts: &McpOpts) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let client = if mcp_mode { "mcp" } else { "rpc" };
    let mut reader = stdin.lock();
    let max_line = (engine.policy().max_input_bytes as usize).max(16 * 1024 * 1024);

    loop {
        let line = match read_line_limited(&mut reader, max_line)? {
            None => break,
            Some(Err(())) => {
                let resp = rpc_err(Value::Null, -32600, "request exceeds max_input_bytes", None);
                writeln!(out, "{}", resp.to_json())?;
                out.flush()?;
                continue;
            }
            Some(Ok(s)) => s,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match hocos_core::json::parse(trimmed) {
            Ok(Value::Arr(items)) => {
                let mut responses = Vec::new();
                for item in &items {
                    if let Some(r) = handle_rpc_opts(engine, item, mcp_mode, client, mcp_opts) {
                        responses.push(r);
                    }
                }
                if responses.is_empty() {
                    continue;
                }
                Value::Arr(responses)
            }
            Ok(val) => match handle_rpc_opts(engine, &val, mcp_mode, client, mcp_opts) {
                Some(r) => r,
                None => continue,
            },
            Err(e) => rpc_err(Value::Null, -32700, format!("parse error: {}", e), None),
        };
        writeln!(out, "{}", resp.to_json())?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn read_line_limited_rejects_oversized_and_drains() {
        let data = b"1234567890abcdef\nok\n";
        let mut reader = io::BufReader::new(Cursor::new(&data[..]));
        let first = read_line_limited(&mut reader, 8).unwrap();
        assert!(matches!(first, Some(Err(()))));
        let second = read_line_limited(&mut reader, 8).unwrap();
        assert_eq!(second.unwrap().unwrap(), "ok\n");
        let eof = read_line_limited(&mut reader, 8).unwrap();
        assert!(eof.is_none());
    }

    #[test]
    fn compact_with_categories_uses_short_descriptions() {
        let engine = Engine::new(hocos_tools::registry(), hocos_core::Policy::default()).unwrap();
        let req = obj(vec![
            ("jsonrpc", Value::from("2.0")),
            ("id", Value::from(1)),
            ("method", Value::from("tools/list")),
        ]);
        let opts = McpOpts { compact: true, categories: vec!["hash".to_string()] };
        let resp = handle_rpc_opts(&engine, &req, true, "test", &opts).unwrap();
        let tools = resp.get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_arr()).unwrap();
        assert!(!tools.is_empty());
        for t in tools {
            let desc = t.get_str("description").unwrap_or("");
            assert!(!desc.contains(" — "), "compact category descriptor should use summary only: {}", desc);
        }
    }
}
