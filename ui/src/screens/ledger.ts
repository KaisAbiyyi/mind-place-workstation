import { codeOf, formatAge, formatDuration } from "../format.ts";
import { banner, emptyState } from "../kit/primitives.ts";
import type { LedgerEntry, WorkspaceClient } from "../workspace-types.ts";
import { modeName, providerName } from "./agents.ts";
import { heading, type Env } from "./common.ts";
import { field, panel, selectInput, type Gate, type Panel } from "./panel.ts";

const COLUMNS = ["started", "project", "provider", "account", "task", "mode", "duration", "tokens", "cost"] as const;

/** What ran, with which mode, for how long and at what cost. Read only. */
export function ledgerScreen(env: Env, gate: Gate, api: WorkspaceClient, pollMs: number): Panel {
  const { h } = env.dom;
  const { t, number } = env.i18n;
  const project = selectInput(env, "ledger-project", () => self.redraw());
  const provider = selectInput(env, "ledger-provider", () => self.redraw());

  function cells(entry: LedgerEntry): string[] {
    const tokens = entry.tokens;
    return [
      formatAge(env.i18n, entry.started_at_ms, env.now),
      entry.project_name,
      providerName(env, entry.provider),
      entry.profile?.label ?? (entry.provider === "claude" || entry.provider === "agy" ? t("ledger.account.unknown") : "—"),
      entry.free ? t("ledger.free") : codeOf(entry.task),
      modeName(env, entry.mode),
      entry.running ? t("ledger.running") : entry.duration_ms === null ? "—" : formatDuration(env.i18n, entry.duration_ms),
      tokens === null ? "—" : number(tokens.input_tokens + tokens.output_tokens),
      entry.cost_usd === null ? "—" : number(Math.round(entry.cost_usd * 100) / 100),
    ];
  }

  const self: Panel = panel(env, gate, {
    pollMs,
    head: () => [heading(env, "h2", "mpw-ledger-title", t("nav.ledger"), "ui2-h2"), h("p", { class: "mpw-meta" }, t("ledger.lead"))],
    load: async (token) => {
      const [view, agents] = await Promise.all([api.ledger(token), api.agents(token)]);
      // The pace is counted per source, so several Claude accounts share one number.
      const pooled = agents.filter((agent) => agent.provider === "claude" && agent.enabled).length > 1;
      return { ...view, pooled };
    },
    draw: (view) => {
      const pace = view.pace.map((item) =>
        banner(env.dom, {
          tone: item.level === "red" ? "danger" : "warn",
          title: t(`ledger.pace.${item.level}`, { project: item.project_name }),
          message: [
            t("action.pace", {
              source: item.source, burn: number(item.pace.daily_burn), safe: number(item.pace.safe_daily_pace ?? 0),
            }),
            ...(view.pooled && item.source.startsWith("claude") ? [t("ledger.pace.pooled")] : []),
          ].join(" "),
        }));
      if (view.entries.length === 0) {
        return [...pace, emptyState(env.dom, { title: t("ledger.empty.title"), body: t("ledger.empty.body") })];
      }
      const projects = new Map(view.entries.map((entry) => [entry.project, entry.project_name]));
      const providers = [...new Set(view.entries.map((entry) => entry.provider))];
      project.choices([{ value: "", label: t("filter.allProjects") }, ...[...projects].map(([value, label]) => ({ value, label }))]);
      provider.choices([{ value: "", label: t("filter.allProviders") }, ...providers.map((value) => ({ value, label: providerName(env, value) }))]);
      const shown = view.entries.filter((entry) =>
        (project.value === "" || entry.project === project.value) && (provider.value === "" || entry.provider === provider.value));
      return [
        ...pace,
        h("div", { class: "mpw-filters" }, field(env, t("session.project"), project), field(env, t("session.provider"), provider)),
        h(
          "div",
          { class: "mpw-scroll", attrs: { tabindex: 0, role: "region", "aria-label": t("nav.ledger") } },
          h(
            "table",
            { class: "mpw-table", attrs: { "data-list": "ledger" } },
            h("thead", {}, h("tr", {}, ...COLUMNS.map((name) => h("th", { attrs: { scope: "col" } }, t(`ledger.col.${name}`))))),
            h(
              "tbody",
              {},
              ...shown.map((entry) =>
                h("tr", { attrs: { "data-entry": entry.id, "data-mode": entry.mode ?? "" } }, ...cells(entry).map((cell) => h("td", {}, cell)))),
            ),
          ),
        ),
      ];
    },
  });
  return self;
}
