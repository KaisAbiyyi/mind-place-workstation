import { renderChain, type ChainMode } from "./chain.ts";
import { makeDom, type Child, type DomEvent, type DomNode, type MountTarget } from "./dom.ts";
import type {
  DaemonClient,
  HomeView,
  LaneName,
  LanePage,
  MountHandle,
  MountOptions,
  ProjectView,
} from "./types.ts";
import {
  LANE_ORDER,
  projectHeader,
  renderHome,
  renderLane,
  type Env,
  type LaneState,
} from "./views.ts";

const PAGE_SIZE = 5;
const DEFAULT_REFRESH_MS = 15_000;

type Route = { readonly name: "home" } | { readonly name: "project"; readonly id: string };

export function parseRoute(hash: string): Route {
  const match = /^#\/p\/([a-z0-9-]{1,64})\/?$/.exec(hash);
  const id = match?.[1];
  return id === undefined ? { name: "home" } : { name: "project", id };
}

function hashOf(route: Route): string {
  return route.name === "home" ? "#/" : `#/p/${route.id}`;
}

function sameRoute(a: Route, b: Route): boolean {
  return hashOf(a) === hashOf(b);
}

interface ProjectState {
  readonly view: ProjectView;
  readonly lanes: Record<LaneName, LaneState>;
  mode: ChainMode;
}

/**
 * Mounts the Mind Place Workstation UI into `el`, bound to `client`.
 *
 * Two views, chosen by the address hash: the home page (`#/`) and a project page
 * (`#/p/<project>`). The open view refreshes on a timer and keeps what the person
 * has asked for, such as extra lane pages. Everything shown is built with text
 * nodes, so text from the project log cannot become markup.
 */
export function mount(el: MountTarget, client: DaemonClient, options: MountOptions = {}): MountHandle {
  const doc = el.ownerDocument;
  const win = doc.defaultView ?? null;
  const dom = makeDom(doc);
  const { h } = dom;
  const clock = options.now ?? Date.now;
  const refreshMs = options.refreshMs ?? DEFAULT_REFRESH_MS;

  let disposed = false;
  let generation = 0;
  let route: Route = parseRoute(win?.location.hash ?? "");
  let home: HomeView | null = null;
  let project: ProjectState | null = null;
  let failure: string | null = null;
  let loading = true;
  let updatedAt: number | null = null;
  let timer: ReturnType<typeof setInterval> | undefined;

  const shellStatus = h("p", { class: "mpw-status", attrs: { role: "status", "aria-live": "polite" } });
  const crumbs = h("nav", { class: "mpw-crumbs", attrs: { "aria-label": "Breadcrumb" } });
  const main = h("main", { class: "mpw-main", attrs: { id: "mpw-main", tabindex: "-1" } });
  const root = h(
    "div",
    { class: "mpw-app", attrs: { "data-mpw-shell": "workstation" } },
    h(
      "header",
      { class: "mpw-header" },
      h("p", { class: "mpw-wordmark" }, "Mind Place Workstation"),
      crumbs,
      shellStatus,
    ),
    main,
  );
  el.replaceChildren(root);

  const link = (target: Route, label: Child, className?: string): DomNode =>
    h(
      "a",
      {
        class: className ?? "mpw-link",
        attrs: { href: hashOf(target) },
        on: {
          click: (event: DomEvent) => {
            if (event.ctrlKey === true || event.metaKey === true || event.shiftKey === true || (event.button ?? 0) !== 0) {
              return;
            }
            event.preventDefault();
            go(target);
          },
        },
      },
      label,
    );

  const env = (): Env => ({
    dom,
    now: clock(),
    projectLink: (id, label, className) => link({ name: "project", id }, label, className),
  });

  function renderCrumbs(): void {
    const parts: Child[] = [link({ name: "home" }, "Home")];
    if (route.name === "project") {
      parts.push(h("span", { class: "mpw-crumbs__sep", attrs: { "aria-hidden": "true" } }, "/"));
      parts.push(h("span", { attrs: { "aria-current": "page" } }, project?.view.name ?? route.id));
    }
    crumbs.replaceChildren(...parts.filter((part) => part !== false && part !== null));
  }

  function render(): void {
    if (disposed) {
      return;
    }
    renderCrumbs();
    const parts: Child[] = [];
    const ready = route.name === "home" ? home !== null : project !== null;
    if (failure !== null) {
      parts.push(
        h(
          "div",
          { class: "mpw-notice mpw-notice--error", attrs: { role: "alert" } },
          h("p", {}, ready ? `Could not refresh: ${failure}` : `Could not load: ${failure}`),
          h("button", { class: "mpw-button", attrs: { type: "button" }, on: { click: () => void load() } }, "Try again"),
        ),
      );
    }
    if (!ready) {
      if (failure === null) {
        parts.push(h("p", { class: "mpw-empty", attrs: { role: "status" } }, loading ? "Loading…" : ""));
      }
    } else if (route.name === "home" && home !== null) {
      parts.push(...renderHome(env(), home));
    } else if (project !== null) {
      parts.push(...renderProject(project));
    }
    main.replaceChildren(...parts.filter((part) => part !== false));
    shellStatus.textContent =
      updatedAt === null
        ? ""
        : failure === null
          ? `Updated ${new Date(updatedAt).toLocaleTimeString()}`
          : `Offline since ${new Date(updatedAt).toLocaleTimeString()}`;
  }

  function renderProject(state: ProjectState): Child[] {
    const e = env();
    return [
      projectHeader(e, state.view),
      h(
        "div",
        { class: "mpw-lanes" },
        ...LANE_ORDER.map((lane) =>
          renderLane(e, lane, state.lanes[lane], { loadMore: (name) => void loadMore(state, name) }),
        ),
      ),
      renderChain(e, state.view.chain, state.mode, {
        setMode: (mode) => {
          state.mode = mode;
          render();
        },
      }),
    ];
  }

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
    return { view, lanes, mode: previous?.mode ?? "list" };
  }

  async function load(): Promise<void> {
    const mine = ++generation;
    const wanted = route;
    loading = true;
    try {
      if (wanted.name === "home") {
        const next = await client.home();
        if (disposed || mine !== generation) {
          return;
        }
        home = next;
      } else {
        const next = await loadProject(wanted.id, project?.view.id === wanted.id ? project : null);
        if (disposed || mine !== generation) {
          return;
        }
        project = next;
      }
      failure = null;
      updatedAt = clock();
    } catch (err) {
      if (disposed || mine !== generation) {
        return;
      }
      failure = err instanceof Error ? err.message : String(err);
    }
    loading = false;
    render();
  }

  async function loadMore(state: ProjectState, lane: LaneName): Promise<void> {
    const lanes = state.lanes[lane];
    if (lanes.loading) {
      return;
    }
    lanes.loading = true;
    lanes.failed = null;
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
      lanes.failed = `Could not load more: ${err instanceof Error ? err.message : String(err)}`;
    }
    lanes.loading = false;
    render();
  }

  function go(next: Route): void {
    if (disposed || sameRoute(next, route)) {
      return;
    }
    route = next;
    home = null;
    project = null;
    failure = null;
    // The browser then reports a hash change; it names the route we are already on.
    if (win !== null && win.location.hash !== hashOf(next)) {
      win.location.hash = hashOf(next);
    }
    render();
    void load();
  }

  const onHashChange = (): void => go(parseRoute(win?.location.hash ?? ""));
  win?.addEventListener("hashchange", onHashChange);

  render();
  void load();
  if (refreshMs > 0) {
    timer = setInterval(() => {
      if (!loading) {
        void load();
      }
    }, refreshMs);
  }

  return {
    unmount(): void {
      if (disposed) {
        return;
      }
      disposed = true;
      if (timer !== undefined) {
        clearInterval(timer);
      }
      win?.removeEventListener("hashchange", onHashChange);
      el.replaceChildren();
    },
  };
}
