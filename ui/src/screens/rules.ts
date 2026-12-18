import type { DomNode } from "../dom.ts";
import { codeOf } from "../format.ts";
import { banner, button, card, listCard, listRow, segmented, tag, technicalDetails } from "../kit/primitives.ts";
import type { ChainEntry, ProjectView, RoleBudget, RuleBudget } from "../types.ts";
import { fid, type Env } from "./common.ts";

export type ChainMode = "list" | "graph";

export interface RulesState {
  mode: ChainMode;
  selected: string | null;
}

/** The graph is a picture of a handful of clauses; beyond this the list is the way to read. */
const MAX_GRAPH_NODES = 120;

export function entryLabel(entry: ChainEntry): string {
  return entry.clause ?? codeOf(entry.key);
}

/** The clause people know a rule version by, from its key, using the chain it is in. */
export function labelOf(chain: readonly ChainEntry[], key: string): string {
  const entry = chain.find((item) => item.key === key);
  return entry === undefined ? codeOf(key) : entryLabel(entry);
}

/**
 * The number of a version: a replacement is a record of its own, so its own revision starts at
 * one again. It counts on from the longest line of versions it replaces.
 */
export function versionOf(chain: readonly ChainEntry[], entry: ChainEntry, seen: readonly string[] = []): number {
  const older = entry.supersedes
    .filter((key) => key !== entry.key && !seen.includes(key))
    .map((key) => chain.find((item) => item.key === key))
    .filter((item): item is ChainEntry => item !== undefined)
    .map((item) => versionOf(chain, item, [...seen, entry.key]));
  return entry.rev + Math.max(0, ...older);
}

/** The newest rule in effect: what the project page says changed last. */
export function chainSummary(chain: readonly ChainEntry[]): { label: string; title: string } | null {
  const entry = chain.find((item) => item.effective);
  return entry === undefined ? null : { label: entryLabel(entry), title: entry.title };
}

function stateKey(entry: ChainEntry): "rules.state.retired" | "rules.state.effective" | "rules.state.superseded" {
  if (entry.retired) {
    return "rules.state.retired";
  }
  return entry.effective ? "rules.state.effective" : "rules.state.superseded";
}

export interface RulesHandlers {
  setMode(mode: ChainMode): void;
  select(key: string): void;
  /** Present when rules can be written here. */
  readonly editor?: { readonly node: DomNode; edit(entry: ChainEntry): void };
}

function chainList(env: Env, chain: readonly ChainEntry[], selected: string | null, handlers: RulesHandlers): DomNode {
  const { i18n } = env;
  const rows = chain.map((entry) =>
    listRow(env.dom, {
      title: `${entryLabel(entry)}  ${entry.title}`,
      meta: [
        i18n.t("rules.version", { rev: versionOf(chain, entry) }),
        entry.supersedes.length === 0
          ? null
          : i18n.t("rules.replaces", { keys: [...new Set(entry.supersedes.map((key) => labelOf(chain, key)))].join(", ") }),
      ]
        .filter((part): part is string => part !== null)
        .join(" · "),
      tags: [
        tag(env.dom, i18n.t(stateKey(entry)), entry.effective ? "ok" : "default"),
        ...(entry.change === null ? [] : [tag(env.dom, i18n.t(`rules.change.${entry.change}`))]),
        ...(entry.forked ? [tag(env.dom, i18n.t("rules.fork"), "warn")] : []),
        ...(entry.scope === "task" ? [tag(env.dom, i18n.t("rules.scope.task"))] : []),
      ],
      onClick: () => handlers.select(entry.key),
      attrs: {
        "data-rule": entry.key,
        "data-effective": String(entry.effective),
        "aria-pressed": String(entry.key === selected),
        ...fid(`rule:${entry.key}`),
      },
    }),
  );
  return listCard(env.dom, rows, { "data-view": "list" });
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
      entryLabel(a).localeCompare(entryLabel(b)) || a.created_seq - b.created_seq || a.key.localeCompare(b.key),
  );
  const nextRow = new Map<number, number>();
  return sorted.map((entry) => {
    const column = depthOf(entry);
    const row = nextRow.get(column) ?? 0;
    nextRow.set(column, row + 1);
    return { entry, column, row };
  });
}

function clipText(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

function chainGraph(env: Env, chain: readonly ChainEntry[]): DomNode {
  const { h, svg } = env.dom;
  const { i18n } = env;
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
    const note = `${i18n.t(stateKey(entry))} · ${i18n.t("rules.version", { rev: versionOf(chain, entry) })}`;
    return svg(
      "g",
      {
        class: entry.effective ? "mpw-node mpw-node--current" : "mpw-node mpw-node--past",
        attrs: { "data-rule": entry.key, transform: `translate(${x(column)} ${y(row)})` },
      },
      svg("title", {}, `${entryLabel(entry)} ${entry.title}. ${note}`),
      svg("rect", { attrs: { width: NODE_W, height: NODE_H, rx: 7 } }),
      svg("text", { class: "mpw-node__label", attrs: { x: 10, y: 20 } }, clipText(`${entryLabel(entry)}  ${entry.title}`, 24)),
      svg("text", { class: "mpw-node__note", attrs: { x: 10, y: 38 } }, clipText(note, 28)),
    );
  });
  return h(
    "div",
    { class: "mpw-graph", attrs: { "data-view": "graph" } },
    svg(
      "svg",
      {
        class: "mpw-graph__svg",
        attrs: {
          viewBox: `0 0 ${width} ${height}`,
          width,
          height,
          role: "img",
          "aria-label": i18n.t("rules.graph.label", { count: chain.length, columns }),
        },
      },
      ...edges,
      ...nodes,
    ),
    chain.length > MAX_GRAPH_NODES
      ? h("p", { class: "mpw-meta" }, i18n.t("rules.graph.clipped", { shown: MAX_GRAPH_NODES, total: chain.length }))
      : null,
    h("p", { class: "mpw-meta" }, i18n.t("rules.graph.note")),
  );
}

/** One version as text: its title, and the rule itself when the daemon sends it. */
function versionText(env: Env, entry: ChainEntry): DomNode {
  const { h } = env.dom;
  return h(
    "dd",
    {},
    `${entryLabel(entry)}  ${entry.title}`,
    entry.body === undefined || entry.body === null || entry.body === ""
      ? null
      : h("p", { class: "mpw-rule-text" }, entry.body),
  );
}

function versionDetail(env: Env, chain: readonly ChainEntry[], selected: string | null, handlers: RulesHandlers): DomNode {
  const { h } = env.dom;
  const { i18n } = env;
  const entry = chain.find((item) => item.key === selected);
  if (entry === undefined) {
    return card(
      env.dom,
      { title: i18n.t("rules.detail.title"), titleId: "mpw-version" },
      h("p", { class: "mpw-meta" }, i18n.t("rules.detail.pick")),
    );
  }
  const older = entry.supersedes
    .map((key) => chain.find((item) => item.key === key))
    .filter((item): item is ChainEntry => item !== undefined);
  const when = new Intl.DateTimeFormat(i18n.locale === "id" ? "id-ID" : "en-US", { dateStyle: "medium" }).format(
    new Date(entry.created_at_ms),
  );
  return card(
    env.dom,
    { title: `${entryLabel(entry)}  ${entry.title}`, titleId: "mpw-version", subtitle: i18n.t("rules.version", { rev: versionOf(chain, entry) }) },
    older.length === 0
      ? h("p", { class: "mpw-meta" }, i18n.t("rules.detail.first"))
      : h(
          "dl",
          { class: "mpw-facts" },
          ...older.flatMap((item) => [
            h("dt", {}, i18n.t("rules.detail.before")),
            versionText(env, item),
          ]),
          h("dt", {}, i18n.t("rules.detail.after")),
          versionText(env, entry),
        ),
    older.length > 0 || entry.body === undefined || entry.body === null || entry.body === ""
      ? null
      : h("p", { class: "mpw-rule-text" }, entry.body),
    h(
      "dl",
      { class: "mpw-facts" },
      ...([["rule.reason", entry.reason], ["rule.author", entry.author], ["rule.source", entry.source]] as const).flatMap(
        ([key, value]) => (value === undefined || value === null || value === "" ? [] : [h("dt", {}, i18n.t(key)), h("dd", {}, value)]),
      ),
      h("dt", {}, i18n.t("rules.detail.created")),
      h("dd", {}, when),
      entry.task === null ? null : h("dt", {}, i18n.t("rules.detail.appliesTo")),
      entry.task === null ? null : h("dd", {}, codeOf(entry.task)),
    ),
    handlers.editor !== undefined && entry.effective
      ? h("div", { class: "mpw-row-tags" }, button(env.dom, {
          label: i18n.t("rule.change"),
          size: "sm",
          attrs: fid("rule-change"),
          onClick: () => handlers.editor?.edit(entry),
        }))
      : null,
    technicalDetails(env.dom, i18n.t("rules.detail.technical"), [
      { label: i18n.t("rules.detail.key"), value: entry.key },
    ]),
  );
}

function roleBar(env: Env, role: RoleBudget): DomNode {
  const { h } = env.dom;
  const { i18n } = env;
  const label = i18n.t(`effective.role.${role.role}`);
  if (role.error !== undefined || role.tokens === undefined) {
    return h(
      "div",
      { class: "mpw-role", attrs: { "data-role": role.role } },
      h("p", { class: "mpw-role__line" }, h("span", {}, label)),
      h("p", { class: "mpw-meta" }, role.error === undefined ? i18n.t("effective.unknown") : i18n.t("effective.error", { reason: role.error })),
    );
  }
  const text = i18n.t("effective.tokens", { tokens: i18n.number(role.tokens), budget: i18n.number(role.budget_tokens) });
  return h(
    "div",
    { class: "mpw-role", attrs: { "data-role": role.role } },
    h("p", { class: "mpw-role__line" }, h("span", {}, label), h("span", { class: "mpw-meta" }, text)),
    h("meter", {
      class: "mpw-meter",
      attrs: { min: 0, max: role.budget_tokens, value: Math.min(role.tokens, role.budget_tokens), "aria-label": `${label}: ${text}` },
    }),
    (role.omitted ?? 0) > 0
      ? h("p", { class: "mpw-meta" }, i18n.t("effective.omitted", { count: role.omitted ?? 0 }))
      : null,
  );
}

function effective(env: Env, project: ProjectView, budget: RuleBudget | null, failed: string | null): DomNode {
  const { h } = env.dom;
  const { i18n } = env;
  return card(
    env.dom,
    { title: i18n.t("effective.title"), titleId: "mpw-effective" },
    h("p", { class: "mpw-meta" }, i18n.t("effective.lead", { count: project.ruleset.count })),
    budget === null
      ? h("p", { class: "mpw-meta", attrs: { "data-state": failed === null ? "loading" : "error" } }, failed === null ? i18n.t("state.loading") : i18n.t("effective.error", { reason: failed }))
      : h("div", { class: "mpw-roles" }, ...budget.roles.map((role) => roleBar(env, role))),
  );
}

export function rulesIntro(env: Env, project: ProjectView): DomNode[] {
  const { h } = env.dom;
  return [
    h(
      "div",
      { class: "mpw-head" },
      h("h1", { class: "ui2-h1", attrs: { id: "mpw-title", tabindex: -1, "data-heading": "true" } }, project.name),
      h("p", { class: "ui2-lead" }, env.i18n.t("rules.lead")),
    ),
  ];
}

export function renderRules(
  env: Env,
  project: ProjectView,
  state: RulesState,
  budget: { value: RuleBudget | null; failed: string | null },
  handlers: RulesHandlers,
): DomNode[] {
  const { h } = env.dom;
  const { i18n } = env;
  if (project.chain.length === 0) {
    return [
      ...(handlers.editor === undefined ? [] : [handlers.editor.node]),
      banner(env.dom, { title: i18n.t("rules.empty.title"), message: i18n.t("rules.empty.body") }),
    ];
  }
  const history = h(
    "section",
    { class: "mpw-section", attrs: { "aria-labelledby": "mpw-history" } },
    h(
      "div",
      { class: "mpw-lane__head" },
      h("h2", { class: "ui2-h2", attrs: { id: "mpw-history" } }, i18n.t("rules.history")),
      segmented(env.dom, {
        ariaLabel: i18n.t("rules.view"),
        options: [
          { value: "list", label: i18n.t("rules.view.list") },
          { value: "graph", label: i18n.t("rules.view.graph") },
        ],
        value: state.mode,
        onChange: (mode) => handlers.setMode(mode),
      }),
    ),
    state.mode === "list"
      ? chainList(env, project.chain, state.selected, handlers)
      : chainGraph(env, project.chain),
  );
  return [
    ...(handlers.editor === undefined ? [] : [handlers.editor.node]),
    h(
      "div",
      { class: "mpw-split" },
      history,
      h("div", { class: "mpw-stack" }, versionDetail(env, project.chain, state.selected, handlers), effective(env, project, budget.value, budget.failed)),
    ),
  ];
}
