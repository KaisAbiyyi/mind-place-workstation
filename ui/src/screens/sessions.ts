import type { Child, DomNode } from "../dom.ts";
import { codeOf, formatAge, formatDuration } from "../format.ts";
import type { MessageKey } from "../i18n.ts";
import { banner, emptyState, listCard, listRow, tag, technicalDetails, type Tone } from "../kit/primitives.ts";
import { terminalView, type TerminalView } from "../terminal/view.ts";
import type { DaemonClient, TaskItem } from "../types.ts";
import type {
  AgentStatus, PermissionMode, SessionPlace, WorkspaceClient, WorkspaceProject, WorkspaceSession,
} from "../workspace-types.ts";
import { accountChoices, MODES, modeName, providerName, startingAccount, usableAccounts } from "./agents.ts";
import { fid, heading, type Env } from "./common.ts";
import { checkbox, field, panel, selectInput, textArea, textInput, type Gate, type Panel } from "./panel.ts";
import { boardId } from "./workspace-projects.ts";

const STATUS: Readonly<Record<string, readonly [MessageKey, Tone]>> = {
  starting: ["session.status.working", "ok"],
  working: ["session.status.working", "ok"],
  waiting: ["session.status.waiting", "warn"],
  done: ["session.status.done", "default"],
  stopped: ["session.status.stopped", "default"],
  failed: ["session.status.failed", "warn"],
};

export function sessionTag(env: Env, session: WorkspaceSession): DomNode {
  // Closing the app ends its sessions; that is not the agent failing.
  const status = session.note === "daemon_stopped" ? "stopped" : session.status;
  const [key, tone] = STATUS[status] ?? (["session.status.done", "default"] as const);
  return tag(env.dom, env.i18n.t(key), tone, { "data-status": session.status });
}

function sessionMeta(env: Env, session: WorkspaceSession): string {
  const { t } = env.i18n;
  const kind = session.kind === "plan" ? t("session.kind.plan") : session.task === null ? null : codeOf(session.task);
  const when = session.finished_at_ms === null
    ? t("session.since", { age: formatDuration(env.i18n, env.now - session.started_at_ms) })
    : t("session.ended", { age: formatAge(env.i18n, session.finished_at_ms, env.now) });
  return [kind, modeName(env, session.mode), session.model, t(`session.place.${session.place}`), when]
    .filter((part): part is string => part !== null && part !== "")
    .join(" · ");
}

interface Loaded {
  readonly sessions: readonly WorkspaceSession[];
  readonly projects: readonly WorkspaceProject[];
  readonly agents: readonly AgentStatus[];
  /** What the owner set in Settings; only the first form starts from it. */
  readonly mode: PermissionMode;
}

/** All sessions, running and ended, across projects; and the form that starts a new one. */
export function sessionsScreen(
  env: Env,
  gate: Gate,
  client: DaemonClient,
  api: WorkspaceClient,
  options: { readonly pollMs: number; readonly project: string | null },
): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  let forming = options.project !== null;
  let wanted = options.project ?? "";
  let place: SessionPlace = "worktree";
  let filled = false;
  let tasks: readonly TaskItem[] = [];
  let tasksOf = "";
  let modeAsked: PermissionMode | null = null;

  const again = (): void => self.redraw();
  const project = selectInput(env, "session-project", (value) => {
    wanted = value;
    task.value = "";
    again();
  });
  const account = selectInput(env, "session-account", again);
  /** The project whose account was filled in. */
  let accountFor = "";
  const mode = selectInput(env, "session-mode", (value) => {
    modeAsked = value as PermissionMode;
    confirm.set(false);
    again();
  });
  const task = selectInput(env, "session-task", (value) => {
    if (value !== "") place = "worktree";
    again();
  });
  const check = textInput(env, "session-check");
  const model = textInput(env, "session-model");
  const prompt = textArea(env, "session-prompt", "", 3);
  const confirm = checkbox(env, "session-full", t("session.full.confirm"), false, again);

  function loadTasks(entry: WorkspaceProject): void {
    if (tasksOf === entry.id) {
      return;
    }
    tasksOf = entry.id;
    tasks = [];
    if (entry.topics.length === 0) {
      return;
    }
    client.lane(boardId(entry), "now", 0, 50)
      .then((page) => {
        if (tasksOf === entry.id) {
          tasks = page.tasks.filter((item) => item.status === "ready");
          if (tasks.length > 0) again();
        }
      })
      .catch(() => undefined);
  }

  function placeChoice(value: SessionPlace, disabled: string | null): DomNode {
    const input = Object.assign(
      h("input", {
        attrs: { type: "radio", name: "mpw-session-place", value, ...fid(`place:${value}`), ...(disabled === null ? {} : { disabled: "" }) },
      }),
      { checked: place === value },
    );
    input.addEventListener("change", () => {
      place = value;
      again();
    });
    return h(
      "label",
      { class: "mpw-choice" },
      input,
      h("span", {}, t(`session.place.${value}.long`), disabled === null ? null : h("span", { class: "mpw-meta" }, ` · ${disabled}`)),
    );
  }

  function form(data: Loaded, ui: Panel): DomNode {
    const ready = data.projects.filter((item) => item.state === "ready");
    const able = usableAccounts(data.agents).filter((agent) => agent.state === "ready");
    if (ready.length === 0 || able.length === 0) {
      const noProject = ready.length === 0;
      return h(
        "section",
        { class: "ui2-card" },
        emptyState(env.dom, {
          title: t(noProject ? "session.noProject.title" : "session.noAgent.title"),
          body: t(noProject ? "session.noProject.body" : "session.noAgent.body"),
          actionLabel: t(noProject ? "nav.projects" : "session.noAgent.action"),
          onAction: () => env.nav.openTab(noProject ? "projects" : "settings"),
        }),
      );
    }
    const asked = ready.find((item) => item.id === wanted || item.topics.includes(wanted));
    project.choices(ready.map((item) => ({ value: item.id, label: item.name })), asked?.id ?? project.value);
    const remembered = ready.find((item) => item.id === project.value)?.last_profile;
    // A project brings its own account; after that the owner's pick stays.
    const wanted_account = accountFor === project.value && account.value !== "" ? account.value : startingAccount(data.agents, remembered);
    accountFor = project.value;
    account.choices(accountChoices(env, data.agents, wanted_account), wanted_account);
    const chosen = ready.find((item) => item.id === project.value);
    if (chosen !== undefined) {
      loadTasks(chosen);
    }
    const agent = usableAccounts(data.agents).find((item) => item.id === account.value);
    // Without an account yet, nothing is ruled out.
    const offered: readonly PermissionMode[] = agent?.modes ?? MODES;
    mode.choices(
      MODES.map((item) => ({
        value: item,
        label: offered.includes(item)
          ? modeName(env, item)
          : t("session.mode.off", { mode: modeName(env, item), provider: agent === undefined ? "" : providerName(env, agent.provider) }),
        disabled: !offered.includes(item),
      })),
      filled ? modeAsked ?? mode.value : data.mode,
    );
    filled = true;
    task.choices([
      { value: "", label: t("session.task.none") },
      ...tasks.map((item) => ({ value: item.key, label: `${codeOf(item.key)}  ${item.title}` })),
    ]);
    const full = mode.value === "full";
    const bound = task.value !== "";
    if (bound) {
      place = "worktree";
    }
    const refused = full && place === "project";
    const unready = agent === undefined || agent.state !== "ready";
    return h(
      "section",
      { class: "ui2-card mpw-form", attrs: { "data-form": "session", "aria-label": t("session.new") } },
      h("h3", { class: "ui2-h3" }, t("session.new")),
      field(env, t("session.project"), project),
      field(env, t("session.account"), account, !unready ? undefined
        : agent !== undefined ? t("session.account.unready")
        : account.value !== "" ? t("session.account.lost") : undefined),
      field(env, t("session.mode"), mode, t(`mode.${mode.value as PermissionMode}.hint`)),
      agent?.provider === "claude" ? field(env, t("session.model"), model, t("session.model.hint")) : null,
      h(
        "fieldset",
        { class: "mpw-draft" },
        h("legend", { class: "ui2-field-label" }, t("session.place")),
        placeChoice("worktree", null),
        placeChoice("project", bound ? t("session.place.task") : null),
      ),
      tasks.length === 0 ? null : field(env, t("session.task"), task, t("session.task.hint")),
      bound ? field(env, t("session.check"), check, t("session.check.hint")) : field(env, t("session.prompt"), prompt, t("session.prompt.hint")),
      refused
        ? banner(env.dom, { tone: "danger", title: t("session.full.refused"), message: t("session.full.refused.body") })
        : full
          ? h(
              "div",
              { class: "mpw-stack", attrs: { "data-ask": "full" } },
              banner(env.dom, { tone: "danger", title: t("session.full.title"), message: t("session.full.body") }),
              confirm.node,
            )
          : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button("session-start", {
          label: t("session.start"),
          variant: "primary",
          disabled: unready || refused || (full && !confirm.on()),
          onClick: () =>
            ui.act(async (token) => {
              if (agent === undefined) return;
              const started = await api.start(token, {
                project: project.value,
                provider: agent.provider,
                profile: agent.id,
                mode: mode.value as PermissionMode,
                place,
                ...(agent.provider === "claude" && model.value.trim() !== "" ? { model: model.value.trim() } : {}),
                ...(bound
                  ? { task: task.value, checks: check.value.trim() === "" ? [] : [{ path: check.value.trim() }] }
                  : prompt.value.trim() === "" ? {} : { prompt: prompt.value }),
                ...(full ? { confirm_full_access: true } : {}),
              });
              // Agreed to once, for this one session.
              confirm.set(false);
              forming = false;
              env.nav.openSession(started.id, "session-new");
            }),
        }),
        ui.button("session-cancel", {
          label: t("action.cancel"),
          variant: "ghost",
          onClick: () => {
            forming = false;
            ui.redraw();
          },
        }),
      ),
    );
  }

  function rows(sessions: readonly WorkspaceSession[], list: string): DomNode {
    return listCard(
      env.dom,
      sessions.map((session) =>
        listRow(env.dom, {
          title: `${session.profile?.label ?? providerName(env, session.provider)} · ${session.project_name}`,
          meta: sessionMeta(env, session),
          tags: [
            ...(session.mode === "full" ? [tag(env.dom, t("mode.full"), "warn")] : []),
            sessionTag(env, session),
          ],
          onClick: () => env.nav.openSession(session.id, `session:${session.id}`),
          attrs: { "data-session": session.id, ...fid(`session:${session.id}`) },
        })),
      { "data-list": list },
    );
  }

  const self: Panel = panel<Loaded>(env, gate, {
    pollMs: options.pollMs,
    head: () => [heading(env, "h2", "mpw-sessions-title", t("nav.sessions"), "ui2-h2")],
    load: async (token) => {
      const [sessions, projects, agents, settings] = await Promise.all([
        api.sessions(token), api.projects(token), api.agents(token), api.settings(token),
      ]);
      return { sessions, projects, agents, mode: settings.default_mode };
    },
    draw: (data, ui) => {
      const live = data.sessions.filter((session) => session.alive);
      const past = data.sessions.filter((session) => !session.alive);
      const parts: Child[] = [
        forming
          ? form(data, ui)
          : h("div", { class: "mpw-row-tags" }, ui.button("session-new", {
              label: t("session.new"),
              variant: "primary",
              onClick: () => {
                forming = true;
                ui.redraw();
              },
            })),
      ];
      if (data.sessions.length === 0) {
        parts.push(emptyState(env.dom, { title: t("session.empty.title"), body: t("session.empty.body") }));
      }
      if (live.length > 0) {
        parts.push(h("section", { class: "mpw-section" }, h("h3", { class: "ui2-h3" }, t("session.active")), rows(live, "sessions-active")));
      }
      if (past.length > 0) {
        parts.push(h("section", { class: "mpw-section" }, h("h3", { class: "ui2-h3" }, t("session.past")), rows(past, "sessions-past")));
      }
      return parts;
    },
  });
  return self;
}

/** One session: the provider's own terminal, what it may do, resume and close. */
export function sessionScreen(env: Env, gate: Gate, api: WorkspaceClient, id: string, pollMs: number): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  let terminal: TerminalView | undefined;
  const confirm = checkbox(env, "resume-full", t("session.full.confirm"), false, () => self.redraw());

  function attach(): TerminalView {
    terminal?.destroy();
    terminal = terminalView(
      env,
      {
        read: (offset, wait) => gate.run((token) => api.read(token, id, offset, wait)),
        send: (data) => gate.run((token) => api.send(token, id, data)),
        resize: (cols, rows) => gate.run((token) => api.resize(token, id, cols, rows)),
      },
      { label: t("session.terminal"), onExit: () => void self.reload() },
    );
    return terminal;
  }

  type Shown = { readonly session: WorkspaceSession; readonly accounts: readonly AgentStatus[] };
  const self: Panel = panel<Shown | { readonly gone: true }>(env, gate, {
    pollMs,
    head: () => [heading(env, "h1", "mpw-title", t("session.title"))],
    load: async (token) => {
      const session = (await api.sessions(token)).find((item) => item.id === id);
      if (session === undefined) return { gone: true };
      return { session, accounts: session.alive || !session.resumable ? [] : await api.agents(token) };
    },
    draw: (shownNow, ui) => {
      if ("gone" in shownNow) {
        return [banner(env.dom, { tone: "warn", title: t("session.gone"), message: t("session.gone.body") })];
      }
      const { session, accounts } = shownNow;
      const full = session.mode === "full";
      const shown = session.terminal !== false;
      // A session goes back to its own account or not at all.
      const own = accounts.find((item) => item.id === session.profile?.id);
      const stuck = own !== undefined && (!own.enabled || (own.state !== "ready" && own.state !== "checking"));
      const note = session.note === "daemon_stopped" || session.note === "closed" || session.note === "could_not_start"
        ? t(`session.note.${session.note}`)
        : session.note;
      const task = session.task;
      return [
        h(
          "div",
          { class: "mpw-row-tags" },
          h("strong", {}, `${session.profile?.label ?? providerName(env, session.provider)} · ${session.project_name}`),
          sessionTag(env, session),
          h("span", { class: "mpw-meta" }, sessionMeta(env, session)),
        ),
        full
          ? banner(env.dom, { tone: "danger", title: t("session.full.title"), message: t("session.full.running") })
          : null,
        note === null || note === "" ? null : h("p", { class: "mpw-meta", attrs: { "data-note": "true" } }, note),
        shown ? (terminal ?? attach()).node : h("p", { class: "mpw-meta" }, t("session.noTerminal")),
        !session.alive && session.resumable && full ? confirm.node : null,
        h(
          "div",
          { class: "mpw-row-tags" },
          session.alive && shown
            ? ui.button("session-close", {
                label: t("session.close"),
                onClick: () =>
                  ui.act(async (token) => {
                    await api.close(token, id);
                  }),
              })
            : null,
          !session.alive && session.resumable
            ? ui.button("session-resume", {
                label: own === undefined ? t("action.resume") : t("session.resume.as", { account: own.label }),
                variant: "primary",
                disabled: stuck || (full && !confirm.on()),
                onClick: () =>
                  ui.act(async (token) => {
                    const resumed = await api.resume(token, { id, ...(full ? { confirm_full_access: true } : {}) });
                    confirm.set(false);
                    if (resumed.id === id) {
                      attach();
                    } else {
                      env.nav.openSession(resumed.id);
                    }
                  }),
              })
            : null,
          !session.alive && session.resumable && stuck
            ? h("p", { class: "mpw-meta", attrs: { "data-resume-off": "true" } }, t("session.resume.account", { account: own.label }))
            : null,
          !session.alive && !session.resumable ? h("p", { class: "mpw-meta" }, t("session.notResumable")) : null,
          task === null ? null : ui.button("session-task", { label: t("session.openTask"), onClick: () => env.nav.openTask(task) }),
        ),
        technicalDetails(env.dom, t("info.technical"), [{ label: t("session.id"), value: session.id }]),
      ];
    },
  });
  return {
    ...self,
    destroy(): void {
      terminal?.destroy();
      self.destroy();
    },
  };
}
