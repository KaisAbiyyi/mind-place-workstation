import type { DomEvent, DomNode } from "../dom.ts";
import { statusLabel } from "../format.ts";
import { button } from "../kit/primitives.ts";
import type { OperatorClient, OperatorTask, PaceWarning, PromptVersion, TaskDetail, TaskMode, TaskRunner } from "../types.ts";
import type { Env } from "./common.ts";
import type { AgentProvider, AgentStatus } from "../workspace-types.ts";
import { accountChoices, startingAccount, usableAccounts } from "./agents.ts";
import { selectInput } from "./panel.ts";
import { terminalText } from "./terminal-text.ts";

/** Keep the open form, finite scrollback and credential in memory across board refreshes. */
export function taskActions(
  env: Env, initial: TaskDetail, api: OperatorClient, refresh: () => void, layout: () => void,
  activeElement: () => DomNode | null | undefined,
) {
  const { h } = env.dom;
  const { t, number } = env.i18n;
  const root = h("section", { class: "mpw-actions" });
  const body = h("div", { class: "mpw-stack" });
  const message = h("p", { class: "mpw-meta", attrs: { role: "status" } });
  const pace = h("div", { class: "mpw-stack" });
  let task = initial;
  let open = false;
  let screen = false;
  let panelHeading: DomNode | undefined;
  let trigger: DomNode | undefined;
  let dead = false;
  let revision = 0;
  let busy = false;
  let terminalRevision = 0;
  let token = "";
  let prompt: string | null = null;
  let quota: readonly PaceWarning[] = [];
  let versions: readonly PromptVersion[] = [];
  /** The accounts a dispatch can name; `null` when this client has no workspace (`MPW-WP26`). */
  let accounts: { readonly agents: readonly AgentStatus[]; readonly last: string | null } | "failed" | null = null;
  /** The owner's pick for each provider, kept while the form is redrawn. */
  const picked: Partial<Record<AgentProvider, string>> = {};
  /** The reviewer's unfinished verdict, kept across refreshes like the worker's summary. */
  let verdict: { dispatch: string; reviewer: ReturnType<typeof input>; note: ReturnType<typeof textarea> } | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let resumeTimer: ReturnType<typeof setTimeout> | undefined;

  const act = (label: string, onClick: () => void, primary = false) =>
    button(env.dom, { label, variant: primary ? "primary" : "ghost", onClick });
  const field = (label: string, control: DomNode) => h("label", { class: "mpw-action-field" }, h("span", {}, label), control);
  const input = (type: string) => Object.assign(h("input", { attrs: { type, autocomplete: "off" } }), { value: "" });
  const select = (values: readonly [string, string][]) => Object.assign(
    h("select", {}, ...values.map(([value, label]) => h("option", { attrs: { value } }, label))),
    { value: values[0]?.[0] ?? "" },
  );
  const textarea = (value = "") => Object.assign(h("textarea", { attrs: { rows: 3 } }), { value });
  let draft: {
    dispatch: string;
    summary: ReturnType<typeof textarea>;
    line: ReturnType<typeof input>;
    terminalKey?: (event: DomEvent) => void;
  } | undefined;

  function cancelPanel(): void {
    revision += 1;
    if (timer !== undefined) clearTimeout(timer);
    if (resumeTimer !== undefined) clearTimeout(resumeTimer);
    token = "";
    prompt = null;
    draft = undefined;
    verdict = undefined;
    busy = false;
    open = false;
    screen = false;
  }

  function execute(operation: (active: () => boolean) => Promise<void>): void {
    if (busy || dead) return;
    const id = revision;
    const active = () => !dead && id === revision;
    busy = true;
    message.textContent = "";
    void operation(active).catch((error: unknown) => {
      if (active()) message.textContent = t("action.failure", { message: String(error) });
    }).finally(() => {
      if (active()) busy = false;
    });
  }

  function showPace(source: string, rows: readonly PaceWarning[]): void {
    pace.replaceChildren(...rows.filter((row) => row.source === source && (row.level === "red" || row.level === "yellow"))
      .map((row) => h("p", { class: "mpw-meta", attrs: { role: "status" } }, t("action.pace", {
        source: row.source, burn: number(row.daily_burn), safe: number(row.safe_daily_pace ?? 0),
      }))));
  }

  async function loadAccounts(): Promise<typeof accounts> {
    const workspace = api.workspace;
    if (workspace === undefined) return null;
    try {
      const [agents, projects] = await Promise.all([workspace.agents(token), workspace.projects(token)]);
      const project = projects.find((item) => item.id === task.project || item.topics.includes(task.project));
      return { agents, last: project?.last_profile ?? null };
    } catch (error) {
      // A daemon of one project has no accounts to name, and picks its own.
      return String(error).includes("status 404") ? null : "failed";
    }
  }

  function dispatchForm(owner: ReturnType<typeof input>): DomNode {
    const account = selectInput(env, "dispatch-account", (value) => {
      picked[runner.value as AgentProvider] = value;
      update();
    });
    const accountSlot = h("div", { class: "mpw-stack" });
    const dispatchSlot = h("div");
    let profile: string | undefined;
    const source = input("text");
    const model = input("text");
    const runner = select([["copy-prompt", t("action.copy-prompt")], ["claude", "Claude Code"], ["codex", "Codex"], ["agy", "agy"]]);
    const mode = select([["headless", t("action.headless")], ["pty", t("action.pty")]]);
    const effort = select([["", t("action.default")], ["low", t("action.low")], ["medium", t("action.medium")], ["high", t("action.high")]]);
    const checks = h("fieldset", { class: "mpw-action-checks" }, h("legend", {}, t("action.checks")));
    const checkRows = h("div", { class: "mpw-stack" });
    const checkValues: (() => { path: string; text?: string })[] = [];
    const checkNodes: DomNode[] = [];
    const addCheck = () => {
      if (checkValues.length >= 32) return;
      const path = input("text");
      const text = textarea();
      const exact = Object.assign(input("checkbox"), { checked: false });
      const optionalText = h("div");
      exact.addEventListener("change", () => optionalText.replaceChildren(
        ...(exact.checked ? [field(t("action.expectedText"), text)] : []),
      ));
      const value = () => ({ path: path.value.trim(), ...(exact.checked ? { text: text.value } : {}) });
      const remove = act(t("action.removeCheck"), () => {
        if (checkValues.length === 1) return;
        const index = checkValues.indexOf(value);
        checkValues.splice(index, 1);
        checkNodes.splice(index, 1);
        checkRows.replaceChildren(...checkNodes);
      });
      checkValues.push(value);
      checkNodes.push(h("div", { class: "mpw-stack" }, field(t("action.path"), path),
        h("label", { class: "mpw-row-tags" }, exact, t("action.checkText")), optionalText, remove));
      checkRows.replaceChildren(...checkNodes);
    };
    addCheck();
    checks.append(checkRows, act(t("action.addCheck"), addCheck));
    const editor = h("details");
    const template = select([]);
    const templateText = textarea();
    const templateOptions = (version = "") => {
      template.replaceChildren(
        h("option", { attrs: { value: "" } }, t("action.noTemplate")),
        ...[...versions].reverse().map((item) => h("option", { attrs: { value: item.version } },
          t("action.templateVersion", { number: item.version.slice(-8) }))),
      );
      template.value = version;
      templateText.value = versions.find((item) => String(item.version) === version)?.text ?? "";
    };
    template.addEventListener("change", () => {
      templateText.value = versions.find((item) => String(item.version) === template.value)?.text ?? "";
    });
    templateOptions();
    editor.append(h("summary", {}, t("action.templates")), field(t("action.templates"), template),
      field(t("action.templates"), templateText), act(t("action.saveTemplate"), () => execute(async (active) => {
        const selected = versions.find((item) => item.version === template.value);
        const head = selected?.head ? selected : versions.filter((item) => item.head).at(-1);
        const saved = await api.saveTemplate(token, task.project, head?.version ?? null, templateText.value);
        if (!active()) return;
        versions = saved;
        templateOptions(String(saved.at(-1)?.version ?? ""));
      })));
    const preferences = [field(t("action.mode"), mode), field(t("action.model"), model), field(t("action.effort"), effort)];
    const modeSlot = h("div");
    const updateAccount = (): boolean => {
      const provider = runner.value === "claude" || runner.value === "agy" ? runner.value : null;
      profile = undefined;
      if (provider === null || accounts === null) {
        accountSlot.replaceChildren();
        return true;
      }
      if (accounts === "failed") {
        accountSlot.replaceChildren(h("p", { class: "mpw-meta" }, t("session.account.failed")));
        return false;
      }
      const mine = accounts.agents.filter((item) => item.provider === provider);
      const wanted = picked[provider] ?? startingAccount(mine, accounts.last);
      account.choices(accountChoices(env, mine, wanted), wanted);
      const chosen = usableAccounts(mine).find((item) => item.id === account.value);
      const ready = chosen?.state === "ready";
      accountSlot.replaceChildren(field(t("session.account"), account),
        ...(chosen !== undefined && !ready ? [h("p", { class: "mpw-meta" }, t("session.account.unready"))] : []));
      profile = ready ? chosen.id : undefined;
      return ready;
    };
    const update = () => {
      modeSlot.replaceChildren(...(["claude", "codex"].includes(runner.value) ? preferences : []));
      showPace(source.value.trim() || runner.value, quota);
      const ready = updateAccount();
      dispatchSlot.replaceChildren(button(env.dom, {
        label: t("action.dispatch"), variant: "primary", disabled: !ready, onClick: start,
      }));
    };
    runner.addEventListener("change", update);
    source.addEventListener("input", update);
    const start = () => execute(async (active) => {
        if (templateText.value !== (versions.find((item) => item.version === template.value)?.text ?? "")) {
          throw new Error(t("action.templateDirty"));
        }
        const selected = runner.value as TaskRunner;
        const usedSource = source.value.trim();
        const configurable = selected === "claude" || selected === "codex";
        const result = await api.dispatch(token, {
          task: task.key, owner: owner.value.trim(), runner: selected,
          mode: configurable ? mode.value as TaskMode : "headless",
          checks: checkValues.map((value) => value()),
          ...(usedSource === "" ? {} : { source: usedSource }),
          ...(profile === undefined ? {} : { profile }),
          ...(configurable && model.value.trim() ? { model: model.value.trim() } : {}),
          ...(configurable && effort.value ? { effort: effort.value } : {}),
          ...(template.value ? { template_version: template.value } : {}),
        });
        if (!active()) return;
        prompt = result.prompt;
        task = { ...task, status: "claimed" };
        screen = true;
        draw();
        layout();
        panelHeading?.focus();
        refresh();
        await loadActivity(active);
        if (active()) showPace(usedSource || selected, result.pace_warnings);
    });
    update();
    return h("div", { class: "mpw-stack" },
      field(t("action.owner"), owner), field(t("action.runner"), runner), accountSlot, modeSlot,
      field(t("action.source"), source), pace, editor, checks, dispatchSlot,
    );
  }

  function terminal(sessionDraft: NonNullable<typeof draft>, alive: boolean, interactive: boolean, onExit: () => void): DomNode[] {
    const { dispatch, line } = sessionDraft;
    let offset = 0;
    const id = revision;
    const outputId = ++terminalRevision;
    let decoder = new TextDecoder();
    const filter = terminalText();
    let running = alive;
    const display = h("pre", { class: "mpw-terminal", attrs: { tabindex: 0, "aria-label": t("action.terminal") } });
    const keys: Readonly<Record<string, string>> = {
      ArrowUp: "\x1b[A", ArrowDown: "\x1b[B", ArrowRight: "\x1b[C", ArrowLeft: "\x1b[D", Escape: "\x1b",
    };
    const forwardKey = (event: DomEvent) => {
      const data = keys[event.key ?? ""];
      if (!running || !interactive || data === undefined) return;
      event.preventDefault();
      execute(async () => { await api.input(token, dispatch, data); });
    };
    if (sessionDraft.terminalKey) line.removeEventListener("keydown", sessionDraft.terminalKey);
    sessionDraft.terminalKey = forwardKey;
    line.addEventListener("keydown", forwardKey);
    display.addEventListener("keydown", forwardKey);
    const controls = h("div", { class: "mpw-stack" }, field(t("action.input"), line),
      act(t("action.send"), () => execute(async () => {
        await api.input(token, dispatch, `${line.value}\r`);
        line.value = "";
      })));
    const read = async () => {
      if (dead || id !== revision || outputId !== terminalRevision) return;
      try {
        const chunk = await api.terminal(token, dispatch, offset);
        if (dead || id !== revision || outputId !== terminalRevision) return;
        offset = chunk.next_offset;
        const bytes = Uint8Array.from(atob(chunk.data_base64), (char) => char.charCodeAt(0));
        if (chunk.truncated) {
          decoder = new TextDecoder();
          filter.reset();
        }
        // An exited process may still have several chunks left to read from its log.
        const final = !chunk.alive && bytes.length === 0;
        const output = filter.read(decoder.decode(bytes, { stream: !final }), final);
        const previous = chunk.truncated ? `${t("action.truncated")}\n` : display.textContent ?? "";
        const atEnd = (display.scrollHeight ?? 0) - (display.scrollTop ?? 0) <= (display.clientHeight ?? 0) + 2;
        display.textContent = (previous + output).slice(-32768);
        if (atEnd && display.scrollHeight !== undefined) display.scrollTop = display.scrollHeight;
        const exited = running && !chunk.alive;
        running = chunk.alive;
        if (!chunk.alive) controls.replaceChildren();
        if (exited) onExit();
        if (chunk.alive || bytes.length > 0) timer = setTimeout(() => void read(), chunk.alive ? 1000 : 0);
      } catch (error) {
        if (!dead && id === revision && outputId === terminalRevision) message.textContent = t("action.failure", { message: String(error) });
      }
    };
    void read();
    return [h("details", { attrs: { open: "" } }, h("summary", {}, t("action.terminal")),
      display, alive && interactive ? controls : null)];
  }

  function facts(value: OperatorTask): DomNode {
    const signals: [string, string | null][] = [
      [t("action.checkpoint"), value.checkpoint], [t("action.pin"), value.pinned_ruleset],
      [t("action.reworks"), number(value.reworks)],
      [t("action.pr"), value.pr ? `#${value.pr.number} · ${value.pr.title} · ${value.pr.state} · CI ${value.pr.checks}` : null],
      [t("action.runner"), value.session?.runner ?? null],
      [t("action.model"), value.ledger?.usage.model ?? value.session?.model ?? null],
      [t("action.effort"), value.session?.effort ?? null],
      [t("action.source"), value.ledger?.source ?? value.session?.source ?? null],
      [t("action.cost"), value.ledger?.estimated_cost_usd == null ? null : number(value.ledger.estimated_cost_usd)],
    ];
    const tokens = value.ledger?.usage.tokens;
    if (tokens) signals.push([t("action.usage"), [tokens.input_tokens, tokens.cached_tokens, tokens.output_tokens].map(number).join(" / ")]);
    return h("dl", { class: "mpw-facts", attrs: { "aria-label": t("action.details") } },
      ...signals.filter(([, text]) => text !== null).map(([label, text]) =>
        h("div", { class: "mpw-kv" }, h("dt", {}, label), h("dd", {}, text))));
  }

  /** Review → Done or Review → In Progress, by a named reviewer. */
  function verdictForm(dispatch: string): DomNode[] {
    if (verdict?.dispatch !== dispatch) verdict = { dispatch, reviewer: input("text"), note: textarea() };
    const current = verdict;
    const decide = (kind: "complete" | "rework") => execute(async (active) => {
      const reviewer = current.reviewer.value.trim();
      const note = current.note.value.trim();
      if (reviewer === "") throw new Error(t("action.reviewerRequired"));
      if (kind === "rework" && note === "") throw new Error(t("action.noteRequired"));
      if (kind === "complete") await api.complete(token, task.key, dispatch, reviewer, note === "" ? undefined : note);
      else await api.rework(token, task.key, dispatch, reviewer, note);
      if (!active()) return;
      task = { ...task, status: kind === "complete" ? "done" : "in_progress" };
      verdict = undefined;
      await loadActivity(active);
      if (!active()) return;
      message.textContent = t(kind === "complete" ? "action.completed" : "action.changesRequested");
      refresh();
    });
    return [
      h("h3", { class: "ui2-h3" }, t("action.verdict")),
      h("p", { class: "mpw-meta" }, t("action.verdictHint")),
      field(t("action.reviewer"), current.reviewer),
      field(t("action.reviewComment"), current.note),
      h("div", { class: "mpw-row-tags" },
        act(t("action.complete"), () => decide("complete"), true),
        act(t("action.requestChanges"), () => decide("rework"))),
    ];
  }

  async function loadActivity(active: () => boolean, afterUnlock = false): Promise<void> {
    const value = await api.task(token, task.key);
    if (!active()) return;
    const focused = activeElement();
    const hadFocus = focused != null && body.contains?.(focused);
    const session = value.session;
    if (value.status != null) task = { ...task, status: value.status };
    prompt = value.copy_prompt ?? prompt;
    if (timer !== undefined) clearTimeout(timer);
    if (resumeTimer !== undefined) clearTimeout(resumeTimer);
    const content: DomNode[] = [];
    const reviewPanel: DomNode[] = [facts(value)];
    if (session) {
      if (draft?.dispatch !== session.dispatch) {
        draft = { dispatch: session.dispatch, summary: textarea(), line: input("text") };
      }
      content.push(h("p", { class: "mpw-meta" }, `${t("action.worktree")} · ${session.worktree}`));
      if (session.note) content.push(h("p", { class: "mpw-meta" }, session.note));
      const resume = h("div");
      const offerResume = (resumable: boolean) => {
        resume.replaceChildren(...(resumable && task.status !== "review" && task.status !== "done" ? [act(t("action.resume"), () => execute(async (current) => {
          await api.resume(token, session.dispatch);
          if (current()) { await loadActivity(current); refresh(); }
        }))] : []));
      };
      const checkResume = (remaining = 10) => {
        if (!active()) return;
        void api.task(token, task.key).then((next) => {
          if (!active()) return;
          if (next.session?.dispatch === session.dispatch && next.session.resumable) offerResume(true);
          else if (remaining > 0 && next.status !== "review" && next.status !== "done") {
            resumeTimer = setTimeout(() => checkResume(remaining - 1), 500);
          }
        }).catch((error: unknown) => {
          if (active()) message.textContent = t("action.failure", { message: String(error) });
        });
      };
      if (session.runner !== "copy-prompt") content.push(...terminal(draft, session.pty_alive, session.mode === "pty", checkResume));
      offerResume(session.resumable);
      content.push(resume);
      if (task.status !== "review" && task.status !== "ready" && task.status !== "done") {
        const { summary } = draft;
        content.push(field(t("action.summary"), summary), act(t("action.submit"), () => execute(async (current) => {
          await api.done(token, task.key, session.dispatch, summary.value.trim());
          if (!current()) return;
          task = { ...task, status: "review" };
          await loadActivity(current);
          if (!current()) return;
          message.textContent = t("action.submitted");
          refresh();
        }), true));
      }
    } else if (task.status !== "ready") {
      content.push(h("p", { class: "mpw-meta" }, t("action.noSession")));
    }
    if (prompt !== null) {
      const copy = textarea(prompt);
      copy.setAttribute("readonly", "");
      content.push(field(t("action.copy"), copy), act(t("action.copy"), () => execute(async (current) => {
        await navigator.clipboard.writeText(copy.value);
        if (current()) message.textContent = t("action.copied");
      })), pace);
    } else if (session) {
      content.push(pace);
    }
    if (task.status === "review") {
      if (value.review_prompt && value.pr) {
        const review = textarea(value.review_prompt);
        review.setAttribute("readonly", "");
        reviewPanel.push(field(t("action.reviewPrompt", { head: value.pr.head.slice(0, 12) }), review),
          act(t("action.copy"), () => execute(async (current) => {
            await navigator.clipboard.writeText(review.value);
            if (current()) message.textContent = t("action.copied");
          })));
      }
      if (value.review) reviewPanel.push(...verdictForm(value.review.dispatch));
      reviewPanel.push(h("p", { class: "mpw-meta" }, t("action.reviewNote")));
    }
    if (task.status === "ready" && !screen) {
      accounts = await loadAccounts();
      if (!active()) return;
    }
    const owner = task.status === "ready" && !screen ? input("text") : null;
    if (owner) content.push(dispatchForm(owner));
    if (screen) {
      const status = task.status === null ? "" : statusLabel(env.i18n, task.status);
      const acceptance = task.acceptance.length === 0 ? null : h("div", { class: "mpw-stack" },
        h("h3", { class: "ui2-h3" }, t("detail.acceptance")),
        h("ul", {}, ...task.acceptance.map((check) => h("li", {}, check.text))));
      body.replaceChildren(h("div", { class: "mpw-session-grid" },
        h("aside", { class: "mpw-stack", attrs: { "aria-label": t("action.sessionTitle") } },
          h("p", { class: "mpw-meta" }, task.project), h("p", {}, task.title), h("p", { class: "mpw-meta" }, status)),
        h("div", { class: "mpw-stack" }, ...content),
        h("aside", { class: "mpw-stack", attrs: { "aria-label": t("action.review") } }, acceptance, ...reviewPanel),
      ));
    } else {
      body.replaceChildren(...content);
    }
    if (focused && body.contains?.(focused)) focused.focus();
    else if (hadFocus || (afterUnlock && focused == null)) (owner ?? panelHeading)?.focus();
  }

  function draw(): void {
    const label = task.status === "ready" ? "action.work" : task.status === "review" ? "action.review"
      : task.status === "done" ? "action.details" : "action.session";
    const actionable = task.status === "ready" || task.status === "review" || task.status === "claimed"
      || task.status === "in_progress" || task.status === "done";
    if (!open) {
      trigger = act(t(label), () => {
        open = true;
        screen = task.status !== "ready";
        const host = env.credential;
        const secret = input("password");
        const unlock = (): void => execute(async (active) => {
          token = (host === undefined ? secret.value : await host()).trim();
          const [forecast, templates] = await Promise.all([
            api.pace(token).catch(() => []),
            task.status === "ready" ? api.templates(token, task.project).catch(() => []) : Promise.resolve([]),
          ]);
          if (!active()) return;
          quota = forecast;
          versions = templates;
          await loadActivity(active, true);
        });
        // A host that supplies the credential needs no typing: connect at once, and keep the
        // button for a retry if that fails.
        body.replaceChildren(...(host === undefined ? [field(t("action.token"), secret)] : []), act(t("action.unlock"), unlock, true));
        draw();
        layout();
        if (host === undefined) secret.focus();
        else unlock();
      }, true);
      root.replaceChildren(...(actionable ? [trigger] : []));
    } else {
      const close = () => {
        cancelPanel();
        draw();
        layout();
        trigger?.focus();
      };
      const keys = (event: DomEvent) => {
        if (event.defaultPrevented) return;
        if (event.key === "Escape") { event.preventDefault(); close(); }
        if (event.key !== "Tab" || screen) return;
        const controls = Array.from(root.querySelectorAll?.("button, input, select, textarea, summary") ?? [])
          .filter((node) => node.getAttribute("disabled") === null && node.getAttribute("tabindex") !== "-1"
            && node.getClientRects?.().length !== 0);
        const first = controls[0];
        const last = controls.at(-1);
        if ((event.shiftKey ? first : last) === event.target) {
          event.preventDefault();
          (event.shiftKey ? last : first)?.focus();
        }
      };
      panelHeading = h("h2", { class: "ui2-h2", attrs: { id: "mpw-action-title", tabindex: -1 } },
        t(screen ? "action.sessionTitle" : "action.work"));
      const panel = h("section", { class: screen ? "mpw-session" : "mpw-dispatch-dialog",
        attrs: { role: screen ? "region" : "dialog", "aria-modal": screen ? undefined : "true", "aria-labelledby": "mpw-action-title" },
        on: { keydown: keys } },
        h("header", { class: "mpw-stack" },
          panelHeading,
          h("p", { class: "mpw-meta" }, task.title)),
        body, message, h("footer", { class: "mpw-row-tags" }, act(t("action.close"), close)));
      root.replaceChildren(screen ? panel : h("div", { class: "mpw-dialog-scrim" }, panel));
    }
  }

  draw();
  return {
    node: root,
    get sessionView() { return screen; },
    update(detail: TaskDetail) {
      if (detail.status === task.status) return;
      task = detail;
      if (!open) draw();
      else if (token !== "" && !busy) execute(loadActivity);
    },
    destroy() {
      dead = true;
      cancelPanel();
    },
  };
}
