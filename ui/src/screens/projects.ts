import type { DomNode } from "../dom.ts";
import { chainSummary, labelOf } from "./rules.ts";
import { codeOf } from "../format.ts";
import { button, emptyState, tag } from "../kit/primitives.ts";
import type { LaneName, LanePage, ProjectView, TaskItem } from "../types.ts";
import { fid, statusTag, taskFacts, type Env, warningTags } from "./common.ts";

/** The state of one lane on the project page. */
export interface LaneState {
  page: LanePage;
  /** How many tasks the person has asked to see. */
  shown: number;
  loading: boolean;
  failed: string | null;
}

export const LANE_ORDER: readonly LaneName[] = ["last_done", "now", "up_next"];

const LANE_KEYS = {
  last_done: { title: "lane.lastDone", hint: "lane.hint.lastDone" },
  now: { title: "lane.now", hint: "lane.hint.now" },
  up_next: { title: "lane.upNext", hint: "lane.hint.upNext" },
} as const;

export function taskCard(env: Env, task: TaskItem): DomNode {
  const { h } = env.dom;
  const meta = taskFacts(env, task);
  return h(
    "button",
    {
      class: task.status === "blocked" ? "mpw-tcard mpw-tcard--blocked" : "mpw-tcard",
      attrs: { type: "button", "data-task": task.key, ...fid(`task:${task.key}`) },
      on: { click: () => env.nav.openTask(task.key, `task:${task.key}`) },
    },
    h(
      "span",
      { class: "mpw-tcard__top" },
      h("span", { class: "mpw-code" }, codeOf(task.key)),
      h("span", { class: "mpw-tcard__tags" }, statusTag(env, task.status), ...warningTags(env, task)),
    ),
    h("span", { class: "mpw-tcard__title" }, task.title),
    meta === "" ? null : h("span", { class: "mpw-tcard__meta" }, meta),
  );
}

export interface LaneHandlers {
  loadMore(lane: LaneName): void;
}

export function renderLane(env: Env, lane: LaneName, state: LaneState, handlers: LaneHandlers): DomNode {
  const { h } = env.dom;
  const { i18n } = env;
  const keys = LANE_KEYS[lane];
  const left = Math.max(0, state.page.total - state.page.tasks.length);
  const titleId = `mpw-lane-${lane}`;
  return h(
    "section",
    { class: "mpw-lane", attrs: { "aria-labelledby": titleId, "data-lane": lane } },
    h(
      "div",
      { class: "mpw-lane__head" },
      h("h2", { class: "ui2-h2", attrs: { id: titleId } }, i18n.t(keys.title)),
      h("span", { class: "mpw-meta" }, i18n.t("lane.count", { shown: state.page.tasks.length, total: state.page.total })),
    ),
    h("p", { class: "mpw-meta" }, i18n.t(keys.hint)),
    state.page.tasks.length === 0
      ? h("p", { class: "mpw-meta", attrs: { "data-empty": "true" } }, i18n.t("lane.empty"))
      : h("div", { class: "mpw-lane__cards" }, ...state.page.tasks.map((task) => taskCard(env, task))),
    state.failed === null
      ? null
      : h("p", { class: "mpw-error", attrs: { role: "alert" } }, i18n.t("lane.failed", { reason: state.failed })),
    state.page.has_more
      ? button(env.dom, {
          label: state.loading ? i18n.t("lane.loading") : i18n.t("lane.more", { count: left }),
          variant: "ghost",
          disabled: state.loading,
          busy: state.loading,
          attrs: { "data-more": lane, ...fid(`more:${lane}`) },
          onClick: () => handlers.loadMore(lane),
        })
      : null,
  );
}

export function projectIntro(env: Env, project: ProjectView): DomNode[] {
  const { h } = env.dom;
  const { i18n } = env;
  const tasks = LANE_ORDER.reduce((sum, lane) => sum + project.lanes[lane].total, 0);
  return [
    h(
      "div",
      { class: "mpw-head" },
      h("h1", { class: "ui2-h1", attrs: { id: "mpw-title", tabindex: -1, "data-heading": "true" } }, project.name),
      h("p", { class: "ui2-lead" }, i18n.t("project.lead", { tasks, rules: project.ruleset.count })),
    ),
    project.ruleset.forks.length === 0
      ? null
      : h(
          "p",
          { class: "ui2-banner ui2-banner-warn", attrs: { role: "status" } },
          i18n.t("project.forks", { keys: [...new Set(project.ruleset.forks.map((key) => labelOf(project.chain, key)))].join(", ") }),
        ),
    project.ignored.length === 0
      ? null
      : h(
          "p",
          { class: "ui2-banner ui2-banner-warn", attrs: { role: "status" } },
          i18n.t("project.ignored", { count: project.ignored.length, keys: project.ignored.map(codeOf).join(", ") }),
        ),
  ].filter((node): node is DomNode => node !== null);
}

export function renderBoard(
  env: Env,
  project: ProjectView,
  lanes: Readonly<Record<LaneName, LaneState>>,
  handlers: LaneHandlers,
): DomNode[] {
  const { h } = env.dom;
  const { i18n } = env;
  const tasks = LANE_ORDER.reduce((sum, lane) => sum + project.lanes[lane].total, 0);
  const latest = chainSummary(project.chain);
  return [
    tasks === 0
      ? emptyState(env.dom, { title: i18n.t("project.empty.title"), body: i18n.t("project.empty.body") })
      : h("div", { class: "mpw-lanes" }, ...LANE_ORDER.map((lane) => renderLane(env, lane, lanes[lane], handlers))),
    h(
      "button",
      {
        class: "mpw-rules-card",
        attrs: { type: "button", "data-open": "rules", ...fid("rules-card") },
        on: { click: () => env.nav.openRules(project.id, "rules-card") },
      },
      h(
        "span",
        { class: "mpw-rules-card__text" },
        h("span", { class: "ui2-list-row-title" }, i18n.t("rulesCard.title", { count: project.ruleset.count })),
        h("span", { class: "ui2-list-row-meta" }, i18n.t("rulesCard.body")),
        latest === null
          ? null
          : h("span", { class: "ui2-list-row-meta" }, i18n.t("rulesCard.latest", { clause: latest.label, title: latest.title })),
      ),
      tag(env.dom, i18n.t("rulesCard.open")),
    ),
  ];
}
