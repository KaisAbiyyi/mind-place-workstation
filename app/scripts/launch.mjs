// One step from a checkout to the desktop app: build the UI, the daemon and the app, then open
// it. `node scripts/launch.mjs [--debug] [--no-build]`.
//
//   release (default)  slower first build, faster app
//   --debug            quick builds while working on the app
//   --no-build         only open what is already built
import { spawnSync, spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const app = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const root = resolve(app, "..");
const debug = process.argv.includes("--debug");
const build = !process.argv.includes("--no-build");
const profile = debug ? "debug" : "release";
const flag = debug ? [] : ["--release"];
const exe = join(app, "src-tauri", "target", profile, `mpw-app${process.platform === "win32" ? ".exe" : ""}`);

function step(label, command, args, cwd = root) {
  console.log(`\n== ${label}`);
  // Fixed commands only; `shell` lets Windows run npm.cmd.
  const result = spawnSync(command, args, { cwd, stdio: "inherit", shell: process.platform === "win32" });
  if (result.status !== 0) {
    console.error(`\n"${label}" failed (exit ${result.status ?? result.signal}).`);
    process.exit(result.status ?? 1);
  }
}

if (build) {
  if (!existsSync(join(root, "ui", "node_modules"))) {
    step("Install UI dependencies", "npm", ["--prefix", "ui", "ci"]);
  }
  step("Build the UI", "npm", ["--prefix", "ui", "run", "build"]);
  step("Build the daemon and CLI", "cargo", ["build", ...flag, "-p", "mpw-daemon", "-p", "mpw-cli"]);
  step("Build the desktop app", "cargo", ["build", ...flag, "--manifest-path", "app/src-tauri/Cargo.toml"]);
}

if (!existsSync(exe)) {
  console.error(`\nThe app is not built (${exe}). Run without --no-build.`);
  process.exit(1);
}
console.log(`\n== Opening ${exe}`);
spawn(exe, [], { cwd: root, stdio: "ignore", detached: true }).unref();
