// Copies what tsc does not emit into dist: the stylesheets (MPW's and the vendored UI2 kit) and
// the standalone host page. The dev harness is not copied here; see make-harness.mjs.
import { copyFileSync, mkdirSync } from "node:fs";

mkdirSync("dist/kit", { recursive: true });
copyFileSync("src/mpw.css", "dist/mpw.css");
copyFileSync("src/kit/tokens.css", "dist/kit/tokens.css");
copyFileSync("src/kit/primitives.css", "dist/kit/primitives.css");
copyFileSync("host/index.html", "dist/index.html");
copyFileSync("host/boot.js", "dist/boot.js");
