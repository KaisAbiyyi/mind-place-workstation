import type { DomNode } from "../dom.ts";
import { codeOf, formatDuration, projectOf, statusLabel } from "../format.ts";
import { banner, emptyState, listCard, listRow, tag } from "../kit/primitives.ts";
import type { HomeView, NeedsYouItem, ProjectSummary, TaskItem } from "../types.ts";
import { providerName } from "./agents.ts";
import { fid, statusTag, type Env, warningTags } from "./common.ts";

function section(env: Env, id: string, title: string, ...body: (DomNode | null)[]): DomNode {
  const { h } = env.dom;
  return h(
    "section",
    { class: "mpw-section", attrs: { "aria-labelledby": id } },
    h("h2", { class: "ui2-h2", attrs: { id } }, title),
    ...body,
  );
}

export function needsRow(env: Env, item: NeedsYouItem): DomNode {
  const { i18n, now } = env;
  const waiting = i18n.t("time.waiting", { age: formatDuration(i18n, now - item.since_ms) });
  const session = item.session;
  if (item.kind === "session_waiting" && session !== undefined) {
    return listRow(env.dom, {
      title: i18n.t("needs.session"),
      meta: [item.task === null ? null : codeOf(item.task), item.title, item.by === null ? null : providerName(env, item.by), waiting]
        .filter((part): part is string => part !== null)
        .join(" · "),
      tags: [tag(env.dom, i18n.t("kind.session_waiting"), "warn")],
      onClick: () => env.nav.openSession(session, `needs:${session}`),
      attrs: { "data-kind": item.kind, "data-session": session, ...fid(`needs:${session}`) },
    });
  }
  const task = item.task ?? "";
  const project = env.projectName(projectOf(task));
  // Red checks and a lost lease carry no text of their own: say what happened.
  const said =
    item.kind === "ci_red" ? i18n.t("needs.ci") : item.kind === "lease_expired" ? i18n.t("needs.lease") : null;
  const meta = [
    said,
    codeOf(task),
    project,
    item.by,
    waiting,
  ]
    .filter((part): part is string => part !== null)
    .join(" · ");
  return listRow(env.dom, {
    title: item.text === "" ? item.title : item.text,
    meta,
    tags: [tag(env.dom, i18n.t(`kind.${item.kind}`), "warn")],
    onClick: () => env.nav.openTask(task, `needs:${task}:${item.kind}`),
    attrs: { "data-kind": item.kind, "data-task": task, ...fid(`needs:${task}:${item.kind}`) },
  });
}

/** Whether phone notifications are on, as one quiet line (a warning when set up wrongly). */
export function notifyStatus(env: Env, home: HomeView): DomNode | null {
  const status = home.notifications;
  if (status === undefined) {
    return null;
  }
  const { i18n } = env;
  const { h } = env.dom;
  if (status.misconfigured) {
    return banner(env.dom, { tone: "warn", title: i18n.t("notify.title"), message: i18n.t("notify.misconfigured") });
  }
  const targets = [status.ntfy ? i18n.t("notify.ntfy") : null, status.telegram ? i18n.t("notify.telegram") : null]
    .filter((name): name is string => name !== null)
    .join(", ");
  return h(
    "p",
    { class: "mpw-meta", attrs: { "data-notify": status.active ? "on" : "off" } },
    status.active ? i18n.t("notify.on", { targets }) : i18n.t("notify.off"),
  );
}

function workRow(env: Env, task: TaskItem): DomNode {
  const { i18n } = env;
  const facts = [codeOf(task.key), task.last_note, task.owner]
    .filter((part): part is string => part !== null && part !== "")
    .join(" · ");
  return listRow(env.dom, {
    title: task.title,
    meta: facts,
    tags: [statusTag(env, task.status), ...warningTags(env, task)],
    onClick: () => env.nav.openTask(task.key, `work:${task.key}`),
    attrs: { "data-task": task.key, "aria-label": `${task.title}, ${statusLabel(i18n, task.status)}`, ...fid(`work:${task.key}`) },
  });
}

/** One tag for the project's health, from the running-long signals; none when idle. */
function projectTag(env: Env, project: ProjectSummary, home: HomeView): DomNode | null {
  const long = home.running_long.some((task) => task.project === project.id);
  if (long) {
    return tag(env.dom, env.i18n.t("project.tag.long"), "warn");
  }
  return project.active > 0 ? tag(env.dom, env.i18n.t("project.tag.moving"), "ok") : null;
}

export function projectMeta(env: Env, project: ProjectSummary): string {
  const { i18n, now } = env;
  const level =
    project.oldest_active_since_ms === null
      ? i18n.t("project.row.idle")
      : i18n.t("project.row.oldest", { age: formatDuration(i18n, now - project.oldest_active_since_ms) });
  return [
    i18n.t("project.row.now", { count: project.now }),
    i18n.t("project.row.upNext", { count: project.up_next }),
    i18n.t("project.row.done7", { count: project.done_last_7_days }),
    level,
  ].join(" · ");
}

export function projectRows(env: Env, home: HomeView, prefix: string): DomNode[] {
  return home.projects.map((project) =>
    listRow(env.dom, {
      title: project.name,
      meta: projectMeta(env, project),
      tags: [projectTag(env, project, home)].filter((item): item is DomNode => item !== null),
      onClick: () => env.nav.openProject(project.id, `${prefix}:${project.id}`),
      attrs: { "data-project": project.id, ...fid(`${prefix}:${project.id}`) },
    }),
  );
}

export function renderHome(env: Env, home: HomeView): DomNode[] {
  const { h } = env.dom;
  const { i18n } = env;
  const active = home.in_progress.reduce((sum, group) => sum + group.tasks.length, 0);
  const lead =
    home.needs_you.length === 0 && active === 0
      ? i18n.t("home.lead.quiet")
      : [
          home.needs_you.length > 0 ? i18n.t("home.lead.needs", { count: home.needs_you.length }) : "",
          active > 0 ? i18n.t("home.lead.active", { count: active, projects: home.in_progress.length }) : "",
        ]
          .filter((part) => part !== "")
          .join(" ");

  const needs = section(
    env,
    "mpw-needs",
    i18n.t("home.needs"),
    notifyStatus(env, home),
    home.needs_you.length === 0
      ? emptyState(env.dom, { title: i18n.t("home.needs.empty.title"), body: i18n.t("home.needs.empty.body") })
      : listCard(env.dom, home.needs_you.map((item) => needsRow(env, item)), { "data-list": "needs" }),
  );
  const work = section(
    env,
    "mpw-work",
    i18n.t("home.work"),
    home.in_progress.length === 0
      ? emptyState(env.dom, { title: i18n.t("home.work.empty.title"), body: i18n.t("home.work.empty.body") })
      : h(
          "div",
          { class: "ui2-list-card", attrs: { "data-list": "work" } },
          ...home.in_progress.flatMap((group) => [
            h("p", { class: "mpw-group", attrs: { "data-project": group.project } }, env.projectName(group.project)),
            ...group.tasks.map((task) => workRow(env, task)),
          ]),
        ),
  );
  const projects = section(
    env,
    "mpw-projects",
    i18n.t("home.projects"),
    home.projects.length === 0
      ? emptyState(env.dom, { title: i18n.t("home.projects.empty.title"), body: i18n.t("home.projects.empty.body") })
      : listCard(env.dom, projectRows(env, home, "home-project"), { "data-list": "projects" }),
  );
  return [h("p", { class: "ui2-lead", attrs: { "data-lead": "home" } }, lead), needs, work, projects];
}
