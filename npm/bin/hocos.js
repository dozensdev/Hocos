#!/usr/bin/env node
"use strict";

const { spawn } = require("child_process");
const { ensureBinary } = require("../install");

async function main() {
  let binPath;
  try {
    binPath = await ensureBinary({ quiet: true });
  } catch (err) {
    console.error(`hocos: failed to locate or download binary: ${err.message}`);
    console.error("Set HOCOS_BINARY_PATH to a local hocos binary or HOCOS_RELEASE_BASE to your release mirror.");
    process.exit(1);
  }

  const child = spawn(binPath, process.argv.slice(2), {
    stdio: "inherit",
    windowsHide: false,
  });

  child.on("error", (err) => {
    console.error(`hocos: failed to launch '${binPath}': ${err.message}`);
    process.exit(1);
  });

  const forwardSignal = (sig) => {
    if (!child.killed) {
      try {
        child.kill(sig);
      } catch (_) {}
    }
  };
  process.on("SIGINT", () => forwardSignal("SIGINT"));
  process.on("SIGTERM", () => forwardSignal("SIGTERM"));

  child.on("exit", (code, signal) => {
    if (signal) {
      process.kill(process.pid, signal);
    } else {
      process.exit(code == null ? 1 : code);
    }
  });
}

main();
