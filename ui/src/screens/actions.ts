import type { DomNode } from "../dom.ts";
import { button } from "../kit/primitives.ts";
import type { OperatorClient, OperatorTask, PaceWarning, PromptVersion, TaskDetail, TaskMode, TaskRunner } from "../types.ts";
import type { Env } from "./common.ts";

/** Keep the open form, finite scrollback and credential in memory across board refreshes. */
export function taskActions(env: Env, initial: TaskDetail, api: OperatorClient, refresh: () => void) {
  const { h } = env.dom;
  const { t, number } = env.i18n;
  const root = h("section", { class: "mpw-actions" });
  const body = h("div", { class: "mpw-stack" });
  const message = h("p", { class: "mpw-meta", attrs: { role: "status" } });
  const pace = h("div", { class: "mpw-stack" });
  let task = initial;
  let open = false;
  let dead = false;
  let revision = 0;
  let busy = false;
  let terminalRevision = 0;
  let token = "";
  let prompt: string | null = null;
  let quota: readonly PaceWarning[] = [];
  let versions: readonly PromptVersion[] = [];
  let timer: ReturnType<typeof setTimeout> | undefined;

  const act = (label: string, onClick: () => void, primary = false) =>
    button(env.dom, { label, variant: primary ? "primary" : "ghost", onClick });
  const field = (label: string, control: DomNode) => h("label", { class: "mpw-action-field" }, h("span", {}, label), control);
  const input = (type: string) => Object.assign(h("input", { attrs: { type, autocomplete: "off" } }), { value: "" });
  const select = (values: readonly [string, string][]) => Object.assign(
    h("select", {}, ...values.map(([value, label]) => h("option", { attrs: { value } }, label))),
    { value: values[0]?.[0] ?? "" },
  );
  const textarea = (value = "") => Object.assign(h("textarea", { attrs: { rows: 3 } }), { value });

  function cancelPanel(): void {
    revision += 1;
    if (timer !== undefined) clearTimeout(timer);
    token = "";
    prompt = null;
    busy = false;
    open = false;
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

  function dispatchForm(): DomNode {
    const owner = input("text");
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
        ...[...versions].reverse().map((item) => h("option", { attrs: { value: String(item.version) } },
          t("action.templateVersion", { number: number(item.version) }))),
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
        const saved = await api.saveTemplate(token, task.project, versions.at(-1)?.version ?? null, templateText.value);
        if (!active()) return;
        versions = saved;
        templateOptions(String(saved.at(-1)?.version ?? ""));
      })));
    const preferences = [field(t("action.mode"), mode), field(t("action.model"), model), field(t("action.effort"), effort)];
    const modeSlot = h("div");
    const update = () => {
      modeSlot.replaceChildren(...(["claude", "codex"].includes(runner.value) ? preferences : []));
      showPace(source.value.trim() || runner.value, quota);
    };
    runner.addEventListener("change", update);
    source.addEventListener("input", update);
    update();
    return h("div", { class: "mpw-stack" },
      field(t("action.owner"), owner), field(t("action.runner"), runner), modeSlot,
      field(t("action.source"), source), pace, editor, checks,
      act(t("action.dispatch"), () => execute(async (active) => {
        const selected = runner.value as TaskRunner;
        const account = source.value.trim();
        const configurable = selected === "claude" || selected === "codex";
        const result = await api.dispatch(token, {
          task: task.key, owner: owner.value.trim(), runner: selected,
          mode: configurable ? mode.value as TaskMode : "headless",
          checks: checkValues.map((value) => value()),
          ...(account === "" ? {} : { source: account }),
          ...(configurable && model.value.trim() ? { model: model.value.trim() } : {}),
          ...(configurable && effort.value ? { effort: effort.value } : {}),
          ...(template.value ? { template_version: Number(template.value) } : {}),
        });
        if (!active()) return;
        prompt = result.prompt;
        refresh();
        await loadActivity(active);
        if (active()) showPace(account || selected, result.pace_warnings);
      }), true),
    );
  }

  function terminal(dispatch: string, alive: boolean, interactive: boolean): DomNode[] {
    let offset = 0;
    const id = revision;
    const outputId = ++terminalRevision;
    const decoder = new TextDecoder();
    const display = h("pre", { class: "mpw-terminal", attrs: { tabindex: 0, "aria-label": t("action.terminal") } });
    const line = input("text");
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
        const text = decoder.decode(bytes, { stream: chunk.alive });
        const previous = chunk.truncated ? `${t("action.truncated")}\n` : display.textContent ?? "";
        display.textContent = (previous + text.replace(/\x1B\[[0-?]*[ -/]*[@-~]/g, "")).slice(-32768);
        if (!chunk.alive) controls.replaceChildren();
        if (chunk.alive || bytes.length > 0) timer = setTimeout(() => void read(), chunk.alive ? 1000 : 0);
      } catch (error) {
        if (!dead && id === revision && outputId === terminalRevision) message.textContent = t("action.failure", { message: String(error) });
      }
    };
    void read();
    return alive && interactive ? [display, controls] : [display];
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

  async function loadActivity(active: () => boolean): Promise<void> {
    const value = await api.task(token, task.key);
    if (!active()) return;
    const session = value.session;
    if (timer !== undefined) clearTimeout(timer);
    const content: DomNode[] = [facts(value)];
    if (session) {
      content.push(h("p", { class: "mpw-meta" }, `${t("action.worktree")} · ${session.worktree}`));
      if (session.note) content.push(h("p", { class: "mpw-meta" }, session.note));
      if (session.runner !== "copy-prompt") content.push(...terminal(session.dispatch, session.pty_alive, session.mode === "pty"));
      if (session.resumable && task.status !== "review") {
        content.push(act(t("action.resume"), () => execute(async (current) => {
          await api.resume(token, session.dispatch);
          if (current()) await loadActivity(current);
        })));
      }
      if (task.status !== "review") {
        const summary = textarea();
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
    } else if (task.status === "ready") {
      content.push(dispatchForm());
    } else {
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
        content.push(field(t("action.reviewPrompt", { head: value.pr.head.slice(0, 12) }), review),
          act(t("action.copy"), () => execute(async (current) => {
            await navigator.clipboard.writeText(review.value);
            if (current()) message.textContent = t("action.copied");
          })));
      }
      content.push(h("p", { class: "mpw-meta" }, t("action.reviewNote")));
    }
    body.replaceChildren(...content);
  }

  function draw(): void {
    const label = task.status === "ready" ? "action.work" : task.status === "review" ? "action.review"
      : task.status === "done" ? "action.details" : "action.session";
    const actionable = task.status === "ready" || task.status === "review" || task.status === "claimed"
      || task.status === "in_progress" || task.status === "done";
    if (!open) {
      root.replaceChildren(...(actionable ? [act(t(label), () => {
        open = true;
        const secret = input("password");
        body.replaceChildren(field(t("action.token"), secret), act(t("action.unlock"), () => execute(async (active) => {
          token = secret.value.trim();
          const [forecast, templates] = await Promise.all([
            api.pace(token).catch(() => []),
            task.status === "ready" ? api.templates(token, task.project).catch(() => []) : Promise.resolve([]),
          ]);
          if (!active()) return;
          quota = forecast;
          versions = templates;
          await loadActivity(active);
        }), true));
        draw();
        secret.focus();
      }, true)] : []));
    } else {
      root.replaceChildren(body, message, act(t("action.close"), () => {
        cancelPanel();
        draw();
      }));
    }
  }

  draw();
  return {
    node: root,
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
