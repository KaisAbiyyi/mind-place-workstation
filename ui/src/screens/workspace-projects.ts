import type { DomNode } from "../dom.ts";
import { emptyState, tag, type Tone } from "../kit/primitives.ts";
import type { DesktopHost, HomeView } from "../types.ts";
import type { ProjectState, WorkspaceClient, WorkspaceProject } from "../workspace-types.ts";
import { heading, type Env } from "./common.ts";
import { projectMeta } from "./home.ts";
import { field, panel, textInput, type Gate, type Panel } from "./panel.ts";

const TONES: Readonly<Record<ProjectState, Tone>> = { registered: "default", initializing: "default", ready: "ok", error: "warn" };

/** The id the boards know a project by: the one id in its log, or its place on the list. */
export function boardId(project: Pick<WorkspaceProject, "id" | "topics">): string {
  return project.topics.length === 1 ? (project.topics[0] ?? project.id) : project.id;
}

/** Every project on the list, whatever its state, and the way to add one more. */
export function workspaceProjects(
  env: Env,
  gate: Gate,
  api: WorkspaceClient,
  options: { readonly desktop?: DesktopHost; readonly pollMs: number; readonly home: () => Promise<HomeView> },
): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  const path = textInput(env, "project-path", "", { placeholder: t("projects.path.example") });
  const desktop = options.desktop;
  let removing: string | null = null;

  const add = (ui: Panel, choose: () => Promise<string | null>): void =>
    ui.act(async (token) => {
      const folder = await choose();
      if (folder === null || folder.trim() === "") {
        ui.say(folder === null ? "" : t("projects.path.needed"));
        return;
      }
      await api.add(token, folder.trim());
      path.value = "";
      ui.say(t("projects.added"));
    });

  function addForm(ui: Panel): DomNode {
    return h(
      "section",
      { class: "ui2-card mpw-form", attrs: { "aria-label": t("projects.add") } },
      h("p", { class: "mpw-meta" }, t("projects.add.lead")),
      desktop === undefined ? field(env, t("projects.path"), path, t("projects.path.hint")) : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button("project-add", {
          label: t("projects.add"),
          variant: "primary",
          onClick: () => add(ui, desktop === undefined ? async () => path.value : () => desktop.pickFolder()),
        }),
      ),
    );
  }

  function row(project: WorkspaceProject, home: HomeView, ui: Panel): DomNode {
    const board = home.projects.filter((item) => project.topics.includes(item.id));
    const ready = project.state === "ready";
    const meta = ready
      ? board.length === 0
        ? t("project.empty.title")
        : board.map((item) => projectMeta(env, item)).join(" · ")
      : t(`projects.state.${project.state}.hint`);
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-workspace-project": project.id, "data-state": project.state, "aria-label": project.name } },
      h(
        "div",
        { class: "ui2-card-head" },
        h("div", { class: "ui2-stack-sm" }, h("h3", { class: "ui2-h3" }, project.name), h("p", { class: "mpw-meta" }, project.path)),
        tag(env.dom, t(`projects.state.${project.state}`), TONES[project.state]),
      ),
      h("p", { class: "mpw-meta" }, meta),
      project.error === null ? null : h("p", { class: "mpw-error", attrs: { role: "alert" } }, project.error),
      removing === project.id
        ? h("p", { class: "mpw-meta", attrs: { "data-ask": "remove" } }, t("projects.remove.ask"))
        : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ...(removing === project.id
          ? [
              ui.button(`remove-yes:${project.id}`, {
                label: t("projects.remove"),
                variant: "primary",
                onClick: () =>
                  ui.act(async (token) => {
                    removing = null;
                    await api.remove(token, project.id);
                    ui.say(t("projects.removed"));
                  }),
              }),
              ui.button(`remove-no:${project.id}`, {
                label: t("action.cancel"),
                variant: "ghost",
                onClick: () => {
                  removing = null;
                  ui.redraw();
                },
              }),
            ]
          : [
              ready
                ? ui.button(`projects-row:${project.id}`, {
                    label: t("action.open"),
                    variant: "primary",
                    onClick: () => env.nav.openProject(boardId(project), `projects-row:${project.id}`),
                  })
                : ui.button(`init:${project.id}`, {
                    label: t(project.state === "initializing" ? "init.continue" : "init.start"),
                    variant: "primary",
                    onClick: () => env.nav.openInit(project.id, `init:${project.id}`),
                  }),
              ready
                ? ui.button(`session-for:${project.id}`, {
                    label: t("session.new"),
                    onClick: () => env.nav.newSession(project.id, `session-for:${project.id}`),
                  })
                : null,
              ui.button(`remove:${project.id}`, {
                label: t("projects.remove"),
                variant: "ghost",
                onClick: () => {
                  removing = project.id;
                  ui.redraw();
                },
              }),
            ]
        ).filter((item) => item !== null),
      ),
    );
  }

  return panel(env, gate, {
    pollMs: options.pollMs,
    head: () => [heading(env, "h2", "mpw-projects-title", t("nav.projects"), "ui2-h2")],
    load: async (token) => {
      const [projects, home] = await Promise.all([api.projects(token), options.home()]);
      return { projects, home };
    },
    draw: ({ projects, home }, ui) => [
      addForm(ui),
      projects.length === 0
        ? emptyState(env.dom, { title: t("home.projects.empty.title"), body: t("projects.empty.body") })
        : h("div", { class: "mpw-cards", attrs: { "data-list": "workspace-projects" } }, ...projects.map((item) => row(item, home, ui))),
    ],
  });
}
