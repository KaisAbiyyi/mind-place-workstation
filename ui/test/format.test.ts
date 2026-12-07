import assert from "node:assert/strict";
import test from "node:test";
import { codeOf, describeWarning, formatAge, formatDuration, projectOf, statusLabel } from "../src/format.ts";
import { createTranslator } from "../src/i18n.ts";
import { layoutChain } from "../src/screens/rules.ts";
import { chain } from "./fixtures.ts";

const MIN = 60_000;
const HOUR = 60 * MIN;
const en = createTranslator("en");
const id = createTranslator("id");

test("durations read the way people say them, in both languages", () => {
  assert.equal(formatDuration(en, 0), "under 1 min");
  assert.equal(formatDuration(en, -5), "under 1 min");
  assert.equal(formatDuration(en, 5 * MIN), "5 min");
  assert.equal(formatDuration(en, HOUR + 20 * MIN), "1 h 20 min");
  assert.equal(formatDuration(en, 10 * HOUR + 20 * MIN), "10 h");
  assert.equal(formatDuration(en, 50 * HOUR), "2 d 2 h");
  assert.equal(formatAge(en, 1_000, 1_500), "just now");
  assert.equal(formatAge(en, 0, 3 * HOUR), "3 h ago");

  assert.equal(formatDuration(id, 0), "kurang dari 1 mnt");
  assert.equal(formatDuration(id, 5 * MIN), "5 mnt");
  assert.equal(formatDuration(id, HOUR + 20 * MIN), "1 jam 20 mnt");
  assert.equal(formatDuration(id, 24 * HOUR), "1 hr");
  assert.equal(formatAge(id, 0, 3 * HOUR), "3 jam lalu");
  assert.equal(formatAge(id, 1_000, 1_500), "baru saja");
});

test("warnings and statuses have plain words", () => {
  assert.deepEqual(describeWarning(en, { code: "stale_heartbeat", duration_ms: 3 * HOUR }, "in_progress"), {
    tag: "Quiet",
    detail: "No sign of life for 3 h",
  });
  assert.deepEqual(
    describeWarning(en, { code: "slow_in_status", duration_ms: 30 * HOUR, baseline_ms: 24 * HOUR }, "review"),
    { tag: "Slow", detail: "1 d 6 h in Review, usually under 1 d" },
  );
  assert.equal(describeWarning(en, { code: "review_loop", count: 4 }, "review").detail, "Changes requested 4 times");
  assert.equal(describeWarning(id, { code: "review_loop", count: 4 }, "review").detail, "Perubahan diminta 4 kali");
  assert.equal(statusLabel(en, "in_progress"), "In Progress");
  assert.equal(statusLabel(id, "local_gate"), "Gate lokal");
});

test("a task is known by the last part of its key, a project by the first", () => {
  assert.equal(projectOf("demo/task/a"), "demo");
  assert.equal(codeOf("mpw/task/wp11"), "WP11");
  assert.equal(codeOf("plain"), "PLAIN");
});

test("the graph puts each version one column after the ones it replaces", () => {
  const placed = layoutChain(chain());
  const at = (key: string) => placed.find((item) => item.entry.key === key);
  assert.equal(at("demo/rule/a1")?.column, 0);
  assert.equal(at("demo/rule/a2")?.column, 1);
  assert.equal(at("demo/rule/b1")?.column, 0);
  assert.notEqual(at("demo/rule/a1")?.row, at("demo/rule/b1")?.row, "two nodes never share a cell");
});

test("a fork keeps both versions in the same column", () => {
  const base = chain()[2];
  assert.ok(base);
  const left = { ...base, key: "left", clause: "R-009", effective: true, supersedes: [base.key], created_seq: 4 };
  const right = { ...left, key: "right", created_seq: 5 };
  const placed = layoutChain([right, left, base]);
  const column = (key: string) => placed.find((item) => item.entry.key === key)?.column;
  assert.equal(column("left"), 1);
  assert.equal(column("right"), 1);
  const cells = new Set(placed.map((item) => `${item.column}/${item.row}`));
  assert.equal(cells.size, 3);
});

test("a cycle in bad data does not hang the layout", () => {
  const [first, second] = chain();
  assert.ok(first && second);
  const a = { ...first, key: "a", supersedes: ["b"] };
  const b = { ...second, key: "b", supersedes: ["a"] };
  assert.equal(layoutChain([a, b]).length, 2);
});
