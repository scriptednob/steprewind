#!/usr/bin/env node

const { spawnSync } = require("child_process");
const { join } = require("path");

const platform = `${process.platform}-${process.arch}`;
const fileName = process.platform === "win32" ? "steprewind.exe" : "steprewind";
const program = join(__dirname, platform, fileName);

const result = spawnSync(program, process.argv.slice(2), { stdio: "inherit" });
if (result.error) {
  console.error(`steprewind: cannot start on ${platform}: ${result.error.message}`);
  process.exit(1);
}
if (result.signal) {
  process.kill(process.pid, result.signal);
}
process.exit(result.status);
