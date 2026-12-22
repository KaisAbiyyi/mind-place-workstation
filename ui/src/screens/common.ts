import type { Dom, DomNode } from "../dom.ts";
import { codeOf, describeWarning, formatAge, formatDuration, statusLabel } from "../format.ts";
import type { Translator } from "../i18n.ts";
import { tag } from "../kit/primitives.ts";
import type { TaskItem, TaskStatus } from "../types.ts";

/** The main tabs, in the order they are shown. */
export const TABS = ["home", "projects", "sessions", "inbox", "connections", "ledger", "settings"] as const;
export type TabName = (typeof TABS)[number];

/** Where the person can go from a screen. Each call may name the element that asked, so focus
 * can come back to it. */
export interface Nav {
  openProject(id: string, from?: string): void;
  openTask(key: string, from?: string): void;
  openRules(project: string, from?: string): void;
  /** The terminal of one session. */
  openSession(id: string, from?: string): void;
  /** The initialization of a project that has no store yet. */
  openInit(id: string, from?: string): void;
  /** The session list, with a new session for `project` already started on the form. */
  newSession(project: string, from?: string): void;
  openTab(tab: TabName, from?: string): void;
  /** Goes back one step (the breadcrumb and the Back button both end here). */
  back(): void;
}

export interface Env {
  readonly dom: Dom;
  readonly i18n: Translator;
  readonly now: number;
  readonly nav: Nav;
  /** The element that has keyboard focus, if it is one of ours. */
  active(): DomNode | null;
  /** A screen with its own data has drawn it: the app may now move the focus there. */
  drawn(): void;
  /** Names a project for display; falls back to its id. */
  projectName(id: string): string;
  /** The host-supplied operator credential (see `MountOptions.credential`); absent when typed. */
  readonly credential?: () => Promise<string>;
}

/** A page heading the app moves focus to after navigating. */
export function heading(env: Env, level: "h1" | "h2", id: string, text: string, className = "ui2-h1"): DomNode {
  return env.dom.h(level, { class: className, attrs: { id, tabindex: -1, "data-heading": "true" } }, text);
}

/** `data-fid` marks an element focus can be restored to after a redraw or a Back. */
export function fid(key: string): Readonly<Record<string, string>> {
  return { "data-fid": key };
}

const HOT_STATUSES: readonly TaskStatus[] = ["review", "blocked"];

export function warningTags(env: Env, task: Pick<TaskItem, "status" | "warnings">): DomNode[] {
  return task.warnings.map((warning) => {
    const { tag: word, detail } = describeWarning(env.i18n, warning, task.status);
    return env.dom.h(
      "span",
      { class: "ui2-tag ui2-tag-warn", attrs: { title: detail, "data-warning": warning.code } },
      word,
      env.dom.h("span", { class: "mpw-visually-hidden" }, `: ${detail}`),
    );
  });
}

export function statusTag(env: Env, status: TaskStatus): DomNode {
  return tag(env.dom, statusLabel(env.i18n, status), HOT_STATUSES.includes(status) ? "warn" : "default");
}

/** The facts that matter for a task's status, as one quiet line. */
export function taskFacts(env: Env, task: TaskItem): string {
  const { i18n, now } = env;
  const facts: string[] = [];
  if (task.owner !== null) {
    facts.push(i18n.t("task.meta.owner", { owner: task.owner }));
  }
  if (task.since_ms !== null && task.status !== "ready" && task.status !== "done") {
    facts.push(
      i18n.t("task.meta.since", {
        status: statusLabel(i18n, task.status),
        age: formatDuration(i18n, now - task.since_ms),
      }),
    );
  }
  if (task.status === "ready" && task.owner === null && task.since_ms !== null) {
    facts.push(i18n.t("task.meta.free", { age: formatDuration(i18n, now - task.since_ms) }));
  }
  if (task.status === "done" && task.completed_at_ms !== null) {
    facts.push(i18n.t("task.meta.finished", { age: formatAge(i18n, task.completed_at_ms, now) }));
  }
  if (task.open_questions > 0) {
    facts.push(i18n.t("task.meta.questions", { count: task.open_questions }));
  }
  if (task.depends_on.length > 0 && task.status === "blocked") {
    facts.push(i18n.t("task.meta.waiting", { count: task.depends_on.length }));
  }
  return facts.join(" · ");
}

export { codeOf };
