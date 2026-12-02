import type { Child, Dom, DomNode } from "./dom.ts";
import {
  describeWarning,
  formatAge,
  formatDuration,
  kindLabel,
  plural,
  projectOf,
  statusLabel,
} from "./format.ts";
import type {
  HomeView,
  LaneName,
  LanePage,
  NeedsYouItem,
  ProjectSummary,
  ProjectView,
  TaskItem,
} from "./types.ts";

/** What views need from the app: links that navigate, and the clock. */
export interface Env {
  readonly dom: Dom;
  readonly now: number;
  projectLink(id: string, label: Child, className?: string): DomNode;
}

export const LANE_TITLES: Readonly<Record<LaneName, string>> = {
  now: "Now",
  up_next: "Up next",
  last_done: "Last done",
};

const LANE_HINTS: Readonly<Record<LaneName, string>> = {
  now: "Everything that can be worked on today.",
  up_next: "Waiting only on something in Now.",
  last_done: "The most recently finished.",
};

export const LANE_ORDER: readonly LaneName[] = ["now", "up_next", "last_done"];

function section(env: Env, id: string, title: string, count: number | null, ...body: Child[]) {
  const { h } = env.dom;
  return h(
    "section",
    { class: "mpw-section", attrs: { "aria-labelledby": id } },
    h(
      "header",
      { class: "mpw-section__head" },
      h("h2", { attrs: { id } }, title),
      count === null ? null : h("span", { class: "mpw-count" }, String(count)),
    ),
    ...body,
  );
}

function empty(env: Env, message: string): DomNode {
  return env.dom.h("p", { class: "mpw-empty" }, message);
}

function chip(env: Env, label: string, solid = false): DomNode {
  return env.dom.h("span", { class: solid ? "mpw-chip mpw-chip--solid" : "mpw-chip" }, label);
}

function warningChips(env: Env, task: TaskItem): Child[] {
  return task.warnings.map((warning) => {
    const { chip: word, detail } = describeWarning(warning, task.status);
    return env.dom.h(
      "span",
      { class: "mpw-chip mpw-chip--solid", attrs: { title: detail, "data-warning": warning.code } },
      word,
      env.dom.h("span", { class: "mpw-visually-hidden" }, `: ${detail}`),
    );
  });
}

/** One task: title, key, status, and the facts that matter for its status. */
export function taskRow(env: Env, task: TaskItem, options: { project: boolean }): DomNode {
  const { h } = env.dom;
  const facts: string[] = [];
  if (task.owner !== null) {
    facts.push(task.owner);
  }
  if (task.since_ms !== null && task.status !== "ready") {
    facts.push(`${statusLabel(task.status).toLowerCase()} ${formatAge(task.since_ms, env.now)}`);
  }
  if (task.status === "done" && task.completed_at_ms !== null) {
    facts.push(`finished ${formatAge(task.completed_at_ms, env.now)}`);
  }
  if (task.open_questions > 0) {
    facts.push(plural(task.open_questions, "open question"));
  }
  if (task.depends_on.length > 0 && task.status === "blocked") {
    facts.push(`after ${plural(task.depends_on.length, "task")}`);
  }
  return h(
    "li",
    { class: "mpw-row", attrs: { "data-task": task.key } },
    h(
      "div",
      { class: "mpw-row__main" },
      h(
        "p",
        { class: "mpw-row__title" },
        options.project ? env.projectLink(task.project, task.title) : task.title,
      ),
      h("p", { class: "mpw-row__key" }, task.key),
      task.last_note === null || task.last_note === ""
        ? null
        : h("p", { class: "mpw-row__text" }, task.last_note),
      facts.length === 0 ? null : h("p", { class: "mpw-row__meta" }, facts.join(" · ")),
    ),
    h("div", { class: "mpw-row__badges" }, chip(env, statusLabel(task.status)), ...warningChips(env, task)),
  );
}

function needsYouRow(env: Env, item: NeedsYouItem): DomNode {
  const { h } = env.dom;
  return h(
    "li",
    { class: "mpw-row", attrs: { "data-kind": item.kind } },
    h(
      "div",
      { class: "mpw-row__main" },
      h("p", { class: "mpw-row__title" }, env.projectLink(projectOf(item.task), item.title)),
      item.text === "" ? null : h("p", { class: "mpw-row__text" }, item.text),
      h(
        "p",
        { class: "mpw-row__meta" },
        [item.by, `waiting ${formatDuration(env.now - item.since_ms)}`]
          .filter((part): part is string => part !== null)
          .join(" · "),
      ),
    ),
    h("div", { class: "mpw-row__badges" }, chip(env, kindLabel(item.kind), true)),
  );
}

function projectRow(env: Env, project: ProjectSummary): DomNode {
  const { h } = env.dom;
  const level =
    project.oldest_active_since_ms === null
      ? "nothing active"
      : `oldest active task ${formatDuration(env.now - project.oldest_active_since_ms)}`;
  return h(
    "li",
    { class: "mpw-row", attrs: { "data-project": project.id } },
    h(
      "div",
      { class: "mpw-row__main" },
      h("p", { class: "mpw-row__title" }, env.projectLink(project.id, project.name)),
      h("p", { class: "mpw-row__key" }, project.id),
      h(
        "p",
        { class: "mpw-row__meta" },
        `${level} · ${plural(project.done_last_7_days, "task")} done in 7 days`,
      ),
    ),
    h(
      "dl",
      { class: "mpw-figures" },
      figure(env, "Now", project.now),
      figure(env, "Up next", project.up_next),
      figure(env, "Rules", project.rules),
    ),
  );
}

function figure(env: Env, label: string, value: number): DomNode {
  const { h } = env.dom;
  return h("div", { class: "mpw-figure" }, h("dt", {}, label), h("dd", {}, String(value)));
}

export function renderHome(env: Env, home: HomeView): DomNode[] {
  const { h } = env.dom;
  const needs = section(
    env,
    "mpw-needs-you",
    "Needs you",
    home.needs_you.length,
    home.needs_you.length === 0
      ? empty(env, "Nothing is waiting for you.")
      : h("ul", { class: "mpw-list" }, ...home.needs_you.map((item) => needsYouRow(env, item))),
  );
  const active = section(
    env,
    "mpw-in-progress",
    "In progress",
    home.in_progress.reduce((sum, group) => sum + group.tasks.length, 0),
    home.in_progress.length === 0
      ? empty(env, "No task is being worked on.")
      : h(
          "div",
          { class: "mpw-groups" },
          ...home.in_progress.map((group) => {
            const name = home.projects.find((project) => project.id === group.project)?.name;
            return h(
              "div",
              { class: "mpw-group", attrs: { "data-project": group.project } },
              h("h3", { class: "mpw-group__title" }, env.projectLink(group.project, name ?? group.project)),
              h("ul", { class: "mpw-list" }, ...group.tasks.map((task) => taskRow(env, task, { project: false }))),
            );
          }),
        ),
  );
  const long = section(
    env,
    "mpw-running-long",
    "Running long",
    home.running_long.length,
    home.running_long.length === 0
      ? empty(env, "Nothing is taking longer than usual.")
      : h("ul", { class: "mpw-list" }, ...home.running_long.map((task) => taskRow(env, task, { project: true }))),
    h(
      "p",
      { class: "mpw-footnote" },
      `Flags: no sign of life for ${formatDuration(home.thresholds.stale_heartbeat_ms)}, longer in a status than usual, or more than ${plural(home.thresholds.max_review_loops, "round")} of requested changes.`,
    ),
  );
  const projects = section(
    env,
    "mpw-projects",
    "Projects",
    home.projects.length,
    home.projects.length === 0
      ? empty(env, "No project has any record yet.")
      : h("ul", { class: "mpw-list" }, ...home.projects.map((project) => projectRow(env, project))),
  );
  return [
    h("div", { class: "mpw-grid mpw-grid--home" }, h("div", { class: "mpw-stack" }, needs, active), h("div", { class: "mpw-stack" }, long, projects)),
  ];
}

/** The state of one lane on the project page. */
export interface LaneState {
  page: LanePage;
  /** How many tasks the person has asked to see. */
  shown: number;
  loading: boolean;
  failed: string | null;
}

export interface LaneHandlers {
  loadMore(lane: LaneName): void;
}

export function renderLane(env: Env, lane: LaneName, state: LaneState, handlers: LaneHandlers): DomNode {
  const { h } = env.dom;
  const left = Math.max(0, state.page.total - state.page.tasks.length);
  return h(
    "section",
    { class: "mpw-lane", attrs: { "aria-labelledby": `mpw-lane-${lane}`, "data-lane": lane } },
    h(
      "header",
      { class: "mpw-section__head" },
      h("h3", { attrs: { id: `mpw-lane-${lane}` } }, LANE_TITLES[lane]),
      h("span", { class: "mpw-count" }, String(state.page.total)),
    ),
    h("p", { class: "mpw-hint" }, LANE_HINTS[lane]),
    state.page.tasks.length === 0
      ? empty(env, "Nothing here.")
      : h("ul", { class: "mpw-list" }, ...state.page.tasks.map((task) => taskRow(env, task, { project: false }))),
    state.failed === null ? null : h("p", { class: "mpw-error", attrs: { role: "alert" } }, state.failed),
    state.page.has_more
      ? h(
          "button",
          {
            class: "mpw-button",
            attrs: { type: "button", ...(state.loading ? { disabled: "", "aria-busy": "true" } : {}) },
            on: { click: () => handlers.loadMore(lane) },
          },
          state.loading ? "Loading…" : `Load more (${left} left)`,
        )
      : null,
  );
}

export function projectHeader(env: Env, project: ProjectView): DomNode {
  const { h } = env.dom;
  return h(
    "section",
    { class: "mpw-section mpw-project-head", attrs: { "aria-labelledby": "mpw-project-name" } },
    h("h1", { class: "mpw-title", attrs: { id: "mpw-project-name" } }, project.name),
    h(
      "p",
      { class: "mpw-row__meta" },
      `${project.id} · ${plural(project.ruleset.count, "rule")} in effect · ruleset ${project.ruleset.hash.replace("sha256:", "").slice(0, 10)}`,
    ),
    project.ruleset.forks.length === 0
      ? null
      : h(
          "p",
          { class: "mpw-notice", attrs: { role: "status" } },
          `Unresolved fork: ${project.ruleset.forks.join(", ")} has more than one newer version.`,
        ),
    project.ignored.length === 0
      ? null
      : h(
          "p",
          { class: "mpw-notice", attrs: { role: "status" } },
          `${plural(project.ignored.length, "task")} without a valid status ${project.ignored.length === 1 ? "is" : "are"} not on the board: ${project.ignored.join(", ")}.`,
        ),
  );
}
