import type { DomNode } from "../dom.ts";
import { banner } from "../kit/primitives.ts";
import type { ChainEntry } from "../types.ts";
import type { RuleAnswer, WorkspaceClient } from "../workspace-types.ts";
import type { Env } from "./common.ts";
import { field, panel, selectInput, textArea, textInput, type Gate, type Panel } from "./panel.ts";

export interface RuleEditor {
  readonly node: DomNode;
  /** Opens the form on a rule in effect; its next version starts from this text. */
  edit(entry: ChainEntry): void;
  destroy(): void;
}

type Mode = { readonly kind: "closed" } | { readonly kind: "new" } | { readonly kind: "edit"; readonly entry: ChainEntry };

/**
 * A new rule, or the next version of one. The daemon checks it against the rules in effect
 * first; warnings are shown before anything is saved, and the owner decides.
 */
export function ruleEditor(
  env: Env,
  gate: Gate,
  api: WorkspaceClient,
  project: string,
  options: { readonly tasks: () => readonly { readonly key: string; readonly title: string }[]; readonly saved: (key: string) => void },
): RuleEditor {
  const { h } = env.dom;
  const { t } = env.i18n;
  const title = textInput(env, "rule-title");
  const body = textArea(env, "rule-body", "", 5);
  const reason = textArea(env, "rule-reason", "", 2);
  const scope = selectInput(env, "rule-scope");
  let mode: Mode = { kind: "closed" };
  let warned: RuleAnswer["issues"] | null = null;
  let checked = "";

  const typed = (): string => JSON.stringify([title.value, body.value, reason.value, scope.value]);

  function open(next: Mode): void {
    mode = next;
    warned = null;
    checked = "";
    title.value = next.kind === "edit" ? next.entry.title : "";
    body.value = next.kind === "edit" ? next.entry.body ?? "" : "";
    reason.value = "";
    self.say("");
    self.redraw();
    const first = next.kind === "edit" ? "rule-body" : next.kind === "new" ? "rule-title" : "rule-new";
    self.node.querySelector(`[data-fid="${first}"]`)?.focus();
  }

  function save(ui: Panel, anyway: boolean): void {
    const now = mode;
    if (now.kind === "closed") {
      return;
    }
    if (title.value.trim() === "" || body.value.trim() === "" || reason.value.trim() === "") {
      ui.say(t("rule.needed"));
      return;
    }
    const send = (token: string, dryRun: boolean): Promise<RuleAnswer> => {
      const text = {
        title: title.value.trim(), body: body.value.trim(), reason: reason.value.trim(), ...(dryRun ? { dry_run: true } : {}),
      };
      return now.kind === "edit"
        ? api.updateRule(token, project, { key: now.entry.key, ...text })
        : api.createRule(token, project, { ...text, ...(scope.value === "" ? {} : { task: scope.value }) });
    };
    ui.act(async (token) => {
      // Warnings that were read belong to the text that was checked, not to a later one.
      if (!anyway || checked !== typed()) {
        const answer = await send(token, true);
        if (answer.issues.length > 0) {
          warned = answer.issues;
          checked = typed();
          ui.say(t("rule.warned"));
          return;
        }
      }
      const saved = await send(token, false);
      mode = { kind: "closed" };
      warned = null;
      ui.say(t(now.kind === "edit" ? "rule.saved.edit" : "rule.saved.new"));
      options.saved(saved.key);
    });
  }

  const self: Panel = panel(env, gate, {
    pollMs: 0,
    load: async () => true,
    draw: (_ready, ui) => {
      const now = mode;
      if (now.kind === "closed") {
        return [
          h("div", { class: "mpw-row-tags" }, ui.button("rule-new", { label: t("rule.new"), variant: "primary", onClick: () => open({ kind: "new" }) })),
        ];
      }
      scope.choices([
        { value: "", label: t("rule.scope.project") },
        ...options.tasks().map((item) => ({ value: item.key, label: t("rule.scope.task", { title: item.title }) })),
      ]);
      const label = t(now.kind === "edit" ? "rule.edit" : "rule.new");
      return [
        h(
          "section",
          { class: "ui2-card mpw-form", attrs: { "data-form": "rule", "aria-label": label } },
          h("h3", { class: "ui2-h3" }, label),
          now.kind === "edit" ? h("p", { class: "mpw-meta" }, t("rule.edit.lead")) : null,
          field(env, t("rule.title"), title),
          field(env, t("rule.body"), body),
          now.kind === "new" ? field(env, t("rule.scope"), scope) : null,
          field(env, t("rule.reason"), reason, t("rule.reason.hint")),
          warned === null
            ? null
            : h(
                "div",
                { class: "mpw-stack", attrs: { "data-issues": "true" } },
                banner(env.dom, { tone: "warn", title: t("rule.issues.title"), message: t("rule.issues.body") }),
                h("ul", { class: "mpw-list" }, ...warned.map((issue) => h("li", {}, issue.message))),
              ),
          h(
            "div",
            { class: "mpw-row-tags" },
            ui.button("rule-save", {
              label: t(warned === null ? "rule.save" : "rule.saveAnyway"),
              variant: "primary",
              onClick: () => save(ui, warned !== null),
            }),
            ui.button("rule-cancel", { label: t("action.cancel"), variant: "ghost", onClick: () => open({ kind: "closed" }) }),
          ),
        ),
      ];
    },
  });

  return {
    node: self.node,
    edit: (entry) => open({ kind: "edit", entry }),
    destroy: self.destroy,
  };
}
