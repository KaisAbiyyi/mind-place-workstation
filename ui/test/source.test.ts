import assert from "node:assert/strict";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = fileURLToPath(new URL("../src", import.meta.url));

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      return sources(path);
    }
    return /\.(ts|js|html)$/.test(name) ? [path] : [];
  });
}

test("no source writes markup, evaluates strings, or touches the address", () => {
  const forbidden = [
    /\binnerHTML\b/,
    /\bouterHTML\b/,
    /\binsertAdjacentHTML\b/,
    /\bdocument\.write\b/,
    /\beval\s*\(/,
    /\bnew Function\b/,
    /\blocation\.hash\b/,
    /\bhashchange\b/,
    /\bhistory\.(push|replace)State\b/,
    /\.style\.cssText/,
    /setAttribute\(\s*["']style["']/,
  ];
  const files = sources(root);
  assert.ok(files.length > 10);
  for (const file of files) {
    const text = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|\s)\/\/.*$/gm, "");
    for (const pattern of forbidden) {
      assert.doesNotMatch(text, pattern, `${file} matches ${pattern}`);
    }
  }
});

test("nothing is loaded from the network except the daemon the client was given", () => {
  for (const file of sources(root)) {
    const text = readFileSync(file, "utf8");
    assert.doesNotMatch(text, /https?:\/\/(?!www\.w3\.org\/2000\/svg)/, `${file} names an external URL`);
  }
});
