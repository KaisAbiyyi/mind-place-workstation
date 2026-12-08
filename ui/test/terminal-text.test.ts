import assert from "node:assert/strict";
import test from "node:test";
import { terminalText } from "../src/screens/terminal-text.ts";

test("short terminal escapes preserve all later output, including after process exit", () => {
  const lines = Array.from({ length: 100 }, (_, index) => `line ${index}\n`).join("");
  for (const command of ["7", "8", "=", ">", "(0", "(B", "[31m", "[?1049h"]) {
    assert.equal(terminalText().read(`before\x1b${command}${lines}`, true), `before${lines}`, command);
  }
});

test("ANSI sequences split across reads are removed without dropping adjacent text", () => {
  const parser = terminalText();
  assert.equal(parser.read("before\x1b"), "before");
  assert.equal(parser.read("(0line\x1b[3"), "line");
  assert.equal(parser.read("1mred\x1b]0;window title\x1b"), "red");
  assert.equal(parser.read("\\more\x1bPignored\x1b\\text\n", true), "moretext\n");
});

test("invalid and oversized escapes recover, and a log gap discards only pending control state", () => {
  const parser = terminalText();
  assert.equal(parser.read("a\x1b\nb\x1b🧪c", true), "a\nb🧪c");
  assert.match(parser.read(`\x1b]${"x".repeat(4096)}\nvisible line`, true), /\nvisible line$/);
  assert.equal(parser.read("\x1b[?10"), "");
  parser.reset();
  assert.equal(parser.read("after gap", true), "after gap");
});
