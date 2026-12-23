# AGENTS.md — rules for everyone (human or AI) working on this repo

This project is a **Rust-only, dependency-light tool engine** that lets an AI
model (or a human) convert, parse, inspect and transform "anything into
anything" without writing throwaway scripts. One tool call = one operation.

The product name is **`hocos`** (centralized in `hocos_core::BRAND`).

## Hard rules

1. **Rust only.** No Python/JS/shell helpers inside the product. Everything is
   implemented in Rust (std only).
2. **No external crates by default.** `Cargo.toml` files must have an empty
   `[dependencies]` (workspace-local path crates are allowed). If a dependency
   is truly unavoidable it needs explicit user approval and a note in
   `docs/DEPENDENCIES.md`; prefer writing a small, well-tested implementation in
   `crates/codecs`.
3. **Lightweight and fast.** Keep the release binary small and startup fast.
   No global state, no background threads that outlive a request, no
   unbounded reads. Stream or chunk large inputs. Respect `Ctx::limits`.
4. **Brand neutrality.** Never bake a product name into code. Use `cli`,
   `cli_core::BRAND`, or the binary name. Rebranding should only require
   changing `cli_core::BRAND`, package names, and docs.
5. **File size limit: 1300 lines maximum per file.** Split into modules
   before a file reaches the limit. Tests count too.
6. **Every operation is a tool with a uniform contract.**
   - Input: a JSON object (`Value::Obj`). Parameter names are flat
     snake_case, documented in the tool's `params()`.
   - Output: a JSON value (`Value`), preferably an object.
   - Errors: `ToolError` with a stable `ErrorCode`, a message that says what
     was wrong and how to fix it, and optional `param`/`hint`/`details`.
   - No panics on user input. `unwrap()` only when a previous check guarantees
     success; otherwise return a `ToolError` or `Value::Null`.
7. **Security is part of every tool.**
   - Never touch the filesystem directly: use `Ctx` helpers (`resolve_read`,
     `resolve_write`, `read_bytes`, `write_bytes`, `temp_path`).
   - Respect permissions declared on the tool (read / write / destructive /
     network / execute) and the active `Policy` (read-only mode, sandbox
     roots, network allowlist, size limits, timeouts, confirmations).
   - Check `ctx.check_cancel()` / `ctx.check_deadline()` inside loops that can
     process large data.
   - Destructive operations require confirmation (`ctx.confirm(...)`).
   - Redact secrets before logging.
8. **Performance.**
   - Avoid quadratic algorithms on unbounded input.
   - Prefer `&str`/`&[u8]` slices and single-pass scans.
   - Use `BTreeMap` only when ordering is required; keep JSON object order.
   - Hot helpers (JSON, regex, hashing, compression) live in `cli-core` /
     `cli-codecs` and must stay allocation-cautious.
9. **Tests.** Add unit tests next to new codecs and integration tests in
   `tests/`. Run `cargo test --workspace` before claiming a change is done.
   Test the CLI end-to-end for new interfaces.
10. **Documentation.** Update `README.md` (tool table) and `docs/TOOLS.md`
    when adding or renaming a tool. Document limitations honestly instead of
    faking a feature.
11. **Errors over silence.** Unsupported conversions return
    `ErrorCode::Unsupported` with a hint about the supported alternatives or
    the optional external backend (`ffmpeg`, `sqlite3`, `7z`) when available.
12. **No code that phones home.** Network tools only act on explicit input,
    only when the policy allows network access.

## Workspace layout

```
crates/core     cli-core    JSON, Value, tools, registry, engine, validation, policy, audit
crates/codecs   cli-codecs  pure algorithms: parsers, formats, regex, crypto, compression, images
crates/tools    cli-tools   tool implementations + register_all()
crates/cli      cli         binary: CLI, MCP stdio server, HTTP API, JSON-RPC
tests/                      end-to-end tests that drive the binary
docs/                       TOOLS.md, DEPENDENCIES.md, DESIGN.md
```

Dependency direction: `cli` -> `cli-tools` -> `cli-codecs` -> `cli-core`.
`cli-core` must not depend on any other workspace crate.

## How to add a tool

1. Implement the handler in the right `crates/tools/src/<module>.rs`:

   ```rust
   pub fn my_tool(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
       let input = args.get_str("input").unwrap_or_default();
       Ok(obj(vec![("value", Value::from(input.len()))]))
   }
   ```

   Use `args.req_str(ctx, "input")`-style helpers from `cli_core::args` for
   self-describing errors when a parameter is missing or the wrong type.

2. Describe it in the module's `tools()` list:

   ```rust
   Tool::new("group.my_tool", "group", "One-line description")
       .param(Param::string("input", "Text to process").required())
       .permission(Permission::Read)
       .handler(my_tool)
   ```

3. Register the module in `cli_tools::register_all()` (if new).
4. Add tests: a unit test for the pure logic (in `cli-codecs`) and an
   integration test that calls the tool through the engine or the CLI.
5. Update `docs/TOOLS.md`.

## Conventions

- Tool names: `category.operation` in snake_case, e.g. `formats.convert`,
  `files.read`, `text.regex`, `data.query`.
- Common parameter names: `input` (inline string), `input_path` / `path`,
  `output_path` / `out`, `encoding`, `format`, `pretty`, `limit`, `dry_run`.
- Binary inputs/outputs: use `input_base64` / `path`; binary results are
  returned as `{ "base64": ..., "bytes": N, "sha256": ... }` or written to
  `output_path`.
- Every engine envelope is `{ "ok": true, "result": ..., "meta": {...} }` or
  `{ "ok": false, "error": {...}, "meta": {...} }`.
- Virtual tools handled by the engine: `tool.list`, `tool.search`, `tool.info`,
  `route`, `plan`, `chain`, `batch`.

## Commands

```
cargo build --workspace
cargo test --workspace
cargo run -p cli -- list
cargo run -p cli -- info formats.convert
cargo run -p cli -- call formats.convert --arg input='{"a":1}' --arg from=json --arg to=yaml
cargo run -p cli -- mcp            # MCP server over stdio (newline-delimited JSON-RPC)
cargo run -p cli -- serve --addr 127.0.0.1:8787
```
