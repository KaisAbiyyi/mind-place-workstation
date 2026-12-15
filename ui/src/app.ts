import { makeDom, type Child, type DomEvent, type DomNode, type MountTarget } from "./dom.ts";
import { codeOf } from "./format.ts";
import { createTranslator, type Translator } from "./i18n.ts";
import { banner, emptyState, listCard } from "./kit/primitives.ts";
import { fid as fidAttr, type Env, type Nav } from "./screens/common.ts";
import { projectRows, renderHome } from "./screens/home.ts";
import { LANE_ORDER, projectIntro, renderBoard, type LaneState } from "./screens/projects.ts";
import { renderRules, rulesIntro, type RulesState } from "./screens/rules.ts";
import { notFound, renderTask } from "./screens/task.ts";
import { taskActions } from "./screens/actions.ts";
import { projectChat } from "./screens/chat.ts";
import { evalStudio } from "./screens/eval.ts";
import type {
  DaemonClient,
  HomeView,
  LaneName,
  LanePage,
  Locale,
  MountHandle,
  MountOptions,
  ProjectView,
  RuleBudget,
  TaskDetail,
} from "./types.ts";

const PAGE_SIZE = 5;
const DEFAULT_REFRESH_MS = 15_000;
const DEFAULT_EVAL_POLL_MS = 2_000;

type ProjectTab = "tasks" | "rules";

/** Where the person is. It lives in memory only: the address never carries an id. */
type View =
  | { readonly name: "home" }
  | { readonly name: "projects" }
  | { readonly name: "eval" }
  | { readonly name: "project"; readonly id: string; readonly tab: ProjectTab }
  | { readonly name: "task"; readonly project: string; readonly key: string };

function viewKey(view: View): string {
  switch (view.name) {
    case "project":
      return `project:${view.id}:${view.tab}`;
    case "task":
      return `task:${view.key}`;
    default:
      return view.name;
  }
}

interface ProjectState {
  readonly view: ProjectView;
  readonly lanes: Record<LaneName, LaneState>;
  readonly rules: RulesState;
  budget: { value: RuleBudget | null; failed: string | null };
}

type Focus = { readonly kind: "heading" } | { readonly kind: "fid"; readonly id: string } | { readonly kind: "keep" };

/**
 * Mounts the Mind Place Workstation content into `el`, bound to `client`.
 *
 * It is content for a host shell: by default no sidebar, top bar, search, theme button or
 * destination title is drawn. Two tabs (Home and Projects) lead into a project (Tasks and
 * Rules) and into one task. Where the person is stays in memory; the address never changes.
 * Everything shown is built with text nodes, so text from the project log cannot become
 * markup. `destroy()` removes the listener, the refresh timer and all the DOM.
 */
export function mount(el: MountTarget, client: DaemonClient, options: MountOptions = {}): MountHandle {
  const doc = el.ownerDocument;
  const dom = makeDom(doc);
  const { h } = dom;
  const clock = options.now ?? Date.now;
  const refreshMs = options.refreshMs ?? DEFAULT_REFRESH_MS;
  const embedded = options.embedded ?? true;
  let locale: Locale = options.locale ?? "id";
  let i18n: Translator = createTranslator(locale, options.messages);

  let disposed = false;
  let generation = 0;
  let view: View = { name: "home" };
  let home: HomeView | null = null;
  let project: ProjectState | null = null;
  let detail: { readonly value: TaskDetail | null } | null = null;
  let failure: string | null = null;
  let loading = true;
  let updatedAt: number | null = null;
  let signature = "";
  let pending: Focus = { kind: "keep" };
  let timer: ReturnType<typeof setInterval> | undefined;
  let actions: ReturnType<typeof taskActions> | undefined;
  let chat: ReturnType<typeof projectChat> | undefined;
  /** Kept across tab switches: the credential and the open drafts live in it. */
  let evaluation: ReturnType<typeof evalStudio> | undefined;
  /** The element that opened the next view, per view, so going back returns focus to it. */
  const triggers = new Map<string, string>();
  const names = new Map<string, string>();

  const root = h("div", { class: "ui2-root mpw-app", attrs: { "data-mpw": "workstation" } });
  el.replaceChildren(root);

  function projectName(id: string): string {
    return names.get(id) ?? id;
  }

  function rememberNames(): void {
    for (const item of home?.projects ?? []) {
      names.set(item.id, item.name);
    }
    if (project !== null) {
      names.set(project.view.id, project.view.name);
    }
  }

  // ------------------------------------------------------------ navigation

  const nav: Nav = {
    openProject: (id, from) => go({ name: "project", id, tab: "tasks" }, from),
    openTask: (key, from) => go({ name: "task", project: key.split("/")[0] ?? "", key }, from),
    openRules: (id, from) => go({ name: "project", id, tab: "rules" }, from),
    back: () => goUp(),
  };

  function parentOf(current: View): View | null {
    switch (current.name) {
      case "task":
        return { name: "project", id: current.project, tab: "tasks" };
      case "project":
        return { name: "projects" };
      default:
        return null;
    }
  }

  /** A drill-down: remembers what opened it and puts focus on the new heading. */
  function go(next: View, from?: string): void {
    if (disposed || viewKey(next) === viewKey(view)) {
      return;
    }
    if (from !== undefined) {
      triggers.set(viewKey(view), from);
    }
    move(next, { kind: "heading" });
  }

  /** Goes to an ancestor: focus returns to whatever opened the way down from it. */
  function goTo(next: View): void {
    const trigger = triggers.get(viewKey(next));
    move(next, trigger === undefined ? { kind: "heading" } : { kind: "fid", id: trigger });
  }

  function goUp(): void {
    const parent = parentOf(view);
    if (parent !== null) {
      goTo(parent);
    }
  }

  function move(next: View, focus: Focus): void {
    actions?.destroy();
    actions = undefined;
    chat?.destroy();
    chat = undefined;
    view = next;
    pending = focus;
    failure = null;
    signature = "";
    // The board of a project stays in memory while the person is in it or in one of its tasks,
    // so coming back shows it at once, and an action on a task can update it.
    const same = view.name === "project" ? view.id : view.name === "task" ? view.project : null;
    project = same !== null && project?.view.id === same ? project : null;
    detail = null;
    loading = true;
    render();
    void load();
  }

  function switchTab(next: "home" | "projects" | "eval"): void {
    if (view.name === next) {
      return;
    }
    move({ name: next }, { kind: "fid", id: `tab:${next}` });
  }

  function switchProjectTab(tab: ProjectTab): void {
    if (view.name !== "project" || view.tab === tab) {
      return;
    }
    const keep = project;
    view = { ...view, tab };
    pending = { kind: "fid", id: `subtab:${tab}` };
    if (keep === null) {
      loading = true;
    }
    render();
    void load();
  }

  const onKey = (event: DomEvent): void => {
    const tag = doc.activeElement?.tagName?.toLowerCase();
    if (event.key === "Escape" && !event.defaultPrevented && tag !== "input" && tag !== "textarea"
      && tag !== "select" && parentOf(view) !== null) {
      event.preventDefault();
      goUp();
    }
  };
  el.addEventListener("keydown", onKey);

  // ------------------------------------------------------------ data

  async function loadProject(id: string, previous: ProjectState | null): Promise<ProjectState> {
    const view = await client.project(id);
    const lanes = {} as Record<LaneName, LaneState>;
    await Promise.all(
      LANE_ORDER.map(async (lane) => {
        const wanted = Math.max(PAGE_SIZE, previous?.lanes[lane].shown ?? PAGE_SIZE);
        let page: LanePage = view.lanes[lane];
        // Keep the pages the person already asked for across refreshes.
        if (wanted > PAGE_SIZE && page.total > PAGE_SIZE) {
          page = await client.lane(id, lane, 0, wanted);
        }
        lanes[lane] = { page, shown: wanted, loading: false, failed: null };
      }),
    );
    return {
      view,
      lanes,
      rules: previous?.rules ?? { mode: "list", selected: null },
      budget: previous?.budget ?? { value: null, failed: null },
    };
  }

  async function load(): Promise<void> {
    const mine = ++generation;
    const wanted = view;
    loading = true;
    let next = "";
    try {
      if (wanted.name === "eval") {
        // The screen loads its own data, with the operator's credential.
        loading = false;
        failure = null;
        return;
      }
      if (wanted.name === "home" || wanted.name === "projects") {
        const value = await client.home();
        if (disposed || mine !== generation) {
          return;
        }
        home = value;
        next = JSON.stringify(value);
      } else if (wanted.name === "project") {
        const value = await loadProject(wanted.id, project?.view.id === wanted.id ? project : null);
        if (wanted.tab === "rules") {
          try {
            value.budget = { value: await client.ruleBudget(wanted.id), failed: null };
          } catch (err) {
            value.budget = { value: null, failed: err instanceof Error ? err.message : String(err) };
          }
        }
        if (disposed || mine !== generation) {
          return;
        }
        project = value;
        const { generated_at_ms: _generated, ...stableView } = value.view;
        next = JSON.stringify([stableView, value.lanes, value.budget]);
      } else {
        let value: TaskDetail | null = null;
        try {
          value = await client.task(wanted.project, wanted.key);
        } catch (err) {
          // A missing task is an answer, not an outage.
          if (!/status 400|status 404/.test(err instanceof Error ? err.message : String(err))) {
            throw err;
          }
        }
        if (disposed || mine !== generation) {
          return;
        }
        detail = { value };
        next = JSON.stringify(value);
      }
      failure = null;
      updatedAt = clock();
    } catch (err) {
      if (disposed || mine !== generation) {
        return;
      }
      failure = err instanceof Error ? err.message : String(err);
      next = `error:${failure}`;
    }
    loading = false;
    rememberNames();
    if (next === signature && pending.kind === "keep") {
      renderStatus();
      return;
    }
    signature = next;
    render();
  }

  /** After an action changed a task: reload it, and the project board it belongs to. */
  function refreshAfterAction(): void {
    void load();
    const board = project;
    if (view.name === "task" && board !== null && board.view.id === view.project) {
      void loadProject(board.view.id, board)
        .then((next) => {
          if (!disposed && project?.view.id === next.view.id) project = next;
        })
        .catch(() => undefined);
    }
  }

  async function loadMore(state: ProjectState, lane: LaneName): Promise<void> {
    const lanes = state.lanes[lane];
    if (lanes.loading) {
      return;
    }
    lanes.loading = true;
    lanes.failed = null;
    pending = { kind: "keep" };
    render();
    const want = lanes.shown + PAGE_SIZE;
    try {
      const page = await client.lane(state.view.id, lane, 0, want);
      if (disposed) {
        return;
      }
      lanes.page = page;
      lanes.shown = want;
    } catch (err) {
      if (disposed) {
        return;
      }
      lanes.failed = err instanceof Error ? err.message : String(err);
    }
    lanes.loading = false;
    render();
  }

  // ------------------------------------------------------------ drawing

  const statusLine = h("p", { class: "mpw-status", attrs: { role: "status", "aria-live": "polite" } });

  function renderStatus(): void {
    statusLine.textContent =
      updatedAt === null
        ? ""
        : failure === null
          ? i18n.t("status.updated", { time: i18n.time(updatedAt) })
          : i18n.t("status.offline", { time: i18n.time(updatedAt) });
  }

  function env(): Env {
    return {
      dom,
      i18n,
      now: clock(),
      nav,
      projectName,
      ...(options.credential === undefined ? {} : { credential: options.credential }),
    };
  }

  function tabButton(
    id: string,
    label: string,
    selected: boolean,
    onSelect: () => void,
    siblings: () => DomNode[],
    className = "mpw-tab",
  ): DomNode {
    return h(
      "button",
      {
        class: className,
        attrs: {
          type: "button",
          role: "tab",
          "aria-selected": String(selected),
          tabindex: selected ? 0 : -1,
          ...fidAttr(id),
        },
        on: {
          click: onSelect,
          keydown: (event: DomEvent) => {
            const step = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
            if (step === 0) {
              return;
            }
            event.preventDefault();
            const all = siblings();
            const at = all.findIndex((node) => node.getAttribute("data-fid") === id);
            all[(at + step + all.length) % all.length]?.click();
          },
        },
      },
      label,
    );
  }

  function tabList(label: string, items: readonly { id: string; label: string; selected: boolean; select: () => void }[], className: string): DomNode {
    const list: DomNode[] = [];
    const nodes = items.map((item) => tabButton(item.id, item.label, item.selected, item.select, () => list, className));
    list.push(...nodes);
    return h("div", { class: "mpw-tabs", attrs: { role: "tablist", "aria-label": label } }, ...nodes);
  }

  function crumbs(): DomNode | null {
    const trail: { label: string; to: View | null }[] = [];
    if (view.name === "project") {
      trail.push({ label: i18n.t("crumbs.projects"), to: { name: "projects" } });
      trail.push({ label: projectName(view.id), to: null });
    } else if (view.name === "task") {
      trail.push({ label: i18n.t("crumbs.projects"), to: { name: "projects" } });
      trail.push({ label: projectName(view.project), to: { name: "project", id: view.project, tab: "tasks" } });
      trail.push({ label: codeOf(view.key), to: null });
    } else {
      return null;
    }
    return h(
      "nav",
      { class: "ui2-breadcrumb", attrs: { "aria-label": i18n.t("crumbs.label") } },
      h(
        "ol",
        { class: "ui2-breadcrumb-list" },
        ...trail.map((item, index) => {
          const to = item.to;
          return h(
            "li",
            { class: "ui2-breadcrumb-item" },
            index === 0 ? null : h("span", { class: "mpw-crumb-sep", attrs: { "aria-hidden": "true" } }, "›"),
            to === null
              ? h("span", { class: "ui2-breadcrumb-current", attrs: { "aria-current": "page" } }, item.label)
              : h(
                  "button",
                  {
                    class: "ui2-breadcrumb-link mpw-crumb",
                    attrs: { type: "button", ...fidAttr(`crumb:${index}`) },
                    on: { click: () => goTo(to) },
                  },
                  item.label,
                ),
          );
        }),
      ),
    );
  }

  function notice(): DomNode | null {
    if (failure === null) {
      return null;
    }
    const ready = isReady();
    return banner(dom, {
      tone: ready ? "warn" : "danger",
      title: i18n.t(ready ? "state.staleTitle" : "state.errorTitle"),
      message: i18n.t("state.errorBody", { reason: failure }),
      actionLabel: i18n.t("state.retry"),
      onAction: () => void load(),
    });
  }

  function isReady(): boolean {
    switch (view.name) {
      case "eval":
        return true;
      case "home":
      case "projects":
        return home !== null;
      case "project":
        return project !== null;
      default:
        return detail !== null;
    }
  }

  function body(): Child[] {
    const e = env();
    if (!isReady()) {
      return failure === null
        ? [h("p", { class: "mpw-loading", attrs: { role: "status" } }, loading ? i18n.t("state.loading") : "")]
        : [];
    }
    if (view.name === "eval") {
      const api = client.operator?.eval;
      if (api === undefined) {
        return [emptyState(dom, { title: i18n.t("eval.noClient.title"), body: i18n.t("eval.noClient.body") })];
      }
      evaluation ??= evalStudio(e, api, { pollMs: options.evalPollMs ?? DEFAULT_EVAL_POLL_MS, activeElement: () => doc.activeElement });
      return [evaluation.node];
    }
    if (view.name === "home" && home !== null) {
      return renderHome(e, home);
    }
    if (view.name === "projects" && home !== null) {
      return [
        home.projects.length === 0
          ? emptyState(dom, { title: i18n.t("home.projects.empty.title"), body: i18n.t("home.projects.empty.body") })
          : listCard(dom, projectRows(e, home, "projects-row"), { "data-list": "projects" }),
      ];
    }
    if (view.name === "project" && project !== null) {
      return renderProject(e, project, view.tab);
    }
    if (view.name === "task" && detail !== null) {
      if (detail.value === null) return [notFound(e)];
      if (client.operator !== undefined) {
        actions ??= taskActions(e, detail.value, client.operator, refreshAfterAction, render, () => doc.activeElement);
        actions.update(detail.value);
      }
      return actions?.sessionView ? [actions.node] : renderTask(e, detail.value, actions?.node);
    }
    return [];
  }

  function renderProject(e: Env, state: ProjectState, tab: ProjectTab): Child[] {
    const sub = tabList(
      i18n.t("tabs.project"),
      [
        { id: "subtab:tasks", label: i18n.t("tabs.tasks"), selected: tab === "tasks", select: () => switchProjectTab("tasks") },
        { id: "subtab:rules", label: i18n.t("tabs.rules"), selected: tab === "rules", select: () => switchProjectTab("rules") },
      ],
      "mpw-tab mpw-tab--sub",
    );
    const content =
      tab === "tasks"
        ? renderBoard(e, state.view, state.lanes, { loadMore: (lane) => void loadMore(state, lane) })
        : renderRules(e, state.view, state.rules, state.budget, {
            setMode: (mode) => {
              state.rules.mode = mode;
              pending = { kind: "keep" };
              render();
            },
            select: (key) => {
              state.rules.selected = key;
              pending = { kind: "keep" };
              render();
            },
          });
    if (tab === "tasks" && client.operator?.chat) {
      chat ??= projectChat(e, state.view.id, client.operator.chat);
    }
    return [...(tab === "tasks" ? projectIntro(e, state.view) : rulesIntro(e, state.view)), sub,
      tab === "tasks" ? chat?.node : null, ...content];
  }

  function activeFid(): string | null {
    const active = doc.activeElement;
    return active === undefined || active === null ? null : active.getAttribute("data-fid");
  }

  function render(): void {
    if (disposed) {
      return;
    }
    const keepFid = activeFid();
    const active = doc.activeElement;
    const top = view.name === "home" || view.name === "projects" || view.name === "eval";
    const section = view.name === "home" ? "home" : view.name === "eval" ? "eval" : "projects";
    const chrome = [
      embedded
        ? null
        : h("header", { class: "mpw-header" }, h("p", { class: "mpw-wordmark" }, i18n.t("standalone.title"))),
      tabList(
        i18n.t("nav.label"),
        [
          { id: "tab:home", label: i18n.t("nav.home"), selected: section === "home", select: () => switchTab("home") },
          { id: "tab:projects", label: i18n.t("nav.projects"), selected: section === "projects", select: () => switchTab("projects") },
          { id: "tab:eval", label: i18n.t("nav.eval"), selected: section === "eval", select: () => switchTab("eval") },
        ],
        "mpw-tab",
      ),
      top ? null : crumbs(),
      notice(),
      h("div", { class: "mpw-content", attrs: { id: "mpw-main", "aria-live": "off" } }, ...body()),
      statusLine,
    ];
    root.replaceChildren(...chrome.filter((part): part is DomNode => part !== null));
    renderStatus();
    const focus = pending;
    if (focus.kind !== "keep") {
      const target =
        focus.kind === "heading"
          ? (root.querySelector('[data-heading="true"]') ?? root.querySelector("h2"))
          : root.querySelector(`[data-fid="${focus.id}"]`);
      // The new view may still be loading: keep the wish until what it names is on screen.
      if (target !== null || isReady()) {
        pending = { kind: "keep" };
      }
      target?.focus();
    } else if (active && root.contains?.(active)) {
      active.focus();
    } else if (keepFid !== null) {
      root.querySelector(`[data-fid="${keepFid}"]`)?.focus();
    }
  }

  render();
  void load();
  if (refreshMs > 0) {
    timer = setInterval(() => {
      if (!loading) {
        void load();
      }
    }, refreshMs);
  }

  const destroy = (): void => {
    if (disposed) {
      return;
    }
    disposed = true;
    actions?.destroy();
    chat?.destroy();
    evaluation?.destroy();
    generation += 1;
    if (timer !== undefined) {
      clearInterval(timer);
    }
    el.removeEventListener("keydown", onKey);
    el.replaceChildren();
  };

  return {
    destroy,
    unmount: destroy,
    setLocale(next: Locale): void {
      if (disposed || next === locale) {
        return;
      }
      locale = next;
      actions?.destroy();
      actions = undefined;
      chat?.destroy();
      chat = undefined;
      i18n = createTranslator(locale, options.messages);
      pending = { kind: "keep" };
      evaluation?.rebind(env());
      render();
    },
  };
}

