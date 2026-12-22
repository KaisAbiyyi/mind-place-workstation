import type { DomNode } from "../dom.ts";
import { emptyState, listCard, listRow, tag } from "../kit/primitives.ts";
import type { ConnectionsView, WorkspaceClient } from "../workspace-types.ts";
import { heading, type Env } from "./common.ts";
import { field, panel, selectInput, textInput, type Gate, type Panel } from "./panel.ts";

export type ConnectionsTab = "skills" | "mcp";

/**
 * Splits a command line into its program and arguments. Double quotes keep spaces, also in
 * the middle of a word (`--dir="C:\My Files"`), and are not part of the value.
 */
export function splitCommand(line: string): string[] {
  return [...line.matchAll(/(?:[^\s"]|"[^"]*"?)+/g)].map((match) => match[0].replaceAll('"', ""));
}

/** The skills a project carries, and the MCP servers its agents can reach. */
export function connectionsScreen(
  env: Env,
  gate: Gate,
  api: WorkspaceClient,
  options: { readonly pollMs: number; readonly tab: () => ConnectionsTab },
): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  const project = selectInput(env, "connections-project", () => void self.reload());
  const name = textInput(env, "mcp-name");
  const target = textInput(env, "mcp-target");
  let removing: string | null = null;

  function skills(view: ConnectionsView): DomNode {
    return view.skills.length === 0
      ? emptyState(env.dom, { title: t("skills.empty.title"), body: t("skills.empty.body") })
      : listCard(
          env.dom,
          view.skills.map((skill) =>
            listRow(env.dom, {
              title: skill.name,
              meta: [skill.description, skill.registry, ...skill.tags].filter((part) => part !== null && part !== "").join(" · "),
              tags: [tag(env.dom, t(skill.trusted ? "skills.trusted" : "skills.untrusted"), skill.trusted ? "ok" : "warn")],
              attrs: { "data-skill": skill.name },
            })),
          { "data-list": "skills" },
        );
  }

  function removal(id: string, item: ConnectionsView["mcp"][number], key: string, ui: Panel): DomNode {
    if (removing !== key) {
      return h("div", { class: "mpw-row-tags" }, ui.button(`mcp-remove:${item.name}`, {
        label: t("mcp.remove"),
        variant: "ghost",
        onClick: () => {
          removing = key;
          ui.redraw();
        },
      }));
    }
    return h(
      "div",
      { class: "mpw-row-tags" },
      h("span", { class: "mpw-meta" }, t("mcp.remove.ask")),
      ui.button(`mcp-remove-yes:${item.name}`, {
        label: t("mcp.remove"),
        variant: "primary",
        onClick: () =>
          ui.act(async (token) => {
            removing = null;
            await api.removeMcp(token, id, item.name);
            ui.say(t("mcp.removed"));
          }),
      }),
      ui.button(`mcp-remove-no:${item.name}`, {
        label: t("action.cancel"),
        variant: "ghost",
        onClick: () => {
          removing = null;
          ui.redraw();
        },
      }),
    );
  }

  function server(id: string, item: ConnectionsView["mcp"][number], ui: Panel): DomNode {
    const hidden = [...item.env, ...item.headers];
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-mcp": item.name, "data-scope": item.scope, "aria-label": item.name } },
      h("div", { class: "ui2-card-head" }, h("h3", { class: "ui2-h3" }, item.name), tag(env.dom, t(`mcp.scope.${item.scope}`))),
      h(
        "dl",
        { class: "mpw-facts" },
        h("dt", {}, t(item.url === null ? "mcp.command" : "mcp.url")),
        h("dd", {}, h("code", { class: "mpw-code" }, item.url ?? [item.command, ...item.args].filter((part) => part !== null).join(" "))),
        h("dt", {}, t("mcp.source")),
        h("dd", {}, h("code", { class: "mpw-code" }, item.source)),
        hidden.length === 0 ? null : h("dt", {}, t("mcp.secrets")),
        // Whatever the daemon sends, only the names are drawn.
        hidden.length === 0 ? null : h("dd", {}, hidden.map((value) => `${value.name} = ••••`).join(", ")),
      ),
      item.editable ? removal(id, item, `${item.source}:${item.name}`, ui) : null,
    );
  }

  function add(id: string, ui: Panel): void {
    const text = target.value.trim();
    const label = name.value.trim();
    if (label === "" || text === "") {
      ui.say(t("mcp.needed"));
      return;
    }
    ui.act(async (token) => {
      const [command = "", ...args] = splitCommand(text);
      await api.addMcp(token, id, { name: label, ...(/^https?:/i.test(text) ? { url: text } : { command, args }) });
      name.value = "";
      target.value = "";
      ui.say(t("mcp.added"));
    });
  }

  function mcp(id: string, view: ConnectionsView, ui: Panel): DomNode {
    return h(
      "div",
      { class: "mpw-stack" },
      view.mcp.length === 0
        ? emptyState(env.dom, { title: t("mcp.empty.title"), body: t("mcp.empty.body") })
        : h("div", { class: "mpw-cards", attrs: { "data-list": "mcp" } }, ...view.mcp.map((item) => server(id, item, ui))),
      h(
        "section",
        { class: "ui2-card mpw-form", attrs: { "data-form": "mcp", "aria-label": t("mcp.add") } },
        h("h3", { class: "ui2-h3" }, t("mcp.add")),
        h("p", { class: "mpw-meta" }, t("mcp.add.lead")),
        field(env, t("mcp.name"), name),
        field(env, t("mcp.target"), target, t("mcp.target.hint")),
        h("div", { class: "mpw-row-tags" }, ui.button("mcp-add", { label: t("mcp.add"), variant: "primary", onClick: () => add(id, ui) })),
      ),
    );
  }

  const self: Panel = panel(env, gate, {
    pollMs: options.pollMs,
    head: () => [heading(env, "h2", "mpw-connections-title", t("nav.connections"), "ui2-h2"), h("p", { class: "mpw-meta" }, t("connections.lead"))],
    load: async (token) => {
      const projects = (await api.projects(token)).filter((item) => item.state === "ready");
      project.choices(projects.map((item) => ({ value: item.id, label: item.name })));
      return { id: project.value, view: project.value === "" ? null : await api.connections(project.value) };
    },
    draw: ({ id, view }, ui) => {
      if (view === null) {
        return [emptyState(env.dom, { title: t("session.noProject.title"), body: t("connections.noProject") })];
      }
      return [
        field(env, t("session.project"), project),
        ...view.problems.map((problem) =>
          h("p", { class: "mpw-error", attrs: { role: "alert" } }, t("connections.problem", { source: problem.source, message: problem.message }))),
        options.tab() === "skills" ? skills(view) : mcp(id, view, ui),
      ];
    },
  });
  return self;
}
