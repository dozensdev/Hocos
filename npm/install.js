"use strict";

const crypto = require("crypto");
const fs = require("fs");
const http = require("http");
const https = require("https");
const path = require("path");

const pkg = require("./package.json");

const TARGETS = {
  "win32-x64": "hocos-x86_64-pc-windows-msvc.exe",
  "darwin-arm64": "hocos-aarch64-apple-darwin",
  "darwin-x64": "hocos-x86_64-apple-darwin",
  "linux-x64": "hocos-x86_64-unknown-linux-gnu",
  "linux-arm64": "hocos-aarch64-unknown-linux-gnu",
};

function getTargetKey() {
  return `${process.platform}-${process.arch}`;
}

function getAssetName() {
  const key = getTargetKey();
  const asset = TARGETS[key];
  if (!asset) {
    throw new Error(
      `Unsupported platform/arch: ${key}. Supported: ${Object.keys(TARGETS).join(", ")}.`
    );
  }
  return asset;
}

function getBinDir() {
  return path.join(__dirname, "vendor");
}

function getCachedBinaryPath() {
  const ext = process.platform === "win32" ? ".exe" : "";
  return path.join(getBinDir(), `hocos${ext}`);
}

function getLocalRepoBinaryPath() {
  const ext = process.platform === "win32" ? ".exe" : "";
  const candidate = path.join(__dirname, "..", "target", "release", `hocos${ext}`);
  return fs.existsSync(candidate) ? candidate : null;
}

function resolveReleaseBase() {
  if (process.env.HOCOS_RELEASE_BASE) {
    return process.env.HOCOS_RELEASE_BASE.replace(/\/+$/, "");
  }
  const tpl =
    (pkg.hocos && pkg.hocos.releaseBase) ||
    "https://github.com/dozensdev/Hocos/releases/download/v{version}";
  return tpl.replace("{version}", pkg.version).replace(/\/+$/, "");
}

function downloadToBuffer(url, redirectsLeft = 5) {
  return new Promise((resolve, reject) => {
    const client = url.startsWith("http:") ? http : https;
    const req = client.get(
      url,
      { headers: { "User-Agent": `hocos-npm/${pkg.version}` } },
      (res) => {
        const status = res.statusCode || 0;
        if (status >= 300 && status < 400 && res.headers.location) {
          res.resume();
          if (redirectsLeft <= 0) {
            return reject(new Error(`Too many redirects fetching ${url}`));
          }
          const next = new URL(res.headers.location, url).toString();
          return resolve(downloadToBuffer(next, redirectsLeft - 1));
        }
        if (status !== 200) {
          res.resume();
          return reject(new Error(`HTTP ${status} fetching ${url}`));
        }
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => resolve(Buffer.concat(chunks)));
        res.on("error", reject);
      }
    );
    req.setTimeout(60000, () => {
      req.destroy(new Error(`Timed out downloading ${url}`));
    });
    req.on("error", reject);
  });
}

function parseChecksumForAsset(sumsText, assetName) {
  for (const rawLine of sumsText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const m = line.match(/^([0-9a-fA-F]{64})\s+\*?(.+)$/);
    if (m && path.basename(m[2].trim()) === assetName) {
      return m[1].toLowerCase();
    }
  }
  return null;
}

async function ensureBinary({ quiet = false } = {}) {
  if (process.env.HOCOS_BINARY_PATH) {
    return process.env.HOCOS_BINARY_PATH;
  }

  const cached = getCachedBinaryPath();
  if (fs.existsSync(cached)) {
    return cached;
  }

  const repoBin = getLocalRepoBinaryPath();
  if (repoBin) {
    return repoBin;
  }

  const assetName = getAssetName();
  const base = resolveReleaseBase();
  if (base.startsWith("http://") && process.env.HOCOS_ALLOW_HTTP !== "1") {
    throw new Error(
      `Refusing insecure HTTP release URL '${base}'. Use HTTPS or set HOCOS_ALLOW_HTTP=1.`
    );
  }
  const binUrl = `${base}/${assetName}`;
  const sumsUrl = `${base}/SHA256SUMS.txt`;

  if (!quiet) {
    console.log(`hocos: downloading ${binUrl}`);
  }
  const data = await downloadToBuffer(binUrl);

  // Verify SHA-256 checksum (fail closed unless HOCOS_SKIP_CHECKSUM=1).
  if (process.env.HOCOS_SKIP_CHECKSUM !== "1") {
    const sumsBuf = await downloadToBuffer(sumsUrl);
    const expected = parseChecksumForAsset(sumsBuf.toString("utf8"), assetName);
    if (!expected) {
      throw new Error(
        `No SHA-256 checksum entry found for ${assetName} in ${sumsUrl}. Set HOCOS_SKIP_CHECKSUM=1 to bypass.`
      );
    }
    const actual = crypto.createHash("sha256").update(data).digest("hex");
    if (actual !== expected) {
      throw new Error(
        `SHA-256 mismatch for ${assetName}: expected ${expected}, got ${actual}`
      );
    }
  }

  fs.mkdirSync(getBinDir(), { recursive: true });
  const tmpPath = `${cached}.${process.pid}.tmp`;
  fs.writeFileSync(tmpPath, data);
  if (process.platform !== "win32") {
    fs.chmodSync(tmpPath, 0o755);
  }
  fs.renameSync(tmpPath, cached);
  return cached;
}

if (require.main === module) {
  if (process.env.HOCOS_SKIP_DOWNLOAD === "1") {
    process.exit(0);
  }
  if (process.env.HOCOS_BINARY_PATH || getLocalRepoBinaryPath()) {
    process.exit(0);
  }
  ensureBinary().catch((err) => {
    console.warn(`hocos: postinstall download failed: ${err.message}`);
    console.warn(
      "hocos: binary will retry on first run, or set HOCOS_BINARY_PATH=/path/to/hocos."
    );
    process.exit(0);
  });
}

module.exports = {
  TARGETS,
  getAssetName,
  getCachedBinaryPath,
  getLocalRepoBinaryPath,
  ensureBinary,
};
