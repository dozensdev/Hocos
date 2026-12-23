//! End-to-end tests driving the compiled `cli` binary.

use hocos_core::json::{self, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_hocos")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("cli-e2e-{}-{}-{}", tag, std::process::id(), nanos));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(bin()).args(args).output().expect("spawn cli");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (code, stdout, stderr)
}

fn parse_env(stdout: &str) -> Value {
    json::parse(stdout.trim()).unwrap_or_else(|e| panic!("invalid JSON stdout ({}): {}", e, stdout))
}

#[test]
fn cli_discovery_and_routing() {
    let (code, out, _) = run_cli(&["version"]);
    assert_eq!(code, 0);
    assert!(out.contains("hocos "));

    let (code, out, _) = run_cli(&["list", "--json"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true));
    let count = v.get("result").and_then(|r| r.get("count")).and_then(|c| c.as_u64()).unwrap();
    assert!(count >= 200, "expected >= 200 tools, got {}", count);

    let (code, out, _) = run_cli(&["search", "convert json to yaml", "--json"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true));

    let (code, out, _) = run_cli(&["route", "convert json to yaml"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(
        v.get("result").and_then(|r| r.get("tool")).and_then(|t| t.as_str()),
        Some("formats.convert")
    );

    let (code, out, _) = run_cli(&["info", "formats.convert"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true));
}

#[test]
fn cli_formats_data_text_crypto() {
    let (code, out, err) = run_cli(&[
        "call", "formats.convert",
        "--arg", r#"input={"name":"ada","score":42}"#,
        "--arg", "from=json",
        "--arg", "to=yaml",
    ]);
    assert_eq!(code, 0, "stderr: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true));
    let txt = v.get("result").and_then(|r| r.get("text").or_else(|| r.get("output"))).and_then(|s| s.as_str()).unwrap();
    assert!(txt.contains("name: ada"), "yaml output: {}", txt);

    let (code, out, err) = run_cli(&[
        "call", "formats.convert",
        "--arg", "input=# Hello\n\nWorld",
        "--arg", "from=markdown",
        "--arg", "to=html",
    ]);
    assert_eq!(code, 0, "stderr: {}", err);
    let v = parse_env(&out);
    let txt = v.get("result").and_then(|r| r.get("text").or_else(|| r.get("output"))).and_then(|s| s.as_str()).unwrap();
    assert!(txt.contains("Hello"), "html output: {}", txt);

    let (code, out, err) = run_cli(&[
        "call", "data.query",
        "--json", r#"{"input":[{"name":"a","n":10},{"name":"b","n":30}],"query":"SELECT name, n FROM data WHERE n > 15"}"#,
    ]);
    assert_eq!(code, 0, "stderr: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("result").and_then(|r| r.get("row_count")).and_then(|n| n.as_u64()), Some(1));

    let (code, out, _) = run_cli(&["call", "text.slug", "--arg", "input=Hello, World! 2026"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(v.get("result").and_then(|r| r.get("slug").or_else(|| r.get("text"))).and_then(|s| s.as_str()), Some("hello-world-2026"));

    let (code, out, _) = run_cli(&["call", "hash.text", "--arg", "input=abc", "--arg", "algorithm=sha256"]);
    assert_eq!(code, 0);
    let v = parse_env(&out);
    assert_eq!(
        v.get("result").and_then(|r| r.get("hex").or_else(|| r.get("hash"))).and_then(|s| s.as_str()),
        Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
}

#[test]
fn cli_docs_pdf_docx_xlsx_roundtrip() {
    let dir = tmp_dir("docs");
    let root = dir.to_str().unwrap();

    // PDF create -> extract -> search
    let (code, _, err) = run_cli(&[
        "--root", root, "call", "pdf.create",
        "--arg", "input=Hello PDF world from Rust",
        "--arg", "title=Demo",
        "--arg", "output_path=sample.pdf",
    ]);
    assert_eq!(code, 0, "pdf.create failed: {}", err);
    let (code, out, err) = run_cli(&["--root", root, "call", "pdf.extract_text", "--arg", "input_path=sample.pdf"]);
    assert_eq!(code, 0, "pdf.extract_text failed: {}", err);
    let v = parse_env(&out);
    assert!(v.get("result").and_then(|r| r.get("text")).and_then(|s| s.as_str()).unwrap().contains("Hello PDF"));
    let (code, out, _) = run_cli(&["--root", root, "call", "pdf.search", "--arg", "input_path=sample.pdf", "--arg", "query=rust"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("result").and_then(|r| r.get("match_count")).and_then(|n| n.as_u64()), Some(1));

    // DOCX create -> read -> to_html
    let (code, _, err) = run_cli(&[
        "--root", root, "call", "docx.create",
        "--arg", "input=# Title\n\nParagraph text",
        "--arg", "output_path=sample.docx",
    ]);
    assert_eq!(code, 0, "docx.create failed: {}", err);
    let (code, out, err) = run_cli(&["--root", root, "call", "docx.to_html", "--arg", "input_path=sample.docx"]);
    assert_eq!(code, 0, "docx.to_html failed: {}", err);
    let html = parse_env(&out).get("result").and_then(|r| r.get("text")).and_then(|s| s.as_str()).unwrap().to_string();
    assert!(html.contains("<h1>Title</h1>") && html.contains("<p>Paragraph text</p>"), "html: {}", html);

    // XLSX create -> export_csv -> stats
    let (code, _, err) = run_cli(&[
        "--root", root, "call", "xlsx.create",
        "--json", r#"{"rows":[["item","price"],["apple",2],["banana",4]],"output_path":"sample.xlsx"}"#,
    ]);
    assert_eq!(code, 0, "xlsx.create failed: {}", err);
    let (code, out, err) = run_cli(&["--root", root, "call", "xlsx.export_csv", "--arg", "input_path=sample.xlsx"]);
    assert_eq!(code, 0, "xlsx.export_csv failed: {}", err);
    let csv = parse_env(&out).get("result").and_then(|r| r.get("text")).and_then(|s| s.as_str()).unwrap().to_string();
    assert!(csv.contains("apple,2"), "csv: {}", csv);
    let (code, out, _) = run_cli(&["--root", root, "call", "xlsx.stats", "--arg", "input_path=sample.xlsx"]);
    assert_eq!(code, 0);
    let sum = parse_env(&out)
        .get("result")
        .and_then(|r| r.get("columns"))
        .and_then(|c| c.get("price"))
        .and_then(|p| p.get("sum"))
        .and_then(|n| n.as_f64());
    assert_eq!(sum, Some(6.0));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_chain_batch_plan_and_security() {
    let dir = tmp_dir("sec");
    let root = dir.to_str().unwrap();

    // Chain
    let steps = r#"[{"tool":"text.case","args":{"input":"hello world","mode":"upper"}},{"tool":"encode.base64","args":{"input":"$prev.output","action":"encode"}}]"#;
    let (code, out, err) = run_cli(&["chain", steps]);
    assert_eq!(code, 0, "chain failed: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("ok").and_then(|x| x.as_bool()), Some(true));
    assert_eq!(v.get("result").and_then(|r| r.get("ok")).and_then(|x| x.as_bool()), Some(true));
    assert_eq!(v.get("result").and_then(|r| r.get("completed")).and_then(|n| n.as_u64()), Some(2));

    // Batch parallel
    let ops = r#"[{"tool":"hash.text","args":{"input":"a","algorithm":"sha256"}},{"tool":"hash.text","args":{"input":"b","algorithm":"sha256"}}]"#;
    let (code, out, err) = run_cli(&["batch", ops, "--parallel"]);
    assert_eq!(code, 0, "batch failed: {}", err);
    assert_eq!(parse_env(&out).get("result").and_then(|r| r.get("succeeded")).and_then(|n| n.as_u64()), Some(2));

    // Plan
    let (code, out, _) = run_cli(&["plan", steps]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("result").and_then(|r| r.get("valid")).and_then(|b| b.as_bool()), Some(true));

    // Security: path traversal blocked
    let (code, out, _) = run_cli(&["--root", root, "call", "files.read", "--arg", "path=../../etc/passwd"]);
    assert_ne!(code, 0);
    assert_eq!(parse_env(&out).get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()), Some("permission_denied"));

    // Security: read-only blocks writes
    let (code, out, _) = run_cli(&["--root", root, "--read-only", "call", "files.write", "--arg", "path=a.txt", "--arg", "content=hi"]);
    assert_ne!(code, 0);
    assert_eq!(parse_env(&out).get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()), Some("permission_denied"));

    // Security: network disabled by default
    let (code, out, _) = run_cli(&["call", "net.http", "--arg", "url=https://example.com"]);
    assert_ne!(code, 0);
    assert_eq!(parse_env(&out).get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()), Some("permission_denied"));

    // Audio WAV native roundtrip
    let wav = hocos_codecs::wav::Wav {
        sample_rate: 8000,
        channels: 1,
        bits: 16,
        is_float: false,
        samples: (0..800).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect(),
    };
    let wav_bytes = hocos_codecs::wav::encode_wav(&wav, Some(16)).unwrap();
    std::fs::write(dir.join("tone.wav"), &wav_bytes).unwrap();
    let (code, out, err) = run_cli(&["--root", root, "call", "audio.info", "--arg", "input_path=tone.wav"]);
    assert_eq!(code, 0, "audio.info failed: {}", err);
    assert_eq!(parse_env(&out).get("result").and_then(|r| r.get("sample_rate")).and_then(|n| n.as_u64()), Some(8000));
    let (code, out, err) = run_cli(&["--root", root, "call", "audio.normalize", "--arg", "input_path=tone.wav", "--arg", "output_path=norm.wav"]);
    assert_eq!(code, 0, "audio.normalize failed: {}", err);
    assert!(dir.join("norm.wav").is_file(), "norm.wav missing: {}", out);
    let (code, out, _) = run_cli(&["--root", root, "call", "audio.waveform", "--arg", "input_path=tone.wav", "--arg", "points=16"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("result").and_then(|r| r.get("points")).and_then(|n| n.as_u64()), Some(16));

    // Security: exec disabled by default for db.query (mutating/SQL engine)
    let (code, out, _) = run_cli(&["--root", root, "call", "db.query", "--arg", "path=test.db", "--arg", "query=SELECT 1"]);
    assert_ne!(code, 0);
    assert_eq!(parse_env(&out).get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()), Some("permission_denied"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_mcp_stdio_handshake_and_call() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp");

    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05"}}}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"text.slug","arguments":{{"input":"MCP Works"}}}}}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":4,"method":"no_such_method"}}"#).unwrap();
    }

    let stdout = child.stdout.take().unwrap();
    let lines: Vec<String> = BufReader::new(stdout).lines().map(|l| l.unwrap()).collect();
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(lines.len(), 4, "notification must not emit a response: {:?}", lines);

    let r1 = json::parse(&lines[0]).unwrap();
    assert_eq!(r1.get("result").and_then(|r| r.get("serverInfo")).and_then(|s| s.get("name")).and_then(|n| n.as_str()), Some("hocos"));

    let r2 = json::parse(&lines[1]).unwrap();
    let tools = r2.get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_arr()).unwrap();
    assert!(tools.len() >= 200);

    let r3 = json::parse(&lines[2]).unwrap();
    assert_eq!(r3.get("result").and_then(|r| r.get("isError")).and_then(|b| b.as_bool()), Some(false));
    let txt = r3.get("result").and_then(|r| r.get("content")).and_then(|c| c.as_arr()).and_then(|a| a.first()).and_then(|x| x.get("text")).and_then(|s| s.as_str()).unwrap();
    assert!(txt.contains("mcp-works"), "tool output: {}", txt);

    let r4 = json::parse(&lines[3]).unwrap();
    assert_eq!(r4.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_i64()), Some(-32601));
}

fn http_req(addr: &str, req: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap_or((&resp, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

#[test]
fn cli_http_server_and_auth() {
    let addr = "127.0.0.1:18789";
    let mut child = Command::new(bin())
        .args(["serve", "--addr", addr, "--token", "secret-tok"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve");

    // Wait briefly for server bind
    let mut ready = false;
    for _ in 0..40 {
        if TcpStream::connect(addr).is_ok() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(ready, "HTTP server failed to listen on {}", addr);

    let (code, _) = http_req(addr, "GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n");
    assert_eq!(code, 401);

    let (code, body) = http_req(
        addr,
        "GET /health HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret-tok\r\n\r\n",
    );
    assert_eq!(code, 200);
    assert_eq!(json::parse(&body).unwrap().get("ok").and_then(|b| b.as_bool()), Some(true));

    let payload = r#"{"tool":"text.slug","args":{"input":"HTTP API OK"}}"#;
    let req = format!(
        "POST /call HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret-tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    );
    let (code, body) = http_req(addr, &req);
    assert_eq!(code, 200, "body: {}", body);
    assert!(body.contains("http-api-ok"), "body: {}", body);

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn cli_compact_llm_modes_and_new_tools() {
    let dir = tmp_dir("newtools");
    let root = dir.to_str().unwrap();

    // --compact strips meta envelope
    let (code, out, err) = run_cli(&["--compact", "call", "hash.text", "--arg", "input=abc", "--arg", "algorithm=sha256"]);
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(!out.contains("\"meta\""), "compact should omit meta: {}", out);
    assert_eq!(parse_env(&out).get("bytes").and_then(|n| n.as_u64()), Some(3));

    // --max-chars caps printed output
    let (code, out, _) = run_cli(&["--compact", "--max-chars", "25", "call", "hash.text", "--arg", "input=abc"]);
    assert_eq!(code, 0);
    assert!(out.contains("truncated to 25 chars"), "out: {}", out);

    // list --categories / --names / --brief
    let (code, cats, _) = run_cli(&["list", "--categories"]);
    assert_eq!(code, 0);
    assert!(cats.contains("math (4)") && cats.contains("docs (25)"), "cats: {}", cats);
    let (code, brief, _) = run_cli(&["list", "--brief", "--category", "math"]);
    assert_eq!(code, 0);
    assert!(brief.contains("math.eval:") && brief.contains("math.matrix:"), "brief: {}", brief);

    // mcp --compact exposes 7 meta-tools and unwraps `call`
    let mut child = Command::new(bin())
        .args(["mcp", "--compact"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn mcp --compact");
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"call","arguments":{{"tool":"math.eval","args":{{"expression":"sqrt(a^2+b^2)","vars":{{"a":3,"b":4}}}}}}}}}}"#).unwrap();
    }
    let lines: Vec<String> = BufReader::new(child.stdout.take().unwrap()).lines().map(|l| l.unwrap()).collect();
    assert!(child.wait().unwrap().success());
    let l1 = json::parse(&lines[0]).unwrap();
    let tools = l1.get("result").and_then(|r| r.get("tools")).and_then(|t| t.as_arr()).unwrap();
    assert_eq!(tools.len(), 7);
    assert!(lines[0].len() < 2500, "compact MCP tools/list too large: {} bytes", lines[0].len());
    let l2 = json::parse(&lines[1]).unwrap();
    let txt = l2.get("result").and_then(|r| r.get("content")).and_then(|c| c.as_arr()).and_then(|a| a.first()).and_then(|x| x.get("text")).and_then(|s| s.as_str()).unwrap();
    assert_eq!(json::parse(txt).unwrap().get("value").and_then(|n| n.as_f64()), Some(5.0));

    // math.stats & math.matrix
    let (code, out, _) = run_cli(&["--compact", "call", "math.stats", "--json", r#"{"values":[10,20,30,40]}"#]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("median").and_then(|n| n.as_f64()), Some(25.0));
    let (code, out, _) = run_cli(&["--compact", "call", "math.matrix", "--json", r#"{"op":"det","a":[[1,2],[3,4]]}"#]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("value").and_then(|n| n.as_f64()), Some(-2.0));

    // pdf merge / rotate / watermark / page_numbers / split
    run_cli(&["--root", root, "call", "pdf.create", "--arg", "input=Alpha", "--arg", "output_path=p1.pdf"]);
    run_cli(&["--root", root, "call", "pdf.create", "--arg", "input=Beta", "--arg", "output_path=p2.pdf"]);
    let (code, _, err) = run_cli(&["--root", root, "call", "pdf.merge", "--json", r#"{"paths":["p1.pdf","p2.pdf"],"output_path":"merged.pdf","page_numbers":true}"#]);
    assert_eq!(code, 0, "pdf.merge failed: {}", err);
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "pdf.extract_text", "--arg", "input_path=merged.pdf"]);
    assert_eq!(code, 0);
    let mtxt = parse_env(&out).get("text").and_then(|s| s.as_str()).unwrap().to_string();
    assert!(mtxt.contains("Alpha") && mtxt.contains("Beta"), "merged text: {}", mtxt);
    let (code, _, _) = run_cli(&["--root", root, "call", "pdf.rotate", "--arg", "input_path=p1.pdf", "--arg", "angle=90", "--arg", "output_path=rot.pdf"]);
    assert_eq!(code, 0);
    assert!(String::from_utf8_lossy(&std::fs::read(dir.join("rot.pdf")).unwrap()).contains("/Rotate 90"));
    let (code, _, _) = run_cli(&["--root", root, "call", "pdf.watermark", "--arg", "input_path=p1.pdf", "--arg", "text=DRAFT", "--arg", "output_path=wm.pdf"]);
    assert_eq!(code, 0);
    assert!(String::from_utf8_lossy(&std::fs::read(dir.join("wm.pdf")).unwrap()).contains("DRAFT"));
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "pdf.split", "--arg", "input_path=merged.pdf", "--arg", "output_dir=split"]);
    assert_eq!(code, 0);
    assert!(parse_env(&out).get("page_count").and_then(|n| n.as_u64()).unwrap() >= 1);

    // xlsx.filter / xlsx.sort
    run_cli(&["--root", root, "call", "xlsx.create", "--json", r#"{"rows":[["name","score"],["b",10],["a",30],["c",20]],"output_path":"t.xlsx"}"#]);
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "xlsx.filter", "--json", r#"{"input_path":"t.xlsx","column":"score","op":"gte","value":"20"}"#]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("row_count").and_then(|n| n.as_u64()), Some(2));
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "xlsx.sort", "--json", r#"{"input_path":"t.xlsx","column":"score","desc":true}"#]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("row_count").and_then(|n| n.as_u64()), Some(3));

    // pptx.create -> pptx.read
    let (code, _, err) = run_cli(&["--root", root, "call", "pptx.create", "--json", r#"{"slides":[{"title":"Intro","body":"Hello deck"}],"output_path":"s.pptx"}"#]);
    assert_eq!(code, 0, "pptx.create failed: {}", err);
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "pptx.read", "--arg", "input_path=s.pptx"]);
    assert_eq!(code, 0, "pptx.read failed: {}", err);
    assert_eq!(parse_env(&out).get("slide_count").and_then(|n| n.as_u64()), Some(1));

    // parse.hcl / parse.bash / parse.robots / git.log / data.diff
    let (code, out, _) = run_cli(&["--compact", "call", "parse.hcl", "--arg", "input=resource \"aws_s3_bucket\" \"b\" {\n  bucket = \"demo\"\n}"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("block_count").and_then(|n| n.as_u64()), Some(1));
    let (code, out, _) = run_cli(&["--compact", "call", "parse.bash", "--arg", "input=FOO=1 echo hi | grep hi > out.txt"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("command_count").and_then(|n| n.as_u64()), Some(2));
    let (code, out, _) = run_cli(&["--compact", "call", "parse.robots", "--arg", "input=User-agent: *\nDisallow: /tmp\nSitemap: https://example.com/s.xml"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("group_count").and_then(|n| n.as_u64()), Some(1));
    let (code, out, _) = run_cli(&["--compact", "call", "git.log", "--arg", "input=commit abc123\nAuthor: Ada <a@b>\nDate: Mon\n\n    init"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("count").and_then(|n| n.as_u64()), Some(1));
    let (code, out, _) = run_cli(&["--compact", "call", "data.diff", "--json", r#"{"left":[{"id":1,"v":"a"},{"id":2,"v":"b"}],"right":[{"id":2,"v":"B"},{"id":3,"v":"c"}],"key":"id"}"#]);
    assert_eq!(code, 0);
    let dv = parse_env(&out);
    assert_eq!(dv.get("added_count").and_then(|n| n.as_u64()), Some(1));
    assert_eq!(dv.get("removed_count").and_then(|n| n.as_u64()), Some(1));
    assert_eq!(dv.get("changed_count").and_then(|n| n.as_u64()), Some(1));

    // archive.split -> archive.merge with SHA-256 verification
    let payload: Vec<u8> = (0u8..250).cycle().take(1024).collect();
    std::fs::write(dir.join("blob.bin"), &payload).unwrap();
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "archive.split", "--json", r#"{"path":"blob.bin","output_dir":"parts","chunk_bytes":300}"#]);
    assert_eq!(code, 0, "archive.split failed: {}", err);
    assert_eq!(parse_env(&out).get("part_count").and_then(|n| n.as_u64()), Some(4));
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "archive.merge", "--json", r#"{"manifest_path":"parts/blob.bin.manifest.json","output_path":"restored.bin"}"#]);
    assert_eq!(code, 0, "archive.merge failed: {}", err);
    assert_eq!(parse_env(&out).get("verified").and_then(|b| b.as_bool()), Some(true));
    assert_eq!(std::fs::read(dir.join("restored.bin")).unwrap(), payload);

    // compress.lz4 roundtrip
    let lz4_in = "rust-lz4-test-".repeat(20);
    let (code, out, err) = run_cli(&["--compact", "call", "compress.lz4", "--arg", "action=compress", "--arg", &format!("input={}", lz4_in)]);
    assert_eq!(code, 0, "lz4 compress failed: {}", err);
    let b64 = parse_env(&out).get("base64").and_then(|s| s.as_str()).unwrap().to_string();
    let (code, out, err) = run_cli(&["--compact", "call", "compress.lz4", "--arg", "action=decompress", "--arg", &format!("input_base64={}", b64)]);
    assert_eq!(code, 0, "lz4 decompress failed: {}", err);
    let db64 = parse_env(&out).get("base64").and_then(|s| s.as_str()).unwrap().to_string();
    let decoded = hocos_codecs::encode::base64_decode(&db64).unwrap();
    assert_eq!(String::from_utf8(decoded).unwrap(), lz4_in);

    // docx.replace lossless preserves all ZIP entries
    run_cli(&["--root", root, "call", "docx.create", "--arg", "input=# Hello World\n\nFoo bar", "--arg", "output_path=orig.docx"]);
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "docx.replace", "--json", r#"{"input_path":"orig.docx","find":"Foo","replace":"Baz","output_path":"patched.docx"}"#]);
    assert_eq!(code, 0, "docx.replace failed: {}", err);
    let rv = parse_env(&out);
    assert_eq!(rv.get("replacements").and_then(|n| n.as_u64()), Some(1));
    assert_eq!(rv.get("lossless").and_then(|b| b.as_bool()), Some(true));
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "docx.to_text", "--arg", "input_path=patched.docx"]);
    assert_eq!(code, 0);
    assert!(parse_env(&out).get("text").and_then(|s| s.as_str()).unwrap().contains("Baz bar"));

    // image.strip_metadata (synthetic JPEG with APP1 + COM + SOS)
    let mut fake_jpg = vec![0xFF, 0xD8];
    fake_jpg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x08, b'E', b'x', b'i', b'f', 0x00, 0x00]); // APP1 (removed)
    fake_jpg.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x06, b'n', b'o', b't', b'e']);             // COM (removed)
    fake_jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x11, 0x22, 0xFF, 0xD9]);             // SOS + EOI (kept)
    std::fs::write(dir.join("meta.jpg"), &fake_jpg).unwrap();
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "image.strip_metadata", "--arg", "path=meta.jpg", "--arg", "output_path=clean.jpg"]);
    assert_eq!(code, 0, "strip_metadata failed: {}", err);
    assert_eq!(parse_env(&out).get("chunks_removed").and_then(|n| n.as_u64()), Some(2));
    assert_eq!(std::fs::read(dir.join("clean.jpg")).unwrap(), vec![0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x04, 0x11, 0x22, 0xFF, 0xD9]);

    // image.qr (PNG + SVG + ASCII)
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "image.qr", "--arg", "input=https://example.com", "--arg", "format=png", "--arg", "output_path=qr.png"]);
    assert_eq!(code, 0, "image.qr png failed: {}", err);
    assert!(dir.join("qr.png").is_file() && parse_env(&out).get("version").and_then(|n| n.as_u64()) == Some(2));
    let (code, out, _) = run_cli(&["--compact", "call", "image.qr", "--arg", "input=hello", "--arg", "format=svg"]);
    assert_eq!(code, 0);
    assert!(parse_env(&out).get("text").and_then(|s| s.as_str()).unwrap().contains("<svg"));

    // image.svg_to_png (pure-Rust SVG subset rasterizer)
    let (code, out, err) = run_cli(&[
        "--root", root, "--compact", "call", "image.svg_to_png",
        "--arg", r##"input=<svg width="16" height="16"><rect width="16" height="16" fill="#00ff00"/><circle cx="8" cy="8" r="4" fill="#ff0000"/></svg>"##,
        "--arg", "output_path=svg.png",
    ]);
    assert_eq!(code, 0, "svg_to_png failed: {}", err);
    assert!(dir.join("svg.png").is_file() && parse_env(&out).get("width").and_then(|n| n.as_u64()) == Some(16));

    // pdf.rotate is lossless incremental update
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "pdf.rotate", "--arg", "input_path=p1.pdf", "--arg", "angle=180", "--arg", "output_path=rot_lossless.pdf"]);
    assert_eq!(code, 0, "pdf.rotate lossless failed: {}", err);
    assert_eq!(parse_env(&out).get("lossless").and_then(|b| b.as_bool()), Some(true));

    // media.backends & native WAV -> FLAC -> WAV roundtrip
    let (code, out, err) = run_cli(&["--compact", "call", "media.backends"]);
    assert_eq!(code, 0, "media.backends failed: {}", err);
    assert!(parse_env(&out).get("external").and_then(|e| e.get("ffmpeg")).is_some());
    let wav = hocos_codecs::wav::Wav {
        sample_rate: 8000,
        channels: 1,
        bits: 16,
        is_float: false,
        samples: (0..400).map(|i| (i as f32 * 0.05).sin() * 0.4).collect(),
    };
    std::fs::write(dir.join("in.wav"), hocos_codecs::wav::encode_wav(&wav, Some(16)).unwrap()).unwrap();
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "audio.convert", "--arg", "input_path=in.wav", "--arg", "output_path=out.flac"]);
    assert_eq!(code, 0, "wav->flac failed: {}", err);
    assert_eq!(parse_env(&out).get("backend").and_then(|s| s.as_str()), Some("native"));
    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "audio.convert", "--arg", "input_path=out.flac", "--arg", "output_path=back.wav"]);
    assert_eq!(code, 0, "flac->wav failed: {}", err);
    assert_eq!(parse_env(&out).get("backend").and_then(|s| s.as_str()), Some("native"));

    // Daily tools batch verification
    let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let (code, out, _) = run_cli(&["--compact", "call", "jwt.decode", "--arg", &format!("input={}", jwt)]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("payload").and_then(|p| p.get("name")).and_then(|s| s.as_str()), Some("John Doe"));
    let (code, out, _) = run_cli(&["--compact", "call", "jwt.verify", "--arg", &format!("input={}", jwt), "--arg", "secret=your-256-bit-secret"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("valid").and_then(|b| b.as_bool()), Some(true));

    std::fs::write(dir.join(".env"), "PORT=8080\nexport DEBUG=true\n").unwrap();
    std::fs::write(dir.join(".env.example"), "PORT=\nAPI_KEY=\n").unwrap();
    let (code, out, _) = run_cli(&["--root", root, "--compact", "call", "parse.env", "--arg", "input_path=.env", "--arg", "example_path=.env.example"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("count").and_then(|n| n.as_u64()), Some(2));

    let (code, out, _) = run_cli(&["--compact", "call", "cron.parse", "--arg", "expression=*/15 * * * *", "--arg", "next=3"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("next_utc").and_then(|a| a.as_arr()).map(Vec::len), Some(3));

    let (code, out, _) = run_cli(&["--compact", "call", "unit.convert", "--arg", "value=100", "--arg", "from=c", "--arg", "to=f"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("value").and_then(|n| n.as_f64()), Some(212.0));

    let (code, out, _) = run_cli(&["--compact", "call", "color.convert", "--arg", "color=#000000", "--arg", "compare=#ffffff"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("wcag_aaa").and_then(|b| b.as_bool()), Some(true));

    let (code, out, _) = run_cli(&["--compact", "call", "crypto.encrypt", "--arg", "input=top secret", "--arg", "password=pw"]);
    assert_eq!(code, 0);
    let eb64 = parse_env(&out).get("base64").and_then(|s| s.as_str()).unwrap().to_string();
    let (code, out, _) = run_cli(&["--compact", "call", "crypto.decrypt", "--arg", &format!("input_base64={}", eb64), "--arg", "password=pw"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("text").and_then(|s| s.as_str()), Some("top secret"));

    let (code, out, _) = run_cli(&["--compact", "call", "net.cidr", "--arg", "cidr=192.168.1.0/24", "--arg", "ip=192.168.1.42"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("contains").and_then(|b| b.as_bool()), Some(true));

    // RFC 6238 SHA1 test vector at t=59 => 287082
    let (code, out, _) = run_cli(&["--compact", "call", "crypto.totp", "--arg", "secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", "--arg", "timestamp=59", "--arg", "verify=287082"]);
    assert_eq!(code, 0);
    let tv = parse_env(&out);
    assert_eq!(tv.get("code").and_then(|s| s.as_str()), Some("287082"));
    assert_eq!(tv.get("valid").and_then(|b| b.as_bool()), Some(true));

    let (code, out, _) = run_cli(&["--compact", "call", "crypto.ulid"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("ulid").and_then(|s| s.as_str()).map(str::len), Some(26));

    let (code, out, _) = run_cli(&["--compact", "call", "crypto.nanoid", "--arg", "length=16"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("id").and_then(|s| s.as_str()).map(str::len), Some(16));

    let (code, out, _) = run_cli(&["--compact", "call", "parse.ics", "--arg", "input=BEGIN:VEVENT\nSUMMARY:Demo\nEND:VEVENT"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("count").and_then(|n| n.as_u64()), Some(1));

    let (code, out, _) = run_cli(&["--compact", "call", "parse.vcard", "--arg", "input=BEGIN:VCARD\nFN:Ada\nEND:VCARD"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("count").and_then(|n| n.as_u64()), Some(1));

    let (code, out, _) = run_cli(&["--compact", "call", "text.lorem", "--arg", "unit=words", "--arg", "count=5"]);
    assert_eq!(code, 0);
    assert_eq!(parse_env(&out).get("text").and_then(|s| s.as_str()).unwrap().split_whitespace().count(), 5);

    let (code, out, err) = run_cli(&["--root", root, "--compact", "call", "image.gif_create", "--json", r#"{"paths":["svg.png","svg.png"],"delay_ms":100,"output_path":"anim.gif"}"#]);
    assert_eq!(code, 0, "gif_create failed: {}", err);
    assert_eq!(parse_env(&out).get("frame_count").and_then(|n| n.as_u64()), Some(2));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_condense_toon_outline_logs_recipe_gain() {
    let dir = tmp_dir("rtk_features");
    let root = dir.to_str().unwrap();
    let gain_path = dir.join("gain.jsonl");
    let gain_str = gain_path.to_str().unwrap();

    // text.condense (cargo + auto json->toon)
    let cargo_out = "running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... FAILED\nfailures:\nboom\ntest result: FAILED. 2 passed; 1 failed\n";
    let (code, out, err) = run_cli(&[
        "--compact", "--gain-log", gain_str,
        "call", "text.condense", "--arg", &format!("input={}", cargo_out),
    ]);
    assert_eq!(code, 0, "text.condense cargo failed: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("mode").and_then(|s| s.as_str()), Some("cargo"));
    let text = v.get("text").and_then(|s| s.as_str()).unwrap();
    assert!(!text.contains("test a ... ok"));
    assert!(text.contains("test c ... FAILED"));

    // data.to_toon + --format toon
    let rows_json = r#"[{"id":1,"name":"alpha","role":"admin"},{"id":2,"name":"beta","role":"user"},{"id":3,"name":"gamma","role":"user"}]"#;
    let (code, out, err) = run_cli(&[
        "--compact", "--gain-log", gain_str,
        "call", "data.to_toon", "--arg", &format!("input={}", rows_json),
    ]);
    assert_eq!(code, 0, "data.to_toon failed: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("format").and_then(|s| s.as_str()), Some("toon"));
    assert!(v.get("text").and_then(|s| s.as_str()).unwrap().starts_with("[3]{id,name,role}:"));

    let (code, out, err) = run_cli(&[
        "--compact", "--format", "toon", "--pick", "value",
        "call", "parse.json", "--arg", &format!("input={}", rows_json),
    ]);
    assert_eq!(code, 0, "--format toon failed: {}", err);
    assert!(out.trim_start().starts_with("[3]{id,name,role}:"), "got: {}", out);

    // logs.condense
    let log_src = "2026-01-01T00:00:01Z ERROR id=123 ip=10.0.0.1\n2026-01-01T00:00:02Z ERROR id=456 ip=10.0.0.2\n2026-01-01T00:00:03Z INFO ok\n";
    let (code, out, err) = run_cli(&[
        "--compact", "--gain-log", gain_str,
        "call", "logs.condense", "--arg", &format!("input={}", log_src),
    ]);
    assert_eq!(code, 0, "logs.condense failed: {}", err);
    let v = parse_env(&out);
    assert_eq!(v.get("unique_groups").and_then(|n| n.as_u64()), Some(2));
    assert!(v.get("text").and_then(|s| s.as_str()).unwrap().contains("[x2]"));

    // code.outline
    let rs_file = dir.join("sample.rs");
    std::fs::write(&rs_file, "use std::io;\npub struct Foo { x: i32 }\npub fn bar() -> i32 {\n    let a = 1;\n    a + 2\n}\n").unwrap();
    let (code, out, err) = run_cli(&[
        "--root", root, "--compact",
        "call", "code.outline", "--arg", "input_path=sample.rs",
    ]);
    assert_eq!(code, 0, "code.outline failed: {}", err);
    let outline_text = parse_env(&out).get("text").and_then(|s| s.as_str()).unwrap().to_string();
    assert!(outline_text.contains("pub fn bar() -> i32 { ... }"));
    assert!(!outline_text.contains("let a = 1"));

    // cli recipe list & run
    let (code, out, err) = run_cli(&["recipe", "list", "--json"]);
    assert_eq!(code, 0, "recipe list failed: {}", err);
    assert!(out.contains("summarize_csv"));
    assert!(out.contains("clean_log"));

    let csv_file = dir.join("data.csv");
    std::fs::write(&csv_file, "name,score\na,10\nb,20\nc,30\n").unwrap();
    let (code, out, err) = run_cli(&[
        "--root", root, "--compact",
        "recipe", "run", "summarize_csv", "--input-path", "data.csv",
    ]);
    assert_eq!(code, 0, "recipe summarize_csv failed: {}", err);
    assert!(out.contains("row_count") || out.contains("columns"), "unexpected recipe out: {}", out);

    // cli gain
    let (code, out, err) = run_cli(&["gain", "--file", gain_str, "--json", "--by-tool"]);
    assert_eq!(code, 0, "gain failed: {}", err);
    let gv = parse_env(&out);
    assert_eq!(gv.get("calls").and_then(|n| n.as_u64()), Some(3));
    assert!(gv.get("saved_bytes").and_then(|n| n.as_i64()).unwrap_or(0) > 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_max_input_group_unc_and_alias_hints() {
    let dir = tmp_dir("polish4");
    let root = dir.to_str().unwrap();

    // 1. --max-input caps inline args
    let big = "a".repeat(200);
    let (code, out, _) = run_cli(&["--max-input", "10", "call", "hash.text", "--arg", &format!("input={}", big)]);
    assert_ne!(code, 0, "expected --max-input to reject 200-char inline arg");
    assert_eq!(
        parse_env(&out).get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()),
        Some("limit_exceeded")
    );

    // 2. data.group errors on unknown field instead of silent null key
    let rows = r#"[{"dept":"eng","salary":10},{"dept":"sales","salary":20}]"#;
    let (code, out, _) = run_cli(&["call", "data.group", "--arg", &format!("input={}", rows), "--arg", "by=region"]);
    assert_ne!(code, 0, "expected unknown field error for by=region");
    let err_hint = parse_env(&out)
        .get("error")
        .and_then(|e| e.get("hint"))
        .and_then(|h| h.as_str())
        .unwrap_or("")
        .to_string();
    assert!(err_hint.contains("dept"), "expected available fields hint, got: {}", err_hint);

    // 3. No Windows verbatim \\?\ prefix leaked in files.write / files.read
    let (code, out, err) = run_cli(&["--root", root, "call", "files.write", "--arg", "path=hi.txt", "--arg", "content=ok"]);
    assert_eq!(code, 0, "files.write failed: {}", err);
    assert!(!out.contains(r"\\?\"), "verbatim prefix leaked in output: {}", out);

    // 4. Semantic alias hint: path -> input_path and input_path -> path
    let (code, out, _) = run_cli(&["call", "files.read", "--arg", "input_path=hi.txt"]);
    assert_ne!(code, 0);
    let h1 = parse_env(&out).get("error").and_then(|e| e.get("hint")).and_then(|h| h.as_str()).unwrap_or("").to_string();
    assert!(h1.contains("did you mean 'path'?"), "expected path suggestion, got: {}", h1);

    let (code, out, _) = run_cli(&["call", "video.info", "--arg", "path=a.mp4"]);
    assert_ne!(code, 0);
    let h2 = parse_env(&out).get("error").and_then(|e| e.get("hint")).and_then(|h| h.as_str()).unwrap_or("").to_string();
    assert!(h2.contains("did you mean 'input_path'?"), "expected input_path suggestion, got: {}", h2);

    let _ = std::fs::remove_dir_all(&dir);
}
