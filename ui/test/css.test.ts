import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import test from "node:test";

const read = (path: string): string => readFileSync(new URL(path, import.meta.url), "utf8");
const mpw = read("../src/mpw.css");
const tokens = read("../src/kit/tokens.css");
const primitives = read("../src/kit/primitives.css");

/** Comments out, and at-rule preludes (media and container widths are not values). */
function declarations(css: string): string[] {
  return css
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .split(/[{};]/)
    .map((part) => part.trim())
    .filter((part) => /^[a-z-]+\s*:/.test(part));
}

test("the vendored UI2 files say where they came from and are unedited", () => {
  for (const [name, text] of [
    ["tokens.css", tokens],
    ["primitives.css", primitives],
  ] as const) {
    const header = /^\/\* Vendored verbatim from KaisAbiyyi\/mind-place, path (\S+),\s+commit ([0-9a-f]{40}), source SHA-256 ([0-9a-f]{64})\./.exec(text);
    assert.ok(header, `${name} has a source header`);
    assert.equal(header[1], `src/ui2/ui-kit/${name},`.slice(0, -1));
    assert.equal(header[2], "f390e7a29ece70528fc455a4ef6f28d1248bb43b");
    const source = text.slice(text.indexOf("*/") + 3);
    assert.equal(createHash("sha256").update(source).digest("hex"), header[3], `${name} differs from its source`);
  }
});

test("MPW's own stylesheet has no hex colour", () => {
  assert.doesNotMatch(mpw.replace(/\/\*[\s\S]*?\*\//g, ""), /#[0-9a-fA-F]{3,8}\b/);
  assert.doesNotMatch(mpw, /\b(rgb|rgba|hsl|hsla)\(/);
});

test("every font size is a type token", () => {
  const sizes = declarations(mpw).filter((rule) => rule.startsWith("font-size"));
  assert.ok(sizes.length > 5);
  for (const rule of sizes) {
    assert.match(rule, /^font-size:\s*var\(--t-(xs|sm|base|md|lg|xl)\)$/, rule);
  }
  assert.doesNotMatch(mpw, /font:\s*[^;]*\d/, "no font shorthand with a size");
});

test("spacing, radius and colour come from tokens, never from raw lengths", () => {
  const lengths = /^(padding|margin|gap|row-gap|column-gap|border-radius|top|right|bottom|left|width|height|min-width|max-width|min-height|flex)(-[a-z]+)*:/;
  for (const rule of declarations(mpw).filter((item) => lengths.test(item))) {
    const value = rule.slice(rule.indexOf(":") + 1);
    assert.doesNotMatch(value, /(?<![\w-])\d*\.?\d+(px|rem|em|vh|vw)\b/, rule);
  }
});

test("MPW's stylesheet uses only variables the UI2 tokens define", () => {
  const defined = new Set([...tokens.matchAll(/(--[a-z0-9-]+)\s*:/g)].map((match) => match[1]));
  const used = [...mpw.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/var\((--[a-z0-9-]+)/g)].map((match) => match[1] ?? "");
  assert.ok(used.length > 50);
  for (const name of new Set(used)) {
    assert.ok(defined.has(name), `${name} is not a UI2 token`);
  }
});

test("MPW classes carry the mpw- prefix and nothing loads from the network", () => {
  for (const [, name] of mpw.matchAll(/(?<![\w-])\.([a-z][a-z0-9_-]*)/g)) {
    assert.match(name ?? "", /^(mpw-|ui2-)/, `.${name}`);
  }
  for (const css of [mpw, primitives, tokens]) {
    assert.doesNotMatch(css, /@import|@font-face|url\(\s*["']?https?:/);
  }
});
