import type { DomNode } from "../dom.ts";
import { banner, card, tag, type Tone } from "../kit/primitives.ts";
import { terminalView, type TerminalView } from "../terminal/view.ts";
import type { AgentProvider, AgentStatus, PermissionMode, WorkspaceClient } from "../workspace-types.ts";
import type { Env } from "./common.ts";
import { checkbox, field, panel, selectInput, type Gate, type Panel } from "./panel.ts";

export const MODES: readonly PermissionMode[] = ["ask", "plan", "auto_edit", "auto", "full"];

export function providerName(env: Env, provider: string): string {
  return provider === "claude" || provider === "agy" ? env.i18n.t(`provider.${provider}`) : provider;
}

export function modeName(env: Env, mode: string | null): string {
  return mode !== null && (MODES as readonly string[]).includes(mode)
    ? env.i18n.t(`mode.${mode as PermissionMode}`)
    : env.i18n.t("mode.unknown");
}

function stateTone(agent: AgentStatus): Tone {
  return agent.state === "ready" ? "ok" : agent.state === "checking" ? "default" : "warn";
}

function facts(env: Env, agent: AgentStatus): DomNode {
  const { h } = env.dom;
  const { t } = env.i18n;
  const expires = agent.expires_at === null ? Number.NaN : new Date(agent.expires_at).getTime();
  const rows: [string, string | null][] = [
    [t("agent.version"), agent.version],
    [t("agent.path"), agent.path],
    [t("agent.method"), agent.auth_method === "none" ? null : agent.auth_method],
    [t("agent.where"), agent.state === "missing" ? null : t(`agent.isolation.${agent.isolation}`)],
    [
      t("agent.expires"),
      Number.isNaN(expires)
        ? null
        : new Intl.DateTimeFormat(env.i18n.locale === "id" ? "id-ID" : "en-US", { dateStyle: "medium", timeStyle: "short" }).format(expires),
    ],
  ];
  return h(
    "dl",
    { class: "mpw-facts" },
    ...rows.flatMap(([label, value]) => (value === null ? [] : [h("dt", {}, label), h("dd", {}, value)])),
  );
}

export interface AgentsOptions {
  /** The card on Home: only while no provider is ready, or while a login is open. */
  readonly setup: boolean;
  readonly pollMs: number;
}

/**
 * Choose a provider, see whether its program is there, log in with the provider's own command
 * in its own terminal, and see what that program says about itself.
 */
export function agentsPanel(env: Env, gate: Gate, api: WorkspaceClient, options: AgentsOptions): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  let terminal: { provider: AgentProvider; id: string; view: TerminalView; live: boolean } | undefined;
  let asking: AgentProvider | null = null;
  let confirmSystem = false;
  let gone = false;

  function open(provider: AgentProvider, id: string): void {
    terminal?.view.destroy();
    const view = terminalView(
      env,
      {
        read: (offset, wait) => gate.run((token) => api.read(token, id, offset, wait)),
        send: (data) => gate.run((token) => api.send(token, id, data)),
        resize: (cols, rows) => gate.run((token) => api.resize(token, id, cols, rows)),
      },
      {
        label: t("agent.terminal", { provider: providerName(env, provider) }),
        onExit: () => {
          if (terminal?.id === id) {
            terminal.live = false;
            self.redraw();
            // The daemon asks the program for its status as soon as the terminal ends.
            void self.reload();
          }
        },
      },
    );
    terminal = { provider, id, view, live: true };
  }

  /** Shows the terminal that was asked for, or closes it when nobody is there to use it. */
  async function show(token: string, provider: AgentProvider, id: string): Promise<void> {
    if (gone) {
      await api.close(token, id);
      return;
    }
    open(provider, id);
  }

  function closeTerminal(): void {
    const old = terminal;
    if (old === undefined) {
      return;
    }
    if (!old.live) {
      old.view.destroy();
      terminal = undefined;
      self.redraw();
      return;
    }
    self.act(async (token) => {
      await api.close(token, old.id);
      old.view.destroy();
      terminal = undefined;
    });
  }

  function explain(agent: AgentStatus): string {
    if (agent.state === "missing") {
      return t(`agent.install.${agent.provider}`);
    }
    if (agent.reason === "version_has_no_status") {
      return t("agent.reason.version");
    }
    if (agent.reason === "not_isolated") {
      return t("agent.reason.notIsolated");
    }
    return t(`agent.hint.${agent.state}`);
  }

  function logoutAsk(agent: AgentStatus, ui: Panel): DomNode {
    const system = agent.isolation !== "isolated";
    const agree = checkbox(env, `logout-agree:${agent.provider}`, t("agent.logout.agree"), confirmSystem, (on) => {
      confirmSystem = on;
      ui.redraw();
    });
    return h(
      "div",
      { class: "mpw-stack", attrs: { "data-ask": "logout" } },
      banner(env.dom, {
        tone: "warn",
        title: t("agent.logout.title", { provider: providerName(env, agent.provider) }),
        message: t(system ? "agent.logout.system" : "agent.logout.isolated"),
      }),
      system ? agree.node : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button(`logout-yes:${agent.provider}`, {
          label: t("agent.logout"),
          variant: "primary",
          disabled: system && !confirmSystem,
          onClick: () =>
            ui.act(async (token) => {
              const started = await api.logout(token, { provider: agent.provider, ...(system ? { confirm_system: true } : {}) });
              asking = null;
              confirmSystem = false;
              await show(token, agent.provider, started.id);
            }),
        }),
        ui.button(`logout-no:${agent.provider}`, {
          label: t("action.cancel"),
          variant: "ghost",
          onClick: () => {
            asking = null;
            confirmSystem = false;
            ui.redraw();
          },
        }),
      ),
    );
  }

  function providerCard(agent: AgentStatus, ui: Panel): DomNode {
    const name = providerName(env, agent.provider);
    const mine = terminal?.provider === agent.provider ? terminal : undefined;
    const locked = terminal?.live === true;
    const canLogin = agent.state !== "missing" && agent.state !== "checking" && agent.reason !== "version_has_no_status";
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-agent": agent.provider, "aria-label": name } },
      h(
        "div",
        { class: "ui2-card-head" },
        h("h3", { class: "ui2-h3" }, name),
        tag(env.dom, t(`agent.state.${agent.state}`), stateTone(agent), { "data-state": agent.state }),
      ),
      h("p", { class: "mpw-meta" }, explain(agent)),
      facts(env, agent),
      asking === agent.provider ? logoutAsk(agent, ui) : null,
      mine === undefined
        ? null
        : h(
            "div",
            { class: "mpw-stack", attrs: { "data-login": agent.provider } },
            h("p", { class: "mpw-meta" }, t("agent.terminal.note")),
            mine.view.node,
            h("div", { class: "mpw-row-tags" }, ui.button("login-close", { label: t("term.close"), onClick: closeTerminal })),
          ),
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button(`login:${agent.provider}`, {
          label: t(agent.state === "ready" ? "agent.relogin" : "agent.login"),
          variant: agent.state === "ready" ? "secondary" : "primary",
          disabled: !canLogin || locked,
          onClick: () =>
            ui.act(async (token) => {
              const started = await api.login(token, { provider: agent.provider });
              await show(token, agent.provider, started.id);
            }),
        }),
        agent.state === "ready" && !options.setup
          ? ui.button(`logout:${agent.provider}`, {
              label: t("agent.logout"),
              disabled: locked || asking !== null,
              onClick: () => {
                asking = agent.provider;
                ui.redraw();
              },
            })
          : null,
        ui.button(`check:${agent.provider}`, {
          label: t("agent.check"),
          variant: "ghost",
          disabled: locked,
          onClick: () =>
            ui.act(async (token) => {
              await api.refreshAgent(token, agent.provider);
            }),
        }),
      ),
    );
  }

  const self = panel(env, gate, {
    pollMs: options.pollMs,
    load: (token) => api.agents(token),
    draw: (agents, ui) => {
      if (options.setup) {
        const ready = agents.some((agent) => agent.state === "ready");
        const unknown = agents.every((agent) => agent.state === "checking");
        if ((ready || unknown) && terminal === undefined) {
          return [];
        }
      }
      const cards = h("div", { class: "mpw-cards" }, ...agents.map((agent) => providerCard(agent, ui)));
      return options.setup
        ? [
            h(
              "section",
              { class: "mpw-section", attrs: { "aria-labelledby": "mpw-setup", "data-setup": "true" } },
              h("h2", { class: "ui2-h2", attrs: { id: "mpw-setup" } }, t("agent.setup.title")),
              h("p", { class: "mpw-meta" }, t("agent.setup.lead")),
              cards,
            ),
          ]
        : [cards];
    },
  });
  return {
    ...self,
    destroy(): void {
      gone = true;
      if (terminal !== undefined) {
        const { id, live, view } = terminal;
        view.destroy();
        // Nobody could finish a login whose terminal is gone, so it does not stay behind.
        if (live) void gate.run((token) => api.close(token, id)).catch(() => undefined);
      }
      self.destroy();
    },
  };
}

/** Settings › Agent: the providers, and the mode new sessions start with. */
export function agentSettings(env: Env, gate: Gate, api: WorkspaceClient, pollMs: number): { node: DomNode; destroy(): void } {
  const { h } = env.dom;
  const { t } = env.i18n;
  const agents = agentsPanel(env, gate, api, { setup: false, pollMs });
  const select = selectInput(env, "default-mode");
  let filled = false;
  const mode = panel(env, gate, {
    pollMs: 0,
    load: (token) => api.settings(token),
    draw: (settings, ui) => {
      if (!filled) {
        filled = true;
        // Full access is agreed to per session, so it is never a default.
        select.choices(MODES.filter((item) => item !== "full").map((item) => ({ value: item, label: modeName(env, item) })), settings.default_mode);
      }
      return [
        card(
          env.dom,
          { title: t("settings.mode.title"), titleId: "mpw-default-mode", subtitle: t("settings.mode.lead") },
          field(env, t("session.mode"), select),
          h(
            "div",
            { class: "mpw-row-tags" },
            ui.button("default-mode-save", {
              label: t("action.save"),
              variant: "primary",
              onClick: () =>
                ui.act(async (token) => {
                  await api.saveSettings(token, select.value as PermissionMode);
                  ui.say(t("settings.saved"));
                }),
            }),
          ),
        ),
      ];
    },
  });
  return {
    node: h("div", { class: "mpw-stack" }, agents.node, mode.node),
    destroy(): void {
      agents.destroy();
      mode.destroy();
    },
  };
}

