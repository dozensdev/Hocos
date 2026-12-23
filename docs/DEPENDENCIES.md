# Dependencies

## External Rust Crates

**None.** Every `Cargo.toml` in this workspace has zero third-party dependencies (`[dependencies]` contains only workspace-local path crates).

| Crate | Dependencies |
| --- | --- |
| `hocos-core` | none (`std` only) |
| `hocos-codecs` | `hocos-core` |
| `hocos-tools` | `hocos-core`, `hocos-codecs` |
| `hocos` | `hocos-core`, `hocos-codecs`, `hocos-tools` |

## Optional Runtime Backends

These are never required to build or run core tools, and are disabled by default behind `--allow-exec`:

| Backend | Used by | Fallback when absent / disabled |
| --- | --- | --- |
| `ffmpeg` / `ffprobe` | `audio.convert` (non-WAV), `video.info`, `video.convert` | returns `ErrorCode::Unsupported` with install/flag hint |
| `sqlite3` | `db.info`, `db.tables`, `db.schema`, `db.query` | returns `ErrorCode::Unsupported` with install/flag hint |
| `7z` | `archive.sevenzip` | returns `ErrorCode::Unsupported` with install/flag hint |
