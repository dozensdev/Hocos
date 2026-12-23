# Architecture & Design

## Workspace Layout

```
crates/core     hocos-core    JSON Value model, Tool contract, Registry, Router, Validation, Policy, Engine
crates/codecs   hocos-codecs  Pure std-only parsers, format codecs, crypto, compression, image, wav, pdf, office
crates/tools    hocos-tools   Tool implementations and register_all()
crates/cli      hocos         Binary: CLI, JSON-RPC 2.0 stdio, MCP stdio server, HTTP/1.1 API server
```

Dependency direction is strictly acyclic: `hocos -> hocos-tools -> hocos-codecs -> hocos-core`.

## Execution Envelope

Every engine invocation returns a normalized JSON object:

```json
{
  "ok": true,
  "result": { ... },
  "meta": { "tool": "...", "elapsed_us": 120, "bytes": 42, "truncated": false }
}
```

On failure:

```json
{
  "ok": false,
  "error": {
    "code": "invalid_input",
    "message": "unknown parameter 'to' for tool 'text.case'",
    "param": "to",
    "hint": "valid parameters: input, input_path, mode"
  },
  "meta": { "tool": "...", "elapsed_us": 70, "bytes": 0, "truncated": false }
}
```

## Security Model

All tool handlers access the filesystem and network exclusively through `Ctx`, which enforces:
1. Canonicalized root allowlist (`--root`), blocking `..` and symlink escape.
2. Read-only mode (`--read-only`).
3. Network opt-in (`--allow-net`), domain allowlist (`--net-allow`), private/loopback blocking.
4. External binary opt-in (`--allow-exec`).
5. Input/output size caps, archive entry/ratio limits (zip-bomb guard), cooperative cancellation, and deadlines.
6. Optional append-only JSONL audit log (`--audit-log`).
7. HTTP bearer auth (constant-time compare) and per-IP rate limiting.

## Virtual Tools

Handled directly by `hocos_core::Engine`:
- `tool.list`, `tool.search`, `tool.info` — capability discovery
- `route` — keyword/format-based automatic tool selection
- `plan` — dry-run validation, permission & risk summary
- `chain` — sequential workflow with `$prev`, `$step.N`, and `{{...}}` substitution
- `batch` — sequential or bounded parallel execution
