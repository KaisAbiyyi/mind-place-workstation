import type { Child, DomNode } from "../dom.ts";
import { banner, card, tag } from "../kit/primitives.ts";
import { terminalView, type TerminalView } from "../terminal/view.ts";
import type { AgentStatus, InitPlan, InitSurvey, WorkspaceClient, WorkspaceProject, WorkspaceSession } from "../workspace-types.ts";
import { accountChoices, startingAccount, usableAccounts } from "./agents.ts";
import { heading, type Env } from "./common.ts";
import { checkbox, field, panel, selectInput, textArea, textInput, type Control, type Gate, type Panel } from "./panel.ts";

const MAX_FILES = 200;

interface Draft {
  readonly title: Control;
  readonly body: Control;
  readonly keep: ReturnType<typeof checkbox>;
  readonly source: InitPlan["rules"][number]["source"];
  readonly problem: string | null;
}

interface Loaded {
  readonly project: WorkspaceProject | null;
  readonly survey: InitSurvey | null;
  readonly agents: readonly AgentStatus[];
  readonly plan: InitPlan | null;
  readonly session: WorkspaceSession | null;
}

function bytes(env: Env, value: number): string {
  const units = ["B", "KB", "MB", "GB"];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${env.i18n.number(Math.round(size * 10) / 10)} ${units[unit] ?? ""}`;
}

/**
 * Initialization of one folder: what MPW found, the plan an agent proposes in its own
 * terminal, the owner's review, and only then the change. Nothing in the folder changes
 * before "Terapkan".
 */
export function initScreen(env: Env, gate: Gate, api: WorkspaceClient, id: string, pollMs: number): Panel {
  const { h } = env.dom;
  const { t } = env.i18n;
  let terminal: { id: string; view: TerminalView; live: boolean } | undefined;
  let survey: InitSurvey | null = null;
  let drafts: Draft[] = [];
  let planSeen = "";
  let exclude: readonly string[] = [];
  let unmatched: readonly string[] = [];
  /** What MPW last put in the .gitignore field, and whether the owner has made it their own. */
  let filled = "";
  let edited = false;
  /** The plan's .gitignore while the owner's own text is kept in the field. */
  let offered: string | null = null;
  let finished = false;
  const ignore = textArea(env, "init-gitignore", "", 10);
  const account = selectInput(env, "init-account", () => self.redraw());
  const name = textInput(env, "init-name");
  const email = textInput(env, "init-email", "", { type: "email" });

  async function look(token: string, gitignore?: string): Promise<InitSurvey> {
    const before = ignore.value;
    survey = await api.survey(token, id, gitignore);
    // What was typed while the answer was on its way stays.
    if (survey.gitignore !== null && ignore.value === before) {
      ignore.value = survey.gitignore;
      filled = survey.gitignore;
    }
    return survey;
  }

  function attach(session: string): void {
    if (terminal?.id === session) {
      return;
    }
    terminal?.view.destroy();
    terminal = {
      id: session,
      live: true,
      view: terminalView(
        env,
        {
          read: (offset, wait) => gate.run((token) => api.read(token, session, offset, wait)),
          send: (data) => gate.run((token) => api.send(token, session, data)),
          resize: (cols, rows) => gate.run((token) => api.resize(token, session, cols, rows)),
        },
        {
          label: t("init.terminal"),
          onExit: () => {
            if (terminal?.id === session) terminal.live = false;
            void self.reload();
          },
        },
      ),
    };
  }

  /** Takes a new plan over into the fields, once; later edits by the owner stay. */
  async function adopt(token: string, plan: InitPlan): Promise<void> {
    const key = JSON.stringify(plan);
    if (key === planSeen) {
      return;
    }
    planSeen = key;
    if (!plan.valid) {
      return;
    }
    exclude = plan.exclude;
    unmatched = plan.exclude_unmatched;
    drafts = plan.rules.map((rule, index) => ({
      title: textInput(env, `draft-title:${index}`, rule.title),
      body: textArea(env, `draft-body:${index}`, rule.body),
      keep: checkbox(env, `draft-keep:${index}`, t("init.rule.keep"), rule.problem === null, () => self.redraw()),
      source: rule.source,
      problem: rule.problem,
    }));
    offered = null;
    if (plan.gitignore !== null && survey?.new_repository === true) {
      edited ||= ignore.value !== filled;
      if (!edited) {
        await look(token, plan.gitignore);
      } else if (plan.gitignore.trim() !== ignore.value.trim()) {
        offered = plan.gitignore;
      }
    }
  }

  async function load(token: string): Promise<Loaded> {
    const projects = await api.projects(token);
    const project = projects.find((item) => item.id === id) ?? null;
    if (project === null || project.state === "ready") {
      return { project, survey, agents: [], plan: null, session: null };
    }
    const first = survey === null;
    const [agents, sessions, plan] = await Promise.all([api.agents(token), api.sessions(token), api.plan(token, id)]);
    if (first) {
      await look(token);
    }
    if (plan !== null) {
      await adopt(token, plan);
    }
    const session = sessions.find((item) => item.kind === "plan" && item.project === id && item.alive) ?? null;
    if (session !== null) {
      attach(session.id);
    }
    return { project, survey, agents, plan, session };
  }

  // ------------------------------------------------------------ the parts of the page

  function found(now: InitSurvey): DomNode {
    const facts: [string, string][] = [
      [t("init.git"), t(`init.git.${now.git}`, { changes: now.changes })],
      [t("init.store"), t(now.store ? "init.store.yes" : "init.store.no")],
      [t("init.files"), t("init.files.value", { files: env.i18n.number(now.files), size: bytes(env, now.bytes) })],
    ];
    return card(
      env.dom,
      { title: t("init.survey.title"), titleId: "mpw-init-survey", subtitle: t("init.survey.lead") },
      h("dl", { class: "mpw-facts" }, ...facts.flatMap(([label, value]) => [h("dt", {}, label), h("dd", {}, value)])),
      now.inside_repository ? h("p", { class: "mpw-meta" }, t("init.inside")) : null,
      now.truncated ? banner(env.dom, { tone: "warn", title: t("init.truncated"), message: t("init.truncated.body") }) : null,
      now.store_problem === null ? null : h("p", { class: "mpw-error", attrs: { role: "alert" } }, now.store_problem),
      now.rule_files.length === 0
        ? h("p", { class: "mpw-meta" }, t("init.ruleFiles.none"))
        : h(
            "div",
            { class: "mpw-section" },
            h("p", { class: "mpw-info__label" }, t("init.ruleFiles")),
            h("ul", { class: "mpw-list" }, ...now.rule_files.map((file) => h("li", {}, h("code", { class: "mpw-code" }, file.path)))),
          ),
      now.large.length === 0
        ? null
        : h(
            "details",
            {},
            h("summary", {}, t("init.large", { count: now.large.length })),
            h("ul", { class: "mpw-list" }, ...now.large.map((file) => h("li", {}, h("code", { class: "mpw-code" }, file.path), ` · ${bytes(env, file.bytes)}`))),
          ),
    );
  }

  function planning(data: Loaded, ui: Panel): DomNode {
    const ready = usableAccounts(data.agents).filter((agent) => agent.state === "ready");
    const wanted = account.value !== "" ? account.value : startingAccount(data.agents, data.project?.last_profile);
    account.choices(accountChoices(env, data.agents, wanted), wanted);
    const chosen = ready.find((agent) => agent.id === account.value);
    const live = terminal?.live === true;
    const body: Child[] = [];
    if (terminal !== undefined) {
      body.push(
        h("p", { class: "mpw-meta" }, t(live ? "init.plan.running" : "init.plan.ended")),
        terminal.view.node,
      );
    }
    if (live) {
      const current = terminal?.id ?? "";
      body.push(
        data.plan?.valid === true ? h("p", { class: "mpw-meta", attrs: { role: "status" } }, t("init.plan.arrived")) : null,
        h(
          "div",
          { class: "mpw-row-tags" },
          ui.button("init-close", {
            label: t("init.plan.close"),
            variant: data.plan?.valid === true ? "primary" : "secondary",
            onClick: () => ui.act(async (token) => void (await api.close(token, current))),
          }),
        ),
      );
    } else if (ready.length === 0) {
      body.push(
        h("p", { class: "mpw-meta" }, t("init.plan.noAgent")),
        h("div", { class: "mpw-row-tags" }, ui.button("init-agents", { label: t("init.plan.setup"), onClick: () => env.nav.openTab("settings") })),
      );
    } else {
      body.push(
        field(env, t("session.account"), account,
          account.value !== "" && !usableAccounts(data.agents).some((agent) => agent.id === account.value)
            ? t("session.account.lost") : undefined),
        h(
          "div",
          { class: "mpw-row-tags" },
          ui.button("init-plan", {
            label: t(data.plan === null ? "init.plan.start" : "init.plan.again"),
            variant: data.plan === null ? "primary" : "secondary",
            disabled: chosen === undefined,
            onClick: () =>
              ui.act(async (token) => {
                if (chosen === undefined) return;
                const started = await api.startPlan(token, { id, provider: chosen.provider, profile: chosen.id });
                attach(started.id);
              }),
          }),
        ),
      );
    }
    if (data.plan !== null && !data.plan.valid) {
      body.push(banner(env.dom, { tone: "warn", title: t("init.plan.invalid"), message: t("init.plan.invalid.body") }));
    }
    for (const problem of data.plan?.problems ?? []) {
      body.push(h("p", { class: "mpw-error" }, t("init.plan.problem", { title: problem.title, message: problem.message })));
    }
    return card(env.dom, { title: t("init.plan.title"), titleId: "mpw-init-plan", subtitle: t("init.plan.lead") }, ...body);
  }

  function rulesReview(): DomNode {
    return card(
      env.dom,
      { title: t("init.rules.title"), titleId: "mpw-init-rules", subtitle: t("init.rules.lead") },
      drafts.length === 0
        ? h("p", { class: "mpw-meta" }, t("init.rules.none"))
        : h(
            "div",
            { class: "mpw-stack" },
            ...drafts.map((draft, index) =>
              h(
                "fieldset",
                { class: "mpw-draft", attrs: { "data-draft": index, "data-keep": String(draft.keep.on()) } },
                h("legend", { class: "mpw-meta" }, t(draft.source.start_line === draft.source.end_line ? "init.rule.source.line" : "init.rule.source", {
                  path: draft.source.path, from: draft.source.start_line, to: draft.source.end_line,
                })),
                draft.keep.node,
                draft.problem === null ? null : h("p", { class: "mpw-error" }, draft.problem),
                draft.keep.on() ? field(env, t("rule.title"), draft.title) : h("p", { class: "mpw-meta" }, draft.title.value),
                draft.keep.on() ? field(env, t("rule.body"), draft.body) : null,
              ),
            ),
          ),
    );
  }

  function planIgnore(text: string, ui: Panel): DomNode {
    const proposed = textArea(env, "init-gitignore-plan", text, 6);
    proposed.setAttribute("readonly", "");
    return h(
      "div",
      { class: "mpw-stack", attrs: { "data-plan-ignore": "true" } },
      h("p", { class: "mpw-meta", attrs: { role: "status" } }, t("init.gitignore.kept")),
      field(env, t("init.gitignore.plan"), proposed),
      h("div", { class: "mpw-row-tags" }, ui.button("init-use-plan-ignore", {
        label: t("init.gitignore.plan.use"),
        onClick: () =>
          ui.act(async (token) => {
            await look(token, text);
            edited = false;
            offered = null;
          }),
      })),
    );
  }

  function review(now: InitSurvey, ui: Panel): DomNode {
    const files = now.commit_files.filter((file) =>
      file === ".gitignore" || file.startsWith(".mindplace/") || !exclude.some((entry) => (entry.endsWith("/") ? file.startsWith(entry) : file === entry)));
    const total = now.new_repository ? now.commit_total - (now.commit_files.length - files.length) : now.commit_total;
    return card(
      env.dom,
      { title: t("init.review.title"), titleId: "mpw-init-review", subtitle: t(now.new_repository ? "init.review.new" : "init.review.existing") },
      now.new_repository
        ? h(
            "div",
            { class: "mpw-stack" },
            field(env, t("init.gitignore"), ignore, t("init.gitignore.hint")),
            h("div", { class: "mpw-row-tags" }, ui.button("init-recount", {
              label: t("init.recount"),
              variant: "ghost",
              onClick: () => {
                edited ||= ignore.value !== filled;
                ui.act(async (token) => void (await look(token, ignore.value)));
              },
            })),
            offered === null ? null : planIgnore(offered, ui),
          )
        : null,
      h(
        "details",
        { attrs: { "data-commit": "true" } },
        h("summary", {}, t("init.commit.files", { count: total })),
        h("ul", { class: "mpw-list" }, ...files.slice(0, MAX_FILES).map((file) => h("li", {}, h("code", { class: "mpw-code" }, file)))),
        total > Math.min(files.length, MAX_FILES) ? h("p", { class: "mpw-meta" }, t("init.commit.more", { count: total - Math.min(files.length, MAX_FILES) })) : null,
      ),
      exclude.length === 0 || !now.new_repository
        ? null
        : h("p", { class: "mpw-meta" }, t("init.commit.excluded", { files: exclude.join(", ") })),
      unmatched.length === 0 || !now.new_repository
        ? null
        : h("p", { class: "mpw-error", attrs: { "data-unmatched": "true" } }, t("init.commit.unmatched", { entries: unmatched.join(", ") })),
      now.store ? null : h("p", { class: "mpw-meta" }, t("init.commit.store")),
      h("p", { class: "mpw-meta" }, t("init.commit.message", { message: now.commit_message })),
      now.git === "dirty" ? h("p", { class: "mpw-meta", attrs: { "data-dirty": "true" } }, t("init.commit.dirty", { count: now.changes })) : null,
      now.identity.ready
        ? null
        : h(
            "div",
            { class: "mpw-stack", attrs: { "data-identity": "true" } },
            h("p", { class: "mpw-meta" }, t("init.identity.lead")),
            field(env, t("init.identity.name"), name),
            field(env, t("init.identity.email"), email),
          ),
    );
  }

  function apply(now: InitSurvey, ui: Panel): void {
    const kept = drafts.filter((draft) => draft.keep.on());
    ui.act(async (token) => {
      await api.apply(token, {
        id,
        ...(now.new_repository ? { gitignore: ignore.value } : {}),
        exclude: now.new_repository ? exclude : [],
        rules: kept.map((draft) => ({ title: draft.title.value.trim(), body: draft.body.value.trim(), source: draft.source })),
        ...(now.identity.ready ? {} : { identity: { name: name.value.trim(), email: email.value.trim() } }),
      });
      finished = true;
    });
  }

  const self = panel(env, gate, {
    pollMs,
    head: () => [heading(env, "h1", "mpw-title", t("init.title")), h("p", { class: "ui2-lead" }, t("init.lead"))],
    load,
    draw: (data, ui) => {
      const project = data.project;
      if (project === null) {
        return [banner(env.dom, { tone: "warn", title: t("init.gone"), message: t("init.gone.body") })];
      }
      const title = h("div", { class: "mpw-row-tags" }, h("strong", {}, project.name), tag(env.dom, t(`projects.state.${project.state}`)), h("span", { class: "mpw-meta" }, project.path));
      if (project.state === "ready") {
        return [
          title,
          card(
            env.dom,
            { title: t(finished ? "init.done" : "init.already"), titleId: "mpw-init-done", subtitle: t("init.done.body", { count: drafts.filter((draft) => draft.keep.on()).length }) },
            h(
              "div",
              { class: "mpw-row-tags" },
              ui.button("init-open", { label: t("init.open"), variant: "primary", onClick: () => env.nav.openProject(project.topics.length === 1 ? (project.topics[0] ?? id) : id) }),
              ui.button("init-session", { label: t("session.new"), onClick: () => env.nav.newSession(id) }),
            ),
          ),
        ];
      }
      const now = survey;
      if (now === null) {
        return [title];
      }
      const blocked = terminal?.live === true;
      return [
        title,
        project.error === null ? null : banner(env.dom, { tone: "danger", title: t("init.failed"), message: project.error }),
        found(now),
        planning(data, ui),
        rulesReview(),
        review(now, ui),
        h(
          "div",
          { class: "mpw-stack" },
          blocked ? h("p", { class: "mpw-meta" }, t("init.apply.blocked")) : null,
          h("div", { class: "mpw-row-tags" }, ui.button("init-apply", {
            label: t("init.apply"),
            variant: "primary",
            disabled: blocked || now.git === "unsupported" || now.store_problem !== null,
            onClick: () => apply(now, ui),
          })),
        ),
      ];
    },
  });
  return {
    ...self,
    destroy(): void {
      terminal?.view.destroy();
      self.destroy();
    },
  };
}
