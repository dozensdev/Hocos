# hocos (npm wrapper)

Zero-dependency Rust universal file converter, parser, condenser, and MCP tool engine (264 tools).

## Run once with `npx`

```sh
npx hocos version
npx hocos list --categories
npx hocos --compact call formats.convert --arg input_path=data.json --arg output_path=data.yaml
npx hocos mcp --compact
```

## Install once globally

```sh
npm install -g hocos
hocos version
```

## Environment variables

| Variable | Effect |
| --- | --- |
| `HOCOS_BINARY_PATH` | Use an existing local `hocos` binary (skips download) |
| `HOCOS_RELEASE_BASE` | Override release download base URL |
| `HOCOS_SKIP_DOWNLOAD=1` | Skip `postinstall` binary download |

## Supported platforms

- Windows x64 (`win32-x64`)
- macOS Apple Silicon (`darwin-arm64`) and Intel (`darwin-x64`)
- Linux x64 (`linux-x64`) and arm64 (`linux-arm64`)

## Publishing checklist

1. Replace `OWNER/hocos` in `package.json` with your real GitHub `owner/repo`.
2. Push a git tag (e.g. `v0.1.0`) — `.github/workflows/release.yml` builds all 5 binaries and `SHA256SUMS.txt`.
3. Update `version` in `package.json` to match `Cargo.toml`.
4. Copy root `LICENSE` into `npm/` (optional) and publish:

```sh
cd npm
npm publish --access public
```
