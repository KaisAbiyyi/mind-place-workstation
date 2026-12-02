import assert from "node:assert/strict";
import test from "node:test";
import { layoutChain } from "../src/chain.ts";
import { describeWarning, formatAge, formatDuration, plural, projectOf, statusLabel } from "../src/format.ts";
import { chain } from "./fixtures.ts";

const MIN = 60_000;
const HOUR = 60 * MIN;

test("durations read the way people say them", () => {
  assert.equal(formatDuration(0), "under 1 min");
  assert.equal(formatDuration(-5), "under 1 min");
  assert.equal(formatDuration(5 * MIN), "5 min");
  assert.equal(formatDuration(HOUR + 20 * MIN), "1 h 20 min");
  assert.equal(formatDuration(10 * HOUR + 20 * MIN), "10 h");
  assert.equal(formatDuration(3 * HOUR), "3 h");
  assert.equal(formatDuration(24 * HOUR), "1 d");
  assert.equal(formatDuration(50 * HOUR), "2 d 2 h");
  assert.equal(formatAge(1_000, 1_500), "just now");
  assert.equal(formatAge(0, 3 * HOUR), "3 h ago");
});

test("warnings and statuses have plain words", () => {
  assert.deepEqual(describeWarning({ code: "stale_heartbeat", duration_ms: 3 * HOUR }, "in_progress"), {
    chip: "Quiet",
    detail: "No sign of life for 3 h",
  });
  assert.deepEqual(
    describeWarning({ code: "slow_in_status", duration_ms: 30 * HOUR, baseline_ms: 24 * HOUR }, "review"),
    { chip: "Slow", detail: "1 d 6 h in review, usually under 1 d" },
  );
  assert.equal(describeWarning({ code: "review_loop", count: 4 }, "review").detail, "Changes requested 4 times");
  assert.equal(statusLabel("in_progress"), "In progress");
  assert.equal(plural(1, "task"), "1 task");
  assert.equal(plural(2, "task"), "2 tasks");
  assert.equal(projectOf("demo/task/a"), "demo");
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
