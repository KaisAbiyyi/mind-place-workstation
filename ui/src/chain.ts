import type { Child, DomNode } from "./dom.ts";
import type { ChainEntry } from "./types.ts";
import type { Env } from "./views.ts";

export type ChainMode = "list" | "graph";

const CHANGE_LABELS = { amend: "Amend", editorial: "Editorial", retract: "Retract" } as const;
/** The graph is a picture of a handful of clauses; beyond this the list is the way to read. */
const MAX_GRAPH_NODES = 120;

export function entryLabel(entry: ChainEntry): string {
  return entry.clause ?? entry.key;
}

function stateOf(entry: ChainEntry): string {
  if (entry.retired) {
    return "Retired";
  }
  return entry.effective ? "In effect" : "Superseded";
}

export interface ChainHandlers {
  setMode(mode: ChainMode): void;
}

export function renderChain(
  env: Env,
  chain: readonly ChainEntry[],
  mode: ChainMode,
  handlers: ChainHandlers,
): DomNode {
  const { h } = env.dom;
  const toggle = (value: ChainMode, label: string): DomNode =>
    h(
      "button",
      {
        class: "mpw-tab",
        attrs: { type: "button", "aria-pressed": String(mode === value), "data-mode": value },
        on: { click: () => handlers.setMode(value) },
      },
      label,
    );
  return h(
    "section",
    { class: "mpw-section", attrs: { "aria-labelledby": "mpw-chain" } },
    h(
      "header",
      { class: "mpw-section__head" },
      h("h2", { attrs: { id: "mpw-chain" } }, "Rule chain"),
      h("span", { class: "mpw-count" }, String(chain.length)),
      h("div", { class: "mpw-tabs", attrs: { role: "group", "aria-label": "Chain view" } }, toggle("list", "List"), toggle("graph", "Graph")),
    ),
    h("p", { class: "mpw-hint" }, "Newest first. A new version replaces an older one; nothing is edited in place."),
    chain.length === 0
      ? h("p", { class: "mpw-empty" }, "No rule has been written yet.")
      : mode === "list"
        ? chainList(env, chain)
        : chainGraph(env, chain),
  );
}

function chainList(env: Env, chain: readonly ChainEntry[]): DomNode {
  const { h } = env.dom;
  return h(
    "ol",
    { class: "mpw-list mpw-chain" },
    ...chain.map((entry) => {
      const badges: Child[] = [
        h("span", { class: entry.effective ? "mpw-chip mpw-chip--solid" : "mpw-chip" }, stateOf(entry)),
        entry.change === null ? null : h("span", { class: "mpw-chip" }, CHANGE_LABELS[entry.change]),
        entry.forked ? h("span", { class: "mpw-chip" }, "Fork") : null,
        entry.scope === "task" ? h("span", { class: "mpw-chip" }, "Task rule") : null,
      ];
      return h(
        "li",
        {
          class: entry.effective ? "mpw-row" : "mpw-row mpw-row--past",
          attrs: { "data-rule": entry.key, "data-effective": String(entry.effective) },
        },
        h(
          "div",
          { class: "mpw-row__main" },
          h("p", { class: "mpw-row__title" }, h("span", { class: "mpw-mono" }, entryLabel(entry)), ` ${entry.title}`),
          h("p", { class: "mpw-row__key" }, `${entry.key} · revision ${entry.rev}`),
          entry.supersedes.length === 0
            ? null
            : h("p", { class: "mpw-row__meta" }, `Replaces ${entry.supersedes.join(", ")}`),
          entry.task === null ? null : h("p", { class: "mpw-row__meta" }, `Applies to ${entry.task}`),
        ),
        h("div", { class: "mpw-row__badges" }, ...badges),
      );
    }),
  );
}

const NODE_W = 176;
const NODE_H = 48;
const GAP_X = 64;
const GAP_Y = 16;
const PAD = 12;

interface Placed {
  readonly entry: ChainEntry;
  readonly column: number;
  readonly row: number;
}

/**
 * Columns are generations: a rule with nothing older sits in the first, a rule that
 * replaces others sits one column after the latest of them. Rows keep clauses together.
 */
export function layoutChain(chain: readonly ChainEntry[]): Placed[] {
  const byKey = new Map(chain.map((entry) => [entry.key, entry]));
  const depth = new Map<string, number>();
  const visiting = new Set<string>();
  const depthOf = (entry: ChainEntry): number => {
    const known = depth.get(entry.key);
    if (known !== undefined) {
      return known;
    }
    if (visiting.has(entry.key)) {
      return 0;
    }
    visiting.add(entry.key);
    let value = 0;
    for (const older of entry.supersedes) {
      const parent = byKey.get(older);
      if (parent !== undefined) {
        value = Math.max(value, depthOf(parent) + 1);
      }
    }
    visiting.delete(entry.key);
    depth.set(entry.key, value);
    return value;
  };
  const sorted = [...chain].sort(
    (a, b) =>
      entryLabel(a).localeCompare(entryLabel(b)) ||
      a.created_seq - b.created_seq ||
      a.key.localeCompare(b.key),
  );
  const nextRow = new Map<number, number>();
  return sorted.map((entry) => {
    const column = depthOf(entry);
    const row = nextRow.get(column) ?? 0;
    nextRow.set(column, row + 1);
    return { entry, column, row };
  });
}

function chainGraph(env: Env, chain: readonly ChainEntry[]): DomNode {
  const { h, svg } = env.dom;
  const shown = chain.slice(0, MAX_GRAPH_NODES);
  const placed = layoutChain(shown);
  const at = new Map(placed.map((item) => [item.entry.key, item]));
  const columns = Math.max(1, ...placed.map((item) => item.column + 1));
  const rows = Math.max(1, ...placed.map((item) => item.row + 1));
  const width = PAD * 2 + columns * NODE_W + (columns - 1) * GAP_X;
  const height = PAD * 2 + rows * NODE_H + (rows - 1) * GAP_Y;
  const x = (column: number): number => PAD + column * (NODE_W + GAP_X);
  const y = (row: number): number => PAD + row * (NODE_H + GAP_Y);

  const edges: DomNode[] = [];
  for (const { entry, column, row } of placed) {
    for (const olderKey of entry.supersedes) {
      const older = at.get(olderKey);
      if (older === undefined) {
        continue;
      }
      const startX = x(older.column) + NODE_W;
      const startY = y(older.row) + NODE_H / 2;
      const endX = x(column);
      const endY = y(row) + NODE_H / 2;
      const bend = Math.max(GAP_X / 2, (endX - startX) / 2);
      edges.push(
        svg("path", {
          class: "mpw-edge",
          attrs: {
            d: `M ${startX} ${startY} C ${startX + bend} ${startY}, ${endX - bend} ${endY}, ${endX} ${endY}`,
            fill: "none",
          },
        }),
      );
    }
  }
  const nodes = placed.map(({ entry, column, row }) => {
    const classes = ["mpw-node"];
    classes.push(entry.effective ? "mpw-node--current" : "mpw-node--past");
    const note = [stateOf(entry), entry.change === null ? null : CHANGE_LABELS[entry.change], `rev ${entry.rev}`]
      .filter((part): part is string => part !== null)
      .join(" · ");
    return svg(
      "g",
      { class: classes.join(" "), attrs: { "data-rule": entry.key, transform: `translate(${x(column)} ${y(row)})` } },
      svg("title", {}, `${entryLabel(entry)} ${entry.title}. ${note}`),
      svg("rect", { attrs: { width: NODE_W, height: NODE_H, rx: 6 } }),
      svg("text", { class: "mpw-node__label", attrs: { x: 10, y: 20 } }, clipText(`${entryLabel(entry)}  ${entry.title}`, 24)),
      svg("text", { class: "mpw-node__note", attrs: { x: 10, y: 38 } }, clipText(note, 28)),
    );
  });
  const summary = `Rule chain with ${chain.length} versions in ${columns} generations. The list shows the same rules.`;
  return h(
    "div",
    { class: "mpw-graph" },
    svg(
      "svg",
      {
        class: "mpw-graph__svg",
        attrs: { viewBox: `0 0 ${width} ${height}`, width, height, role: "img", "aria-label": summary },
      },
      ...edges,
      ...nodes,
    ),
    chain.length > MAX_GRAPH_NODES
      ? h("p", { class: "mpw-footnote" }, `The graph shows the newest ${MAX_GRAPH_NODES} of ${chain.length}; use the list for the rest.`)
      : null,
    h(
      "p",
      { class: "mpw-footnote" },
      "Oldest on the left. A solid frame is in effect; a dashed frame has been replaced.",
    ),
  );
}

function clipText(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}
