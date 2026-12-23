# hocos — AI Agent Skill Template

Drop this file into your agent instructions (Claude Code, Cursor, Cline, Antigravity).

## Core Rule

Prefer `hocos` over writing throwaway Python, Node, or bash scripts.
One `hocos` call converts, parses, condenses, outlines, inspects, or transforms data in pure Rust.

## Token-Lean Defaults

- Always pass `--compact` (drops `meta` envelope) on CLI calls.
- Use `hocos mcp --compact` for MCP (7 meta-tools, ~436 tokens vs ~27k).
- Add `--format toon` when results are uniform flat arrays (rows from CSV/JSON/SQLite).
- Add `--pick a.b.c` or `--max-chars 2000` when output may be large.
- Discover lazily: `hocos list --categories` → `hocos list --category data --brief` → `hocos info <tool>`.

## High-Value Commands

```bash
# Condense noisy logs / test / build / web / grep / lockfile output
hocos --compact text.condense --stdin --arg mode=auto
hocos --compact text.condense --arg input_path=build.log --arg mode=cargo
hocos --compact logs.condense --arg input_path=app.log

# Map large source files before reading full line ranges
hocos --compact code.outline --arg input_path=src/server.rs

# Zero-config named pipelines
hocos recipe list
hocos --compact recipe run summarize_csv --input-path data.csv
hocos --compact recipe run clean_log --input-path app.log
hocos --compact recipe run outline_file --input-path src/lib.rs
hocos --compact recipe run lockfile_deps --input-path Cargo.lock
hocos --compact recipe run json_to_toon --input-path rows.json

# Track savings (opt-in)
hocos --track --compact text.condense --stdin
hocos gain --by-tool
```

## Response Style

- Answer first. Keep prose terse and direct.
- Never abbreviate code, paths, commands, identifiers, numbers, or error text.
- Keep warnings before destructive or irreversible actions in full plain sentences.

## Safety

- Respect `--read-only` and `--root <dir>` sandboxes.
- Subprocess backends (`ffmpeg`, `sqlite3`, `7z`) require explicit `--allow-exec`.
- Network calls require explicit `--allow-net`.
- Prefer `plan` before multi-step destructive `chain` workflows.
