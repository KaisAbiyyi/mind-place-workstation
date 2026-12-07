// Builds ui/dist-harness: the built package plus the dev shell stand-in (host/dev). It is served
// by `mpw daemon --ui ui/dist-harness` to look at the content whole. Not part of the package.
import { cpSync, mkdirSync, rmSync } from "node:fs";

rmSync("dist-harness", { recursive: true, force: true });
mkdirSync("dist-harness", { recursive: true });
cpSync("dist", "dist-harness", { recursive: true });
for (const file of ["index.html", "shell.css", "harness.js"]) {
  cpSync(`host/dev/${file}`, `dist-harness/${file}`);
}
