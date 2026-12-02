// Copies what tsc does not emit into dist: the stylesheet and the host page.
import { copyFileSync, mkdirSync } from "node:fs";

mkdirSync("dist", { recursive: true });
copyFileSync("src/mpw.css", "dist/mpw.css");
copyFileSync("host/index.html", "dist/index.html");
copyFileSync("host/boot.js", "dist/boot.js");
