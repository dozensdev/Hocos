---
name: hocos
description: Use when converting, parsing, inspecting, querying, condensing, or transforming files and data (JSON, YAML, TOML, XML, CSV, Markdown, HTML, PDF, DOCX, XLSX, PPTX, PNG/BMP/PPM, WAV/FLAC/MP3, MP4/MOV, ZIP/TAR/LZ4, SQLite, logs, code outlines) instead of writing throwaway Python, Node, or bash scripts. Runs the zero-dependency Rust hocos CLI or MCP server.
version: "0.1.0"
---

# hocos

Zero-dependency Rust universal tool engine with 264 tools across 26 categories (CLI, MCP stdio, JSON-RPC 2.0, HTTP API). One call replaces throwaway scripts.

## Install / Run

Prefer a local `hocos` binary if installed; otherwise use npm/npx:

```sh
# One-time global install (recommended; adds `hocos` command)
npm install -g hocos-cli

# Or run without global install
npx hocos-cli version
```

If `hocos` is on `PATH`, run `hocos ...`; otherwise prefix with `npx hocos-cli ...`.

## Core Agent Loop (Token-Lean)

Never list all 264 full schemas. Always pass `--compact` (drops `meta` envelope):

```sh
# 1. Pick the right tool
hocos --compact route "convert mp4 to m4a"

# 2. Check exact params if unsure (e.g. image.* uses `path`, others use `input_path`)
hocos --compact info video.extract_audio

# 3. Execute with minimal output
hocos --compact call <tool> --arg key=value
```

For MCP servers, always use `hocos mcp --compact` (or `npx hocos mcp --compact`) — exposes 7 meta-tools (~436 tokens vs ~27k).

## Token-Efficiency Flags

| Flag | Effect |
| --- | --- |
| `--compact` / `--bare` | Omit `meta` envelope; print result or `{error}` only |
| `--format toon` / `--toon` | Encode uniform flat JSON arrays as compact TOON tables when smaller |
| `--pick <a.b.c>` | Project a dotted field from the result |
| `--max-chars <n>` | Hard-cap printed stdout characters |
| `--track` | Append raw vs emitted byte savings to gain log (`hocos gain --by-tool`) |
| `list --categories` | Print category counts only (~64 tokens) |
| `list --brief --category C` | Print `name: summary` lines for one category |

## High-Value Commands

```sh
# Universal format conversion (auto-detects `from` and infers `to` from output_path)
hocos --compact call formats.convert --arg input_path=data.json --arg output_path=data.yaml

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
```

For detailed examples (MP4, PDF, images, audio, SQL over JSON/CSV, MCP JSON payload, PowerShell 5.1 quoting), read [references/recipes.md](references/recipes.md).

## Safety Rules

- Sandbox writes/reads with `--root <dir>` when operating on user directories.
- Use `--read-only` when only inspecting or parsing.
- Add `--allow-exec` **only** when an external backend (`ffmpeg`, `ffprobe`, `sqlite3`, `7z`, `curl` for HTTPS) is required.
- Add `--allow-net` **only** for explicit network tasks.
- Run `hocos plan <steps-json>` before destructive multi-step `chain` workflows.
- Keep responses terse and never abbreviate code, paths, identifiers, numbers, errors, or destructive warnings.
