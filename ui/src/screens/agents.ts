import type { DomNode } from "../dom.ts";
import { banner, card, tag, type Tone } from "../kit/primitives.ts";
import { terminalView, type TerminalView } from "../terminal/view.ts";
import type { AgentProvider, AgentStatus, Candidate, PermissionMode, WorkspaceClient } from "../workspace-types.ts";
import type { Env } from "./common.ts";
import { checkbox, field, panel, reasonOf, selectInput, textInput, type Control, type Gate, type Panel } from "./panel.ts";

export const MODES: readonly PermissionMode[] = ["ask", "plan", "auto_edit", "auto", "full"];

export function providerName(env: Env, provider: string): string {
  return provider === "claude" || provider === "agy" ? env.i18n.t(`provider.${provider}`) : provider;
}

/** The accounts a session can be asked for: signed in once, and not detached. */
export function usableAccounts(agents: readonly AgentStatus[]): AgentStatus[] {
  return agents.filter((agent) => agent.enabled);
}

/**
 * The account a form starts with: the one the project used last, else the only Claude account,
 * else the only account that is ready. Otherwise the owner picks; Mind Place does not.
 */
export function startingAccount(agents: readonly AgentStatus[], last: string | null | undefined): string {
  const accounts = usableAccounts(agents);
  const sole = (list: AgentStatus[]): AgentStatus | undefined => (list.length === 1 ? list[0] : undefined);
  const claude = sole(accounts.filter((item) => item.provider === "claude"));
  const found = accounts.find((item) => item.id === last)
    ?? (claude?.state === "ready" ? claude : sole(accounts.filter((item) => item.state === "ready")));
  return found?.id ?? "";
}

/** The choices of an account select. One that is not ready can only be the remembered one. */
export function accountChoices(env: Env, agents: readonly AgentStatus[], wanted: string): { value: string; label: string; disabled?: boolean }[] {
  const { t } = env.i18n;
  // A pick that is no longer attached stays, so no other account takes its place.
  const lost = wanted !== "" && !usableAccounts(agents).some((item) => item.id === wanted);
  return [
    ...(wanted === "" ? [{ value: "", label: t("session.account.choose") }] : []),
    ...(lost
      ? [{ value: wanted, label: t("session.account.gone", { account: agents.find((item) => item.id === wanted)?.label ?? wanted }) }]
      : []),
    ...usableAccounts(agents).map((item) => ({
      value: item.id,
      label: item.state === "ready" ? item.label : t("session.account.off", { account: item.label }),
      disabled: item.state !== "ready" && item.id !== wanted,
    })),
  ];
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
    [t("agent.found.folder"), agent.found_as],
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
  let terminal: { account: string; id: string; view: TerminalView; live: boolean } | undefined;
  let asking: string | null = null;
  let renaming: { account: string; input: Control } | null = null;
  let confirmSystem = false;
  /** `undefined` until the terminal logins were looked for. */
  let found: readonly Candidate[] | "looking" | undefined;
  let gone = false;

  function open(account: AgentStatus, id: string): void {
    terminal?.view.destroy();
    const view = terminalView(
      env,
      {
        read: (offset, wait) => gate.run((token) => api.read(token, id, offset, wait)),
        send: (data) => gate.run((token) => api.send(token, id, data)),
        resize: (cols, rows) => gate.run((token) => api.resize(token, id, cols, rows)),
      },
      {
        label: t("agent.terminal", { provider: account.label }),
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
    terminal = { account: account.id, id, view, live: true };
  }

  /** Shows the terminal that was asked for, or closes it when nobody is there to use it. */
  async function show(token: string, account: AgentStatus, id: string): Promise<void> {
    if (gone) {
      await api.close(token, id);
      return;
    }
    open(account, id);
  }

  async function logIn(token: string, account: AgentStatus): Promise<void> {
    const started = await api.login(token, { profile: account.id });
    await show(token, account, started.id);
  }

  /** A separate login of its own, and its terminal. */
  async function addAccount(token: string, offer?: Candidate): Promise<void> {
    const account = await api.createAccount(token, {
      provider: "claude",
      ...(offer === undefined ? {} : { label: offer.suggested_label, found_as: offer.folder }),
    });
    if (offer !== undefined && Array.isArray(found)) {
      found = found.filter((item) => item.folder !== offer.folder);
    }
    await logIn(token, account);
  }

  function look(ui: Panel): void {
    found = "looking";
    void gate.run((token) => api.detectAccounts(token))
      .then((list) => {
        found = list;
      })
      .catch((error: unknown) => {
        found = [];
        ui.say(t("action.failure", { message: reasonOf(error) }));
      })
      .then(() => {
        if (!gone) ui.redraw();
      });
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
    if (!agent.enabled && !agent.pending) {
      return t("agent.detached.hint");
    }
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
    const agree = checkbox(env, `logout-agree:${agent.id}`, t("agent.logout.agree"), confirmSystem, (on) => {
      confirmSystem = on;
      ui.redraw();
    });
    return h(
      "div",
      { class: "mpw-stack", attrs: { "data-ask": "logout" } },
      banner(env.dom, {
        tone: "warn",
        title: t("agent.logout.title", { provider: agent.label }),
        message: t(system ? "agent.logout.system" : "agent.logout.isolated"),
      }),
      system ? agree.node : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button(`logout-yes:${agent.id}`, {
          label: t("agent.logout"),
          variant: "primary",
          disabled: system && !confirmSystem,
          onClick: () =>
            ui.act(async (token) => {
              const started = await api.logout(token, { profile: agent.id, ...(system ? { confirm_system: true } : {}) });
              asking = null;
              confirmSystem = false;
              await show(token, agent, started.id);
            }),
        }),
        ui.button(`logout-no:${agent.id}`, {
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

  function renameForm(input: Control, agent: AgentStatus, ui: Panel): DomNode {
    return h(
      "div",
      { class: "mpw-stack", attrs: { "data-ask": "rename" } },
      field(env, t("agent.name"), input),
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button(`rename-save:${agent.id}`, {
          label: t("action.save"),
          variant: "primary",
          onClick: () =>
            ui.act(async (token) => {
              await api.renameAccount(token, agent.id, input.value);
              renaming = null;
            }),
        }),
        ui.button(`rename-no:${agent.id}`, {
          label: t("action.cancel"),
          variant: "ghost",
          onClick: () => {
            renaming = null;
            ui.redraw();
          },
        }),
      ),
    );
  }

  function loginTerminal(account: AgentStatus, ui: Panel): DomNode | null {
    const mine = terminal?.account === account.id ? terminal : undefined;
    return mine === undefined
      ? null
      : h(
          "div",
          { class: "mpw-stack", attrs: { "data-login": account.id } },
          h("p", { class: "mpw-meta" }, t("agent.terminal.note")),
          account.provider === "claude" ? h("p", { class: "mpw-meta" }, t("agent.terminal.account")) : null,
          mine.view.node,
          h("div", { class: "mpw-row-tags" }, ui.button("login-close", { label: t("term.close"), onClick: closeTerminal })),
        );
  }

  function accountCard(agent: AgentStatus, ui: Panel): DomNode {
    const locked = terminal?.live === true;
    const canLogin = agent.state !== "missing" && agent.state !== "checking" && agent.reason !== "version_has_no_status";
    const settings = !options.setup;
    const attached = agent.enabled || agent.pending;
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-agent": agent.provider, "data-account": agent.id, "aria-label": agent.label } },
      h(
        "div",
        { class: "ui2-card-head" },
        h("h3", { class: "ui2-h3" }, agent.label),
        attached
          ? tag(env.dom, t(`agent.state.${agent.state}`), stateTone(agent), { "data-state": agent.state })
          : tag(env.dom, t("agent.detached"), "default", { "data-state": "detached" }),
      ),
      agent.label === providerName(env, agent.provider) ? null : h("p", { class: "mpw-meta" }, providerName(env, agent.provider)),
      h("p", { class: "mpw-meta" }, explain(agent)),
      agent.provider === "claude" && agent.enabled && agent.state === "ready" && agent.found_as !== null
        ? h("p", { class: "mpw-meta" }, t("agent.ready.check"))
        : null,
      facts(env, agent),
      asking === agent.id ? logoutAsk(agent, ui) : null,
      renaming?.account === agent.id ? renameForm(renaming.input, agent, ui) : null,
      loginTerminal(agent, ui),
      h(
        "div",
        { class: "mpw-row-tags" },
        !attached
          ? ui.button(`enable:${agent.id}`, {
              label: t("agent.enable"),
              variant: "primary",
              onClick: () => ui.act(async (token) => void (await api.enableAccount(token, agent.id))),
            })
          : ui.button(`login:${agent.id}`, {
              label: t(agent.state === "ready" ? "agent.relogin" : "agent.login"),
              variant: agent.state === "ready" ? "secondary" : "primary",
              disabled: !canLogin || locked,
              onClick: () => ui.act((token) => logIn(token, agent)),
            }),
        agent.enabled && agent.state === "ready" && settings
          ? ui.button(`logout:${agent.id}`, {
              label: t("agent.logout"),
              disabled: locked || asking !== null,
              onClick: () => {
                asking = agent.id;
                ui.redraw();
              },
            })
          : null,
        settings
          ? ui.button(`rename:${agent.id}`, {
              label: t("agent.rename"),
              variant: "ghost",
              disabled: renaming !== null,
              onClick: () => {
                renaming = { account: agent.id, input: textInput(env, `name:${agent.id}`, agent.label) };
                ui.redraw();
              },
            })
          : null,
        attached
          ? ui.button(`check:${agent.id}`, {
              label: t("agent.check"),
              variant: "ghost",
              disabled: locked,
              onClick: () => ui.act(async (token) => void (await api.refreshAgent(token, agent.id))),
            })
          : null,
        attached && settings
          ? ui.button(`detach:${agent.id}`, {
              label: t("agent.detach"),
              variant: "ghost",
              disabled: locked,
              onClick: () => ui.act(async (token) => void (await api.disableAccount(token, agent.id))),
            })
          : null,
      ),
    );
  }

  /** A terminal login that was found. Mind Place only offers a login of its own beside it. */
  function offerCard(offer: Candidate, ui: Panel): DomNode {
    const title = t("agent.found.title", { folder: offer.folder });
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-candidate": offer.folder, "aria-label": title } },
      h("div", { class: "ui2-card-head" }, h("h3", { class: "ui2-h3" }, title), tag(env.dom, offer.suggested_label, "default")),
      h("p", { class: "mpw-meta" }, t("agent.found.lead")),
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button(`separate:${offer.folder}`, {
          label: t("agent.separate"),
          variant: "primary",
          disabled: terminal?.live === true,
          onClick: () => ui.act((token) => addAccount(token, offer)),
        }),
      ),
    );
  }

  /** A Claude account that was not offered by what was found. */
  function addCard(agents: readonly AgentStatus[], missing: boolean, offers: number, ui: Panel): DomNode {
    const first = !agents.some((agent) => agent.provider === "claude");
    const title = t(first ? "agent.add.first" : "agent.add.title");
    return h(
      "section",
      { class: "ui2-card", attrs: { "data-agent": "claude", "data-add": "true", "aria-label": title } },
      h("div", { class: "ui2-card-head" }, h("h3", { class: "ui2-h3" }, title)),
      h("p", { class: "mpw-meta" }, t(missing ? "agent.install.claude" : "agent.add.lead")),
      found === "looking" ? h("p", { class: "mpw-meta", attrs: { role: "status" } }, t("agent.found.looking")) : null,
      h(
        "div",
        { class: "mpw-row-tags" },
        ui.button("account-add", {
          label: t("agent.add.button"),
          variant: first && offers === 0 ? "primary" : "secondary",
          disabled: missing || terminal?.live === true,
          onClick: () => ui.act((token) => addAccount(token)),
        }),
        ui.button("account-look", {
          label: t("agent.found.again"),
          variant: "ghost",
          disabled: found === "looking",
          onClick: () => {
            look(ui);
            ui.redraw();
          },
        }),
      ),
    );
  }

  const self = panel(env, gate, {
    pollMs: options.pollMs,
    load: async (token) => {
      const [agents, settings] = await Promise.all([api.agents(token), api.settings(token)]);
      return { agents, skipped: settings.setup_skipped === true, missing: settings.claude_missing === true };
    },
    draw: ({ agents, skipped, missing }, ui) => {
      const accounts = agents.filter((agent) => !options.setup || agent.enabled || agent.pending);
      const claude = accounts.filter((agent) => agent.provider === "claude");
      const active = claude.some((agent) => agent.enabled);
      const unknown = agents.every((agent) => agent.state === "checking");
      // Once per screen: on Settings, and on Home while no Claude account is attached.
      if (found === undefined && (!options.setup || (!active && !unknown))) {
        look(ui);
      }
      const offers = Array.isArray(found) ? found : [];
      const anyReady = accounts.some((agent) => agent.enabled && agent.state === "ready");
      // Antigravity is usually ready already, so found accounts, and one still waiting for its
      // first login, keep the setup open too.
      const offering = !active && !skipped && (offers.length > 0 || claude.some((agent) => agent.pending));
      if (options.setup && terminal === undefined && (unknown || (anyReady && !offering))) {
        return [];
      }
      const cards = h(
        "div",
        { class: "mpw-cards" },
        ...claude.map((agent) => accountCard(agent, ui)),
        ...offers.map((offer) => offerCard(offer, ui)),
        !options.setup || (claude.length === 0) ? addCard(agents, missing, offers.length, ui) : null,
        // One login for the whole system, after the Claude accounts.
        ...accounts.filter((agent) => agent.provider !== "claude").map((agent) => accountCard(agent, ui)),
      );
      return options.setup
        ? [
            h(
              "section",
              { class: "mpw-section", attrs: { "aria-labelledby": "mpw-setup", "data-setup": "true" } },
              h("h2", { class: "ui2-h2", attrs: { id: "mpw-setup" } }, t("agent.setup.title")),
              h("p", { class: "mpw-meta" }, t("agent.setup.lead")),
              cards,
              anyReady && offering
                ? h(
                    "div",
                    { class: "mpw-row-tags" },
                    ui.button("setup-later", {
                      label: t("agent.setup.later"),
                      variant: "ghost",
                      onClick: () => ui.act(async (token) => void (await api.skipSetup(token))),
                    }),
                  )
                : null,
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

