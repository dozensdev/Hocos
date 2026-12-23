<p align="center">
  <img src="docs/banner.svg" alt="hocos — 264 tools in a 3.3 MB zero-dependency Rust binary" width="100%">
</p>
<p align="center"><sub><strong>hocos</strong> — Zero-dependency Rust universal file converter, parser &amp; MCP tool engine</sub></p>

Fast, single-binary Rust CLI, MCP server, JSON-RPC 2.0 server, and HTTP API with **264 built-in tools across 26 categories**. Built for AI agents and developers to convert, parse, query, inspect, and transform files without writing throwaway scripts.

- **Zero external Rust crates** (`std` only; `Cargo.lock` contains only workspace crates).
- **3.27 MiB stripped release binary** (`3,432,448` bytes on Windows x64).
- **12–22 ms cold-start** per CLI call.
- **Lazy MCP discovery & built-in condensers**: `hocos mcp --compact` exposes 7 meta-tools instead of 264 full schemas (`124,702 B → 1,743 B` upfront `tools/list` payload); `text.condense`, `logs.condense`, `code.outline`, and `--format toon` shrink inputs explicitly passed through `hocos`.
- **Brand-neutral**: uses `hocos_core::BRAND` (`hocos`) so renaming stays centralized.

## Install & Build

### Via npm / npx (Node >= 18)

```sh
# Run without installing globally
npx hocos-cli version
npx hocos-cli --compact call formats.convert --arg input_path=data.json --arg output_path=data.yaml
npx hocos-cli mcp --compact

# Or install once globally (adds `hocos` command)
npm install -g hocos-cli
hocos version
```

### Install AI Agent Skill (`skills.sh`)

```sh
npx skills add dozensdev/Hocos
```

Or copy `.agents/skills/hocos/` directly into your agent's skills folder.

### Build from Source

Requires Rust 1.75+.

```sh
cargo build --release -p hocos
# Binary: target/release/hocos (or target/release/hocos.exe on Windows)
```

Verify:

```sh
hocos version
hocos list --categories
```

## Quick Start

### Discovery & Automatic Routing

```sh
hocos list --categories                     # ~64 tokens
hocos list --brief --category docs          # name: summary
hocos search "convert json to yaml"
hocos route "convert json to yaml"          # pick best tool + suggested args
hocos info formats.convert                  # full JSON schema
```

### Universal Format Conversion & Data Querying

```sh
hocos --compact call formats.convert --arg input_path=employees.json --arg to=yaml
hocos --compact call formats.convert --arg input_path=report.md --arg to=html --arg output_path=report.html
hocos --compact call data.query --arg input_path=employees.json --arg "query=SELECT name, salary FROM data WHERE dept='eng'"
hocos --compact call data.diff --arg left_path=v1.json --arg right_path=v2.json --arg key=id
hocos --compact call math.eval --arg "expression=sqrt(3^2+4^2)"
```

On Windows PowerShell 5.1, pass complex JSON arguments via stdin (`--json -`) or file (`--json @args.json`).

### Workflow Chaining & Parallel Batch Execution

```sh
hocos --compact chain '[{"tool":"text.case","args":{"input":"hello","mode":"upper"}},{"tool":"encode.base64","args":{"input":"$prev.output","action":"encode"}}]'
hocos --compact batch '[{"tool":"hash.text","args":{"input":"a"}},{"tool":"hash.text","args":{"input":"b"}}]' --parallel
hocos plan '[{"tool":"files.read","args":{"path":"data.json"}}]'
```

### AI Agent & Remote Interfaces

```sh
hocos mcp --compact                         # MCP stdio server: 7 meta-tools (~436 tokens)
hocos mcp --categories docs,data,math       # Expose selected categories only
hocos mcp                                   # Full MCP stdio server (all 264 tools)
hocos rpc --compact                         # Newline-delimited JSON-RPC 2.0 over stdio
hocos serve --addr 127.0.0.1:8787 --token SECRET   # HTTP/1.1 API server
```

HTTP endpoints: `GET /health`, `GET /metrics`, `GET /tools`, `GET /tools/<name>`, `GET /search?q=...`, `POST /call`, `POST /tools/<name>`, `POST /search`, `POST /route`, `POST /plan`, `POST /chain`, `POST /batch`, `POST /rpc`.

## LLM Token-Efficiency Flags

| Flag | Effect |
| --- | --- |
| `--compact` / `--bare` | Strips `meta` envelope; returns result JSON or `{error}` only |
| `--pick <path>` | Projects specific dotted field(s) before output |
| `--format toon` / `--toon` | Encodes uniform flat JSON arrays as compact TOON tables when smaller |
| `--track` / `--gain-log <path>` | Appends raw vs emitted byte savings to JSONL log for `cli gain` |
| `--max-chars <n>` | Hard-caps printed stdout characters |
| `--max-output <bytes>` | Truncates oversized JSON payloads inside the engine |
| `list --categories` | Prints category counts only (~64 tokens) |
| `list --brief` | Prints `name: summary` lines |
| `list --names` | Prints tool names only |
| `mcp --compact` | Exposes 7 meta-tools (`tool.search`, `tool.info`, `route`, `plan`, `chain`, `batch`, `call`) |
| `recipe list|show|run` | Zero-config named pipelines (`summarize_csv`, `clean_log`, `outline_file`, `lockfile_deps`, `cargo_errors`, `json_to_toon`, `diff_summary`, `condense_web`, `extract_pdf_outline`) |
| `gain [--by-tool] [--json]` | Summarizes cumulative bytes & estimated tokens saved (`bytes / 4`) |

Measured on `target/release/hocos.exe`:

| Command | Bytes | Est. tokens |
| --- | ---: | ---: |
| `mcp` `tools/list` (full, 264 tools) | 124,702 B | ~31,176 |
| `mcp --compact` `tools/list` (7 meta-tools, lazy discovery) | 1,743 B | ~436 |
| `list --categories` | 256 B | **~64** |
| `call hash.text` | 203 B | ~51 |
| `--compact call hash.text` (strips `meta` envelope) | 106 B | ~26 |

Note: token counts are `bytes / 4` estimates. `mcp --compact` reduces `hocos`'s own upfront `tools/list` schema only — it does not intercept external shell commands. To shrink build/test/log/web/code text before an LLM reads it, pipe or pass it explicitly to `text.condense`, `logs.condense`, `code.outline`, or `--format toon`.

## Tool Categories (264 tools, 26 categories)

| Category | Count | Capabilities |
| --- | ---: | --- |
| `parse` | 35 | JSON, JSON5, JSONL, YAML, TOML, XML, CSV, TSV, INI, HTML, CSS, URL, query, headers, cookies, sitemap, RSS/Atom, SQL, Markdown, Regex, code tokenizer, HCL/Terraform, Bash, robots.txt, `.env`/dotenv, iCalendar `.ics`, vCard `.vcf`, logs, email, MIME, user-agent, datetime, semver, IP |
| `docs` | 25 | PDF (`info`, `extract_text`, `search`, `create`, `compare`, `merge`, `split`, `rotate`, `watermark`, `page_numbers`), DOCX (`read`, `create`, `replace`, `to_html`, `to_text`), XLSX (`read`, `create`, `export_csv`, `export_json`, `stats`, `filter`, `sort`), PPTX (`read`, `create`, `export`) |
| `files` | 25 | read, write, create, delete, copy, move, rename, mkdir, find, grep, type/MIME sniff, stat, diff, hash, duplicates, empty, tree, size, watch, batch rename, split, merge, temp, replace, encoding conversion |
| `text` | 28 | find/replace, regex, cleanup, whitespace, normalize, case, sort/dedupe lines, stats, counts, sentences, paragraphs, compare, diff, merge, slug, HTML entities, Markdown cleanup, template, truncate, chunk, wrap, extract, number lines, `text.lorem`, `text.condense` (term/json/web/matches/lockfile/cargo/clippy/pytest/jest/go_test/tsc/git_status/git_diff), `logs.condense` |
| `data` | 22 | SQL SELECT over JSON/CSV/JSONL, filter, sort, group, aggregate, dedupe, join, split, merge, select, rename, transform, schema validation, stats, summary, convert types, diff, JSONPath, XPath subset, CSS selectors, row pipeline, `data.to_toon` |
| `image` | 22 | PNG/BMP/PPM info, convert, resize, thumbnail, crop, rotate, flip, optimize, watermark, border, palette, compare, perceptual hash, duplicates, contact sheet, ASCII preview, JPEG EXIF read, lossless EXIF/metadata strip (`image.strip_metadata`), QR generator (`image.qr`), SVG subset rasterizer (`image.svg_to_png`), animated GIF89a writer (`image.gif_create`), color & WCAG contrast (`color.convert`) |
| `net` | 12 | HTTP GET/POST/PUT/PATCH/DELETE, download, upload, DNS, status, links, meta, robots.txt, sitemap, email validate, IP/CIDR, `net.cidr` |
| `archive` | 10 | ZIP/ZIP64 create/extract/list/test (Store, Deflate, WinZip AES-256, ZipCrypto, real DOS timestamps, comments), TAR create/extract/list, split/merge with SHA-256 manifest, optional `7z` backend |
| `audio` | 10 | WAV ops, native WAV↔FLAC (constant/verbatim), lossless MP3 frame trim/merge, MP3/FLAC metadata reader, `media.backends` probe; optional `ffmpeg` for lossy/LPC codecs |
| `db` | 8 | Native read-only SQLite reader (`db.info`, `db.tables`, `db.schema`, `db.export`) + optional `sqlite3` fallback for queries, writes, backup, diff |
| `formats` | 5 | convert, detect, validate, batch, compare |
| `encode` | 5 | Base64, Hex, URL, HTML, Unicode |
| `crypto` | 12 | HMAC, random bytes/tokens, UUID, UUID parse, password generator, `jwt.decode`, `jwt.verify` (HS256), `crypto.encrypt`/`decrypt` (AES-256-CTR + PBKDF2 + HMAC), `crypto.totp` (RFC 6238), `crypto.ulid`, `crypto.nanoid` |
| `date` | 6 | now, format, add, diff, timezone, `cron.parse` (next N UTC times) |
| `ai` | 4 | `route`, `plan`, `chain`, `batch` |
| `json` | 4 | format, minify, validate, diff |
| `core` | 3 | `tool.list`, `tool.search`, `tool.info` |
| `math` | 4 | `math.eval`, `math.stats`, `math.matrix` (add, sub, mul, scale, transpose, trace, det), `unit.convert` |
| `compress` | 4 | gzip, zlib, deflate, LZ4 block (`compress.lz4`, `LZ4B` framed) |
| `regex` | 3 | test, extract, replace |
| `sql` | 3 | format, validate, parse |
| `git` | 3 | diff parse, patch apply, `git.log` parser |
| `hash` | 2 | text hash, file hash (MD5, SHA-1, SHA-256, SHA-512, CRC32, FNV-1a) |
| `code` | 3 | format, minify, `code.outline` (Rust/JS/TS/Python/Go signatures without bodies) |
| `semver` | 2 | compare, bump |
| `video` | 4 | Native MP4/MOV/AVI/MKV/WebM header metadata, lossless MP4 keyframe trim (`video.trim`), lossless MP4→M4A audio extract (`video.extract_audio`), optional `ffmpeg` transcode (`video.convert`) |

Full auto-generated tool list: [docs/TOOLS.md](docs/TOOLS.md).

## Security Defaults

All tools execute through `hocos_core::Ctx` under an explicit `Policy`:

- **Filesystem sandbox**: locked to `--root <dir>` (default: current directory). Path traversal and symlink escape are rejected.
- **Read-only mode**: `--read-only` denies all writes and deletes.
- **Network off by default**: enable with `--allow-net`; restrict hosts with `--net-allow <host>`; private/loopback IPs blocked unless `--allow-private-net`.
- **External binaries off by default**: `ffmpeg`, `ffprobe`, `sqlite3`, and `7z` require `--allow-exec`.
- **Limits & audit**: `--max-input`, `--max-output`, `--timeout`, `--rate-limit`, zip-bomb entry/ratio limits, and JSONL `--audit-log`.
- **HTTP auth**: `--token <secret>` (or `HOCOS_API_TOKEN`) checked in constant time.

## Limitations (Zero-Dependency Core)

To keep the binary small with zero external crates, these formats are limited or require optional runtime backends with `--allow-exec`:

- **Audio/Video**: WAV DSP, WAV↔FLAC (constant/verbatim lossless), lossless MP3 frame trim/merge, lossless MP4/MOV keyframe trim (`video.trim`), lossless MP4→M4A audio extract (`video.extract_audio`), MP3/FLAC/MP4/MOV/AVI/MKV/WebM header metadata, and `media.backends` probing are native. Lossy encoding (MP3/AAC/OGG), LPC-compressed FLAC decoding, and video transcoding/resizing/frame extraction require `ffmpeg`/`ffprobe` with `--allow-exec`.
- **Images**: PNG, BMP, PPM, JPEG EXIF read, lossless JPEG/PNG metadata stripping (`image.strip_metadata`), QR generation (`image.qr`, EC-M, up to 106 bytes), and basic SVG rasterization (`image.svg_to_png`: rect/circle/ellipse/line/poly) are native. JPEG/WebP/AVIF encoding, complex SVG `<path>`/gradients/text, QR decoding, and OCR are not bundled.
- **PDF**: text creation, `/Rotate` (lossless incremental update on uncompressed `/Type /Page` dicts), diagonal watermarks, `Page X of Y` footers, `ToUnicode` CMap parser, and FlateDecode text extraction are native. `pdf.merge`/`split`/`watermark`/`page_numbers` rebuild clean text PDFs without preserving non-text graphics. Encrypted PDFs and object streams are not parsed.
- **Office**: DOCX/XLSX/PPTX read and basic creation are native. `docx.replace` patches `<w:t>` runs directly inside the ZIP archive, preserving styles, fonts, headers, footers, tables, and embedded media losslessly.
- **Archives**: ZIP/ZIP64 (Store, Deflate, WinZip AES-256 AE-2, legacy ZipCrypto, real DOS timestamps, comments), TAR, GZIP, ZLIB, DEFLATE, and LZ4 (`LZ4B` framed) are native. Multi-disk `.z01` archives, non-Deflate ZIP methods (BZip2/LZMA/PPMd/Deflate64), and 7z/RAR/CAB/ISO require `7z` with `--allow-exec`. Zstd and Brotli are not bundled.
- **Database**: `db.info`, `db.tables`, `db.schema`, and `db.export` read standard SQLite v3 databases natively (zero `sqlite3` needed; overflow pages not yet supported). Writes, backups, diffs, and arbitrary SQL queries use optional `sqlite3` with `--allow-exec`.
- **Networking**: plain HTTP/1.1 is native; HTTPS uses the optional OS `curl` backend when `--allow-exec` and `--allow-net` are enabled (TLS is not bundled in `std`).

## Verification

- `cargo test --workspace`: 189/189 passed (`cli-core`: 20, `cli-codecs`: 159, `cli`: 2 unit + 8 e2e).
- `cargo check --workspace`: 0 errors, 0 warnings.
- Sample-file end-to-end suite (`test/`): 62/62 passed.
- Line limit: every file ≤ 1,300 lines.

## Documentation

- [docs/TOOLS.md](docs/TOOLS.md) — complete generated list of all 264 tools
- [docs/SKILL.md](docs/SKILL.md) — ready-to-use AI agent skill template (Claude Code, Cursor, Cline, Antigravity)
- [docs/DESIGN.md](docs/DESIGN.md) — workspace architecture, JSON envelope, and security model
- [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md) — zero-dependency policy and optional runtime backends

## License

MIT
