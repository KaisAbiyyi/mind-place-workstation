import type {
  EvalCondition,
  EvalCurveRow,
  EvalPlan,
  EvalPlanTrial,
  EvalState,
} from "../types.ts";

/** The pure parts of the Evaluation screen: no DOM, so they are tested on their own. */

export const CONDITION_ORDER: readonly string[] = ["A", "B", "C", "D"];
export const EFFORTS: readonly string[] = ["low", "medium", "high", "xhigh", "max"];

/** Conditions in the order A, B, C, D and then any other, by name. */
export function orderedConditions(names: Iterable<string>): string[] {
  const all = [...new Set(names)];
  const known = CONDITION_ORDER.filter((name) => all.includes(name));
  return [...known, ...all.filter((name) => !CONDITION_ORDER.includes(name)).sort()];
}

/** `plain_id` of the daemon: one name of letters, digits, `-`, `_` or `.`, never a dot at either end. */
export function isPlainId(value: string): boolean {
  return value.length > 0 && value.length <= 96 && !value.startsWith(".") && !value.endsWith(".")
    && /^[A-Za-z0-9._-]+$/.test(value);
}

export function envToText(env: Readonly<Record<string, string>>): string {
  return Object.entries(env).map(([key, value]) => `${key}=${value}`).join("\n");
}

/** `KEY=VALUE` per line; a blank line is skipped. Returns the first bad line number on failure. */
export function textToEnv(text: string): { readonly env: Record<string, string> } | { readonly badLine: number } {
  const env: Record<string, string> = {};
  const lines = text.split(/\r?\n/);
  for (const [index, raw] of lines.entries()) {
    const line = raw.trim();
    if (line === "") continue;
    const at = line.indexOf("=");
    if (at < 1) return { badLine: index + 1 };
    env[line.slice(0, at).trim()] = line.slice(at + 1);
  }
  return { env };
}

const PROMOTER = "--promoter-tier";
const MODEL = "--model";

function isLearn(command: readonly string[]): boolean {
  return command.includes("learn");
}

/** The distiller model and planner permission written into a condition's `learn` command. */
export function distillerOf(condition: EvalCondition | undefined): { readonly model: string; readonly planner: boolean } {
  for (const command of condition?.learn ?? []) {
    if (!isLearn(command)) continue;
    const model = command[command.indexOf(MODEL) + 1];
    const tier = command[command.indexOf(PROMOTER) + 1];
    return {
      model: command.includes(MODEL) ? model ?? "" : "",
      planner: command.includes(PROMOTER) && tier === "planner",
    };
  }
  return { model: "", planner: false };
}

/**
 * Returns `condition` with its `learn` command set to the distiller `model` and, when `planner`
 * is set, `--promoter-tier planner`. Granting the planner tier is what lets C promote lessons
 * (without it C learns nothing), so it also lifts `requires`; clearing it puts `requires` back.
 */
export function withDistiller(
  condition: EvalCondition,
  model: string,
  planner: boolean,
  requires: string,
): EvalCondition {
  const learn = (condition.learn ?? []).map((command) => {
    if (!isLearn(command)) return command;
    const next = [...command];
    const at = next.indexOf(MODEL);
    if (model.trim() !== "") {
      if (at >= 0) next[at + 1] = model.trim();
      else next.push(MODEL, model.trim());
    } else if (at >= 0) {
      next.splice(at, 2);
    }
    const tier = next.indexOf(PROMOTER);
    if (planner && tier < 0) next.push(PROMOTER, "planner");
    if (planner && tier >= 0) next[tier + 1] = "planner";
    if (!planner && tier >= 0) next.splice(tier, 2);
    return next;
  });
  const ready = planner && model.trim() !== "";
  return { ...condition, learn, requires: ready ? null : condition.requires ?? requires };
}

export interface PlanFilter {
  readonly conditions: ReadonlySet<string>;
  readonly replicates: ReadonlySet<number>;
  readonly max: number | null;
}

export function matches(trial: EvalPlanTrial, filter: PlanFilter): boolean {
  return filter.conditions.has(trial.condition) && filter.replicates.has(trial.replicate);
}

export interface PlanCounts {
  readonly done: number;
  readonly blocked: number;
  readonly remaining: number;
  readonly total: number;
}

export function planCounts(plan: EvalPlan | null): PlanCounts {
  const trials = plan?.trials ?? [];
  const done = trials.filter((trial) => trial.done).length;
  const blocked = trials.filter((trial) => !trial.done && trial.blocked !== null).length;
  return { done, blocked, remaining: trials.length - done - blocked, total: trials.length };
}

/** How many trials `run` would start under the filter: not done, not blocked, capped by `max`. */
export function runnable(plan: EvalPlan | null, filter: PlanFilter): number {
  const count = (plan?.trials ?? [])
    .filter((trial) => !trial.done && trial.blocked === null && matches(trial, filter)).length;
  return filter.max === null ? count : Math.min(count, filter.max);
}

/** The newest trial stopped by a usage limit that no later run has replaced, if any. */
export function usageLimit(plan: EvalPlan | null): { readonly resets: string | null; readonly detail: string } | null {
  let newest: EvalPlanTrial | null = null;
  for (const trial of plan?.trials ?? []) {
    if (trial.finished_at === null) continue;
    if (newest === null || trial.finished_at >= (newest.finished_at ?? 0)) newest = trial;
  }
  const error = newest?.api_error;
  if (newest === null || newest.done || error == null || error.kind !== "usage_limit") return null;
  return { resets: error.resets, detail: error.detail };
}

/** Why the setup cannot change: a run started, or the contracts are frozen (the task set stays). */
export function lockOf(state: EvalState): "started" | "frozen" | null {
  if (state.meta !== null) return "started";
  return state.contracts.frozen_flag ? "frozen" : null;
}

export function percent(value: number | null, decimal = ".", digits = 1): string {
  return value === null ? "–" : `${(value * 100).toFixed(digits).replace(".", decimal)}%`;
}

/** A p-value the way a paper writes it: three decimals, or `< 0,001`. */
export function pValue(value: number, decimal: string): string {
  if (value < 0.001) return `< 0${decimal}001`;
  return value.toFixed(3).replace(".", decimal);
}

export interface CurveLine {
  readonly condition: string;
  /** SVG `points` of the cumulative pass rate. */
  readonly points: string;
}

export interface Curve {
  readonly width: number;
  readonly height: number;
  readonly lines: readonly CurveLine[];
  readonly steps: number;
}

const CURVE_WIDTH = 640;
const CURVE_HEIGHT = 240;
const CURVE_PAD = 24;

/** The learning curve: cumulative pass rate by position in the chronological task order. */
export function curveOf(rows: readonly EvalCurveRow[], conditions: readonly string[]): Curve {
  const sorted = [...rows].sort((a, b) => a.order - b.order);
  const steps = sorted.length;
  const inner = { w: CURVE_WIDTH - 2 * CURVE_PAD, h: CURVE_HEIGHT - 2 * CURVE_PAD };
  const lines = conditions.flatMap((condition): CurveLine[] => {
    const points = sorted.flatMap((row, index) => {
      const point = row.points[condition];
      if (point === undefined) return [];
      const x = CURVE_PAD + (steps <= 1 ? inner.w / 2 : (inner.w * index) / (steps - 1));
      const y = CURVE_PAD + inner.h * (1 - point.cumulative);
      return [`${x.toFixed(1)},${y.toFixed(1)}`];
    });
    return points.length === 0 ? [] : [{ condition, points: points.join(" ") }];
  });
  return { width: CURVE_WIDTH, height: CURVE_HEIGHT, lines, steps };
}

/** SHA-256 of the frozen set as `contracts::Lock::hash` computes it; `null` where there is no WebCrypto. */
export async function combinedHash(files: Readonly<Record<string, string>>): Promise<string | null> {
  const subtle = globalThis.crypto?.subtle;
  if (subtle === undefined) return null;
  const encoder = new TextEncoder();
  const parts: number[] = [];
  for (const task of Object.keys(files).sort()) {
    parts.push(...encoder.encode(task), 0, ...encoder.encode(files[task] ?? ""), 0);
  }
  const digest = await subtle.digest("SHA-256", new Uint8Array(parts));
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}
