import { keepScroll, makeDom, type Child, type DomEvent, type DomNode, type MountTarget } from "./dom.ts";
import { codeOf } from "./format.ts";
import { createTranslator, type Translator } from "./i18n.ts";
import { banner, button, emptyState, listCard } from "./kit/primitives.ts";
import { agentSettings, agentsPanel } from "./screens/agents.ts";
import { fid as fidAttr, heading, TABS, type Env, type Nav, type TabName } from "./screens/common.ts";
import { connectionsScreen, type ConnectionsTab } from "./screens/connections.ts";
import { projectRows, renderHome } from "./screens/home.ts";
import { renderInbox, type FilterProject } from "./screens/inbox.ts";
import { initScreen } from "./screens/init.ts";
import { ledgerScreen } from "./screens/ledger.ts";
import { createGate } from "./screens/panel.ts";
import { LANE_ORDER, projectIntro, renderBoard, type LaneState } from "./screens/projects.ts";
import { renderRules, rulesIntro, type RulesState } from "./screens/rules.ts";
import { ruleEditor, type RuleEditor } from "./screens/rule-editor.ts";
import { sessionScreen, sessionsScreen } from "./screens/sessions.ts";
import { aboutSettings, dataSettings, SETTINGS_TABS, type SettingsTab } from "./screens/settings.ts";
import { workspaceProjects } from "./screens/workspace-projects.ts";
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
import type { ListedProject } from "./workspace-types.ts";

const PAGE_SIZE = 5;
const DEFAULT_REFRESH_MS = 15_000;
const DEFAULT_EVAL_POLL_MS = 2_000;
const DEFAULT_WORKSPACE_POLL_MS = 2_500;

type ProjectTab = "tasks" | "rules";

/** Where the person is. It lives in memory only: the address never carries an id. */
type View =
  | { readonly name: TabName }
  | { readonly name: "session"; readonly id: string }
  | { readonly name: "init"; readonly id: string }
  | { readonly name: "project"; readonly id: string; readonly tab: ProjectTab }
  | { readonly name: "task"; readonly project: string; readonly key: string };

function viewKey(view: View): string {
  switch (view.name) {
    case "project":
      return `project:${view.id}:${view.tab}`;
    case "task":
      return `task:${view.key}`;
    case "session":
    case "init":
      return `${view.name}:${view.id}`;
    default:
      return view.name;
  }
}

function isTab(view: View): view is { readonly name: TabName } {
  return (TABS as readonly string[]).includes(view.name);
}

/** The tab a view belongs to. */
function sectionOf(view: View): TabName {
  if (isTab(view)) {
    return view.name;
  }
  return view.name === "session" ? "sessions" : "projects";
}

/** A screen that loads and refreshes its own data. */
interface OwnScreen {
  readonly key: string;
  readonly node: DomNode;
  redraw?(): void;
  destroy(): void;
}

interface ProjectState {
  /** The id this board was asked for; the daemon may answer with the id in the log. */
  readonly asked: string;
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
 * destination title is drawn. Seven tabs lead into a project (Tasks and Rules), one task, one
 * session and the initialization of a folder. Where the person is stays in memory; the address never changes.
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
  const workspace = client.operator?.workspace;
  const workspacePollMs = options.workspacePollMs ?? DEFAULT_WORKSPACE_POLL_MS;
  const gate = createGate(options.credential);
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
  /** The screen of the open view, when it keeps its own data. Lives until the view is left. */
  let own: OwnScreen | undefined;
  let setup: ReturnType<typeof agentsPanel> | undefined;
  let rulesEditor: RuleEditor | undefined;
  let settingsTab: SettingsTab = "agent";
  let connectionsTab: ConnectionsTab = "skills";
  let inboxProject = "";
  /** The project a new session was asked for, until the form has taken it. */
  let sessionProject: string | null = null;
  let listed: readonly ListedProject[] = [];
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
      names.set(project.asked, project.view.name);
    }
    // The name on the owner's list wins where it can only mean one board.
    for (const item of listed) {
      names.set(item.id, item.name);
      if (item.topics.length === 1) {
        names.set(item.topics[0] ?? item.id, item.name);
      }
    }
  }

  function filterProjects(): FilterProject[] {
    return listed.length > 0
      ? listed.filter((item) => item.state === "ready").map((item) => ({ id: item.id, name: item.name, ids: item.topics }))
      : (home?.projects ?? []).map((item) => ({ id: item.id, name: item.name, ids: [] }));
  }

  // ------------------------------------------------------------ navigation

  const nav: Nav = {
    openProject: (id, from) => go({ name: "project", id, tab: "tasks" }, from),
    openTask: (key, from) => go({ name: "task", project: key.split("/")[0] ?? "", key }, from),
    openRules: (id, from) => go({ name: "project", id, tab: "rules" }, from),
    openSession: (id, from) => go({ name: "session", id }, from),
    openInit: (id, from) => go({ name: "init", id }, from),
    newSession: (id, from) => {
      sessionProject = id;
      go({ name: "sessions" }, from);
    },
    openTab: (tab, from) => {
      if (tab === "settings") {
        settingsTab = "agent";
      }
      go({ name: tab }, from);
    },
    back: () => goUp(),
  };

  function parentOf(current: View): View | null {
    switch (current.name) {
      case "task":
        return { name: "project", id: current.project, tab: "tasks" };
      case "project":
      case "init":
        return { name: "projects" };
      case "session":
        return { name: "sessions" };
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

  function dropScreens(): void {
    own?.destroy();
    own = undefined;
    setup?.destroy();
    setup = undefined;
    rulesEditor?.destroy();
    rulesEditor = undefined;
  }

  function move(next: View, focus: Focus): void {
    actions?.destroy();
    actions = undefined;
    chat?.destroy();
    chat = undefined;
    dropScreens();
    view = next;
    pending = focus;
    failure = null;
    updatedAt = null;
    signature = "";
    // The board of a project stays in memory while the person is in it or in one of its tasks,
    // so coming back shows it at once, and an action on a task can update it.
    const same = view.name === "project" ? view.id : view.name === "task" ? view.project : null;
    project = same !== null && (project?.view.id === same || project?.asked === same) ? project : null;
    detail = null;
    loading = true;
    render();
    void load();
  }

  function switchTab(next: TabName): void {
    if (view.name === next) {
      return;
    }
    move({ name: next }, { kind: "fid", id: `tab:${next}` });
  }

  function switchSettingsTab(next: SettingsTab): void {
    if (settingsTab === next) {
      return;
    }
    settingsTab = next;
    dropScreens();
    pending = { kind: "fid", id: `subtab:${next}` };
    render();
  }

  function switchConnectionsTab(next: ConnectionsTab): void {
    if (connectionsTab === next) {
      return;
    }
    connectionsTab = next;
    own?.redraw?.();
    pending = { kind: "fid", id: `subtab:${next}` };
    render();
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
      asked: id,
      view,
      lanes,
      rules: previous?.rules ?? { mode: "list", selected: null },
      budget: previous?.budget ?? { value: null, failed: null },
    };
  }

  function ownsData(current: View): boolean {
    switch (current.name) {
      case "sessions":
      case "connections":
      case "ledger":
      case "settings":
      case "session":
      case "init":
        return true;
      case "projects":
        return workspace !== undefined;
      default:
        return false;
    }
  }

  async function load(): Promise<void> {
    const mine = ++generation;
    const wanted = view;
    loading = true;
    let next = "";
    try {
      if (ownsData(wanted)) {
        // The screen loads its own data, with the operator's credential.
        loading = false;
        failure = null;
        return;
      }
      if (isTab(wanted)) {
        const [value, projects] = await Promise.all([client.home(), workspace?.listed().catch(() => []) ?? []]);
        if (disposed || mine !== generation) {
          return;
        }
        home = value;
        listed = projects;
        next = JSON.stringify([{ ...value, generated_at_ms: 0 }, projects]);
      } else if (wanted.name === "project") {
        const value = await loadProject(wanted.id, project !== null && (project.asked === wanted.id || project.view.id === wanted.id) ? project : null);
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
      } else if (wanted.name === "task") {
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
      void loadProject(board.asked, board)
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
    // A token typed once on a workspace screen also opens the other operator screens.
    const credential = options.credential ?? (gate.open() ? gate.current : undefined);
    return {
      dom,
      i18n,
      get now() {
        return clock();
      },
      nav,
      projectName,
      active: () => doc.activeElement ?? null,
      drawn: () => settleFocus(true),
      ...(credential === undefined ? {} : { credential }),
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
    } else if (view.name === "session") {
      trail.push({ label: i18n.t("nav.sessions"), to: { name: "sessions" } });
      trail.push({ label: i18n.t("session.title"), to: null });
    } else if (view.name === "init") {
      trail.push({ label: i18n.t("crumbs.projects"), to: { name: "projects" } });
      trail.push({ label: i18n.t("init.start"), to: null });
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
    if (ownsData(view)) {
      return true;
    }
    switch (view.name) {
      case "home":
      case "projects":
      case "inbox":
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
    if (ownsData(view)) {
      return ownBody(e);
    }
    if (view.name === "home" && home !== null) {
      if (workspace !== undefined) {
        setup ??= agentsPanel(e, gate, workspace, { setup: true, pollMs: workspacePollMs });
      }
      return [setup?.node, ...renderHome(e, home)];
    }
    if (view.name === "inbox" && home !== null) {
      return renderInbox(e, home, filterProjects(), inboxProject, (id) => {
        inboxProject = id;
        render();
      });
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

  /** Makes the screen of this view once, and keeps it until the view is left. */
  function keep(key: string, make: () => Omit<OwnScreen, "key">): DomNode {
    if (own?.key !== key) {
      own?.destroy();
      own = { ...make(), key };
    }
    return own.node;
  }

  function evalBody(e: Env): DomNode {
    const api = client.operator?.eval;
    if (api === undefined) {
      return emptyState(dom, { title: i18n.t("eval.noClient.title"), body: i18n.t("eval.noClient.body") });
    }
    evaluation ??= evalStudio(e, api, { pollMs: options.evalPollMs ?? DEFAULT_EVAL_POLL_MS, activeElement: () => doc.activeElement });
    return evaluation.node;
  }

  function ownBody(e: Env): Child[] {
    const key = viewKey(view);
    const api = workspace;
    const subtabs = <T extends string>(label: string, items: readonly { id: T; label: string }[], current: T, select: (id: T) => void): DomNode =>
      tabList(
        label,
        items.map((item) => ({ id: `subtab:${item.id}`, label: item.label, selected: item.id === current, select: () => select(item.id) })),
        "mpw-tab mpw-tab--sub",
      );
    if (view.name === "settings") {
      const bar = [
        heading(e, "h2", "mpw-settings-title", i18n.t("nav.settings"), "ui2-h2"),
        subtabs(
          i18n.t("settings.sections"),
          SETTINGS_TABS.map((id) => ({ id, label: i18n.t(id === "eval" ? "nav.eval" : `settings.${id}`) })),
          settingsTab,
          switchSettingsTab,
        ),
      ];
      const tab = settingsTab;
      if (tab === "eval") {
        return [...bar, evalBody(e)];
      }
      if (api === undefined) {
        return [...bar, noClient()];
      }
      return [
        ...bar,
        keep(`${key}:${tab}`, () =>
          tab === "agent"
            ? agentSettings(e, gate, api, workspacePollMs)
            : tab === "data" ? dataSettings(e, gate, api, options.desktop) : aboutSettings(e, gate, api)),
      ];
    }
    if (api === undefined) {
      return [noClient()];
    }
    const pollMs = workspacePollMs;
    const now = view;
    switch (now.name) {
      case "projects":
        return [keep(key, () => workspaceProjects(e, gate, api, {
          pollMs, home: () => client.home(), ...(options.desktop === undefined ? {} : { desktop: options.desktop }),
        }))];
      case "sessions":
        return [keep(key, () => {
          const asked = sessionProject;
          sessionProject = null;
          return sessionsScreen(e, gate, client, api, { pollMs, project: asked });
        })];
      case "session":
        return [keep(key, () => sessionScreen(e, gate, api, now.id, pollMs))];
      case "init":
        return [keep(key, () => initScreen(e, gate, api, now.id, pollMs))];
      case "ledger":
        return [keep(key, () => ledgerScreen(e, gate, api, pollMs))];
      case "connections":
        return [
          subtabs(
            i18n.t("connections.sections"),
            [{ id: "skills", label: i18n.t("connections.skills") }, { id: "mcp", label: i18n.t("connections.mcp") }],
            connectionsTab,
            switchConnectionsTab,
          ),
          keep(key, () => connectionsScreen(e, gate, api, { pollMs, tab: () => connectionsTab })),
        ];
      default:
        return [];
    }
  }

  function noClient(): DomNode {
    return emptyState(dom, { title: i18n.t("workspace.noClient.title"), body: i18n.t("workspace.noClient.body") });
  }

  function editorOf(e: Env, state: ProjectState): RuleEditor | undefined {
    if (workspace === undefined) {
      return undefined;
    }
    rulesEditor ??= ruleEditor(e, gate, workspace, state.asked, {
      tasks: () => LANE_ORDER.filter((lane) => lane !== "last_done").flatMap((lane) => project?.lanes[lane].page.tasks ?? []),
      saved: (key) => {
        if (project !== null) {
          project.rules.selected = key;
          project.rules.mode = "list";
        }
        void load();
      },
    });
    return rulesEditor;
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
    const editor = tab === "rules" ? editorOf(e, state) : undefined;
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
            ...(editor === undefined ? {} : { editor }),
          });
    if (tab === "tasks" && client.operator?.chat) {
      chat ??= projectChat(e, state.view.id, client.operator.chat);
    }
    const start = workspace === undefined || tab !== "tasks"
      ? null
      : h("div", { class: "mpw-row-tags" }, button(dom, {
          label: i18n.t("session.new"),
          variant: "primary",
          size: "sm",
          attrs: fidAttr("project-session"),
          onClick: () => nav.newSession(state.asked, "project-session"),
        }));
    return [...(tab === "tasks" ? projectIntro(e, state.view) : rulesIntro(e, state.view)), start, sub,
      tab === "tasks" ? chat?.node : null, ...content];
  }

  function activeFid(): string | null {
    const active = doc.activeElement;
    return active === undefined || active === null ? null : active.getAttribute("data-fid");
  }

  /** Moves focus to what was asked for, and drops the wish when the view is complete without it. */
  function settleFocus(complete: boolean): void {
    const focus = pending;
    if (focus.kind === "keep" || disposed) {
      return;
    }
    const target =
      focus.kind === "heading"
        ? (root.querySelector('[data-heading="true"]') ?? root.querySelector("h2"))
        : root.querySelector(`[data-fid="${focus.id}"]`);
    // The new view may still be loading: keep the wish until what it names is on screen.
    if (target !== null || complete) {
      pending = { kind: "keep" };
    }
    target?.focus();
  }

  function render(): void {
    if (disposed) {
      return;
    }
    const keepFid = activeFid();
    const active = doc.activeElement;
    const section = sectionOf(view);
    const restoreScroll = keepScroll(root);
    const chrome = [
      embedded
        ? null
        : h("header", { class: "mpw-header" }, h("p", { class: "mpw-wordmark" }, i18n.t("standalone.title"))),
      tabList(
        i18n.t("nav.label"),
        TABS.map((name) => ({
          id: `tab:${name}`,
          label: i18n.t(`nav.${name}`),
          selected: section === name,
          select: () => (isTab(view) ? switchTab(name) : goTo({ name })),
        })),
        "mpw-tab",
      ),
      crumbs(),
      notice(),
      h("div", { class: "mpw-content", attrs: { id: "mpw-main", "aria-live": "off" } }, ...body()),
      statusLine,
    ];
    root.replaceChildren(...chrome.filter((part): part is DomNode => part !== null));
    restoreScroll();
    renderStatus();
    if (pending.kind !== "keep") {
      settleFocus(isReady() && !ownsData(view));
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
    dropScreens();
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
      dropScreens();
      i18n = createTranslator(locale, options.messages);
      pending = { kind: "keep" };
      evaluation?.rebind(env());
      render();
    },
  };
}

