import type { Child, DomEvent, DomNode } from "../dom.ts";
import { banner, button, card, emptyState, listCard, listRow, segmented, tag } from "../kit/primitives.ts";
import type {
  EvalClient,
  EvalCondition,
  EvalExperiment,
  EvalExperimentSummary,
  EvalJob,
  EvalPlanTrial,
  EvalReport,
  EvalState,
  EvalTask,
  EvalTrialDetail,
} from "../types.ts";
import type { Env } from "./common.ts";
import { heading } from "./common.ts";
import {
  CONDITION_ORDER,
  EFFORTS,
  combinedHash,
  curveOf,
  distillerOf,
  envToText,
  isPlainId,
  lockOf,
  orderedConditions,
  percent,
  planCounts,
  pValue,
  runnable,
  textToEnv,
  usageLimit,
  withDistiller,
} from "./eval-model.ts";

export type EvalSection = "setup" | "contracts" | "batch" | "report";
type Scope = "all" | "train" | "held_out";
type Field = DomNode & { value: string; checked: boolean };
type Dialog = "run" | "freeze";

const SECTIONS: readonly EvalSection[] = ["setup", "contracts", "batch", "report"];
const TRIAL_PAGE = 25;
const REQUIRES_NOTE =
  "the owner's choice of distiller model, and `--promoter-tier planner` on the learn command (without it C learns nothing)";

export interface EvalStudioOptions {
  /** How often a running job is looked at again, in milliseconds. */
  readonly pollMs: number;
  /** The element that has keyboard focus, so a redraw can give it back. */
  readonly activeElement: () => DomNode | null | undefined;
}

/**
 * The Evaluation screen (`MPW-WP23`): the whole experiment from setup to report, by clicks,
 * through `/v1/operator/eval/*`. Only the run starts the agent and spends model quota, and it
 * asks for the experiment's name first. The credential, the drafts and what the person has open
 * stay in memory; the address never carries an id. Everything shown is built with text nodes.
 */
export function evalStudio(initial: Env, api: EvalClient, options: EvalStudioOptions) {
  let env = initial;
  const { h, svg } = env.dom;
  const t: Env["i18n"]["t"] = (key, params) => env.i18n.t(key, params);
  const root = h("section", { class: "mpw-eval" });
  const statusLine = h("p", { class: "mpw-meta", attrs: { role: "status", "aria-live": "polite" } });

  let dead = false;
  let busy = false;
  let token = "";
  let connected = false;
  let experiments: readonly EvalExperimentSummary[] = [];
  let selected: string | null = null;
  let state: EvalState | null = null;
  let signature = "";
  let generation = 0;
  let section: EvalSection = "setup";
  let dialog: Dialog | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let scope: Scope = "all";
  let shownTrials = TRIAL_PAGE;
  let contractTask: string | null = null;
  let contractTexts: Readonly<Record<string, string>> = {};
  let checked: { readonly gaps: readonly { task: string; missing: readonly string[] }[]; readonly without: readonly string[] } | null = null;
  let frozenHash: string | null = null;
  let built: { readonly tasks: number; readonly train: number; readonly heldOut: number } | null = null;
  let inspected: { readonly trial: string; readonly detail: EvalTrialDetail | null; readonly failed: string | null } | null = null;
  let copyText: string | null = null;
  let distillerLoaded = false;
  let batchLive: { readonly estimate: DomNode; readonly problem: DomNode; readonly run: DomNode } | null = null;
  const library = new Map<string, EvalCondition>();
  const distiller = new Map<string, number>();
  const drafts = new Map<string, string | boolean>();
  let fields: { key: string; node: Field; check: boolean }[] = [];

  // ------------------------------------------------------------ helpers

  const text = (key: string): string => {
    const value = drafts.get(key);
    return typeof value === "string" ? value : "";
  };
  const flag = (key: string): boolean => drafts.get(key) === true;
  const capture = (): void => {
    for (const { key, node, check } of fields) drafts.set(key, check ? Boolean(node.checked) : String(node.value ?? ""));
  };
  const input = (key: string, type = "text", disabled = false, fid?: string, after?: () => void): Field => {
    const node = Object.assign(h("input", { attrs: { type, autocomplete: "off", ...(disabled ? { disabled: "" } : {}),
      ...(fid === undefined ? {} : { "data-fid": fid }) } }),
      { value: text(key), checked: false });
    node.addEventListener("input", () => { drafts.set(key, node.value); after?.(); });
    fields.push({ key, node, check: false });
    return node;
  };
  const toggle = (key: string, disabled = false, after?: () => void): Field => {
    const node = Object.assign(h("input", { attrs: { type: "checkbox", ...(disabled ? { disabled: "" } : {}) } }),
      { value: "", checked: flag(key) });
    node.addEventListener("change", () => { drafts.set(key, node.checked); after?.(); });
    fields.push({ key, node, check: true });
    return node;
  };
  const choose = (key: string, options: readonly (readonly [string, string])[], disabled = false): Field => {
    const node = Object.assign(
      h("select", { attrs: disabled ? { disabled: "" } : {} },
        ...options.map(([value, label]) => h("option", { attrs: { value } }, label))),
      { value: text(key), checked: false },
    );
    node.addEventListener("change", () => drafts.set(key, node.value));
    fields.push({ key, node, check: false });
    return node;
  };
  const area = (key: string, rows: number, readonly = false): Field => {
    const node = Object.assign(h("textarea", { attrs: { rows, ...(readonly ? { readonly: "" } : {}) } }),
      { value: text(key), checked: false });
    node.addEventListener("input", () => drafts.set(key, node.value));
    fields.push({ key, node, check: false });
    return node;
  };
  const labelled = (name: string, control: DomNode, hint?: string): DomNode =>
    h("label", { class: "mpw-action-field" }, h("span", {}, name), control,
      hint === undefined || hint === "" ? null : h("span", { class: "mpw-meta" }, hint));
  const checkbox = (name: string, control: DomNode): DomNode =>
    h("label", { class: "mpw-row-tags" }, control, h("span", {}, name));
  const act = (label: string, fid: string, onClick: () => void, variant: "primary" | "secondary" | "ghost" = "secondary",
    disabled = false): DomNode =>
    button(env.dom, { label, variant, disabled, attrs: { "data-fid": fid }, onClick });
  const say = (message: string): void => {
    statusLine.textContent = message;
  };
  const fail = (error: unknown): void => {
    say(t("eval.failure", { message: error instanceof Error ? error.message : String(error) }));
  };
  const pct = (value: number | null): string => percent(value, env.i18n.locale === "id" ? "," : ".");
  const num = (value: number | null, digits = 0): string =>
    value === null ? "–" : env.i18n.number(Number(value.toFixed(digits)));

  /** One operation at a time; a failure is said, never swallowed. */
  function execute(operation: () => Promise<void>, working?: string): void {
    if (busy || dead) return;
    capture();
    busy = true;
    say(working ?? t("eval.working"));
    void operation().then(() => {
      if (!dead && statusLine.textContent === (working ?? t("eval.working"))) say("");
    }).catch((error: unknown) => {
      if (!dead) fail(error);
    }).finally(() => {
      busy = false;
    });
  }

  function remember(next: EvalState): void {
    for (const [name, condition] of Object.entries(next.experiment.conditions)) library.set(name, condition);
  }

  function seedSetup(next: EvalState): void {
    const e = next.experiment;
    drafts.set("setup.repo", e.repo);
    drafts.set("setup.branch", e.branch);
    drafts.set("setup.model", e.model);
    drafts.set("setup.effort", e.effort);
    drafts.set("setup.replicates", String(e.replicates));
    drafts.set("setup.provider", e.provider);
    drafts.set("setup.env", envToText(e.env));
    drafts.set("setup.mpw_project", e.mpw_project ?? "");
    drafts.set("setup.work_dir", next.work_dir ?? "");
    for (const name of library.keys()) drafts.set(`cond.${name}`, name in e.conditions);
    const learned = distillerOf(e.conditions["C"]);
    drafts.set("setup.distiller", learned.model);
    drafts.set("setup.planner", learned.planner);
  }

  // ------------------------------------------------------------ data

  async function loadList(): Promise<void> {
    experiments = await api.experiments(token);
  }

  async function refresh(): Promise<void> {
    const id = selected;
    if (id === null || dead) return;
    const mine = ++generation;
    try {
      const next = await api.state(token, id);
      if (dead || mine !== generation || selected !== id) return;
      remember(next);
      const moved = state !== null && state.plan?.trials_done !== next.plan?.trials_done;
      if (state === null) seedSetup(next);
      state = next;
      const key = JSON.stringify(next);
      if (key !== signature) {
        signature = key;
        draw();
      }
      // More trials finished since the distiller tokens were summed: sum them again.
      if (moved && distillerLoaded) {
        distillerLoaded = false;
        if (section === "report") void loadDistiller();
      }
      if (frozenHash === null && next.contracts.frozen !== null) {
        const files = next.contracts.frozen.files;
        void combinedHash(files).then((hash) => {
          if (!dead && hash !== null && selected === id) {
            frozenHash = hash;
            draw();
          }
        });
      }
    } catch (error) {
      if (!dead && mine === generation) fail(error);
    }
    schedule();
  }

  function schedule(): void {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    if (dead || selected === null || state === null) return;
    if (state.job?.status === "running" || state.active_job !== null) {
      timer = setTimeout(() => void refresh(), options.pollMs);
    }
  }

  async function selectExperiment(id: string | null): Promise<void> {
    distillerLoaded = false;
    selected = id;
    state = null;
    signature = "";
    contractTask = null;
    contractTexts = {};
    checked = null;
    frozenHash = null;
    built = null;
    inspected = null;
    copyText = null;
    shownTrials = TRIAL_PAGE;
    distiller.clear();
    library.clear();
    for (const key of [...drafts.keys()]) {
      if (["setup.", "cond.", "batch.", "report.", "contract.", "dialog."].some((prefix) => key.startsWith(prefix))) drafts.delete(key);
    }
    // draw() captures the fields still on screen; those belong to the experiment being left.
    fields = [];
    draw();
    if (id !== null) await refresh();
  }

  async function afterChange(): Promise<void> {
    await loadList();
    state = null;
    await refresh();
    const current = state as EvalState | null;
    if (current !== null) seedSetup(current);
    signature = "";
    draw();
  }

  // ------------------------------------------------------------ actions

  function experimentOf(): EvalExperiment | null {
    return state?.experiment ?? null;
  }

  function saveSetup(): void {
    const current = state;
    const id = selected;
    if (current === null || id === null) return;
    execute(async () => {
      const replicates = Number(text("setup.replicates"));
      if (!Number.isInteger(replicates) || replicates < 1) throw new Error(t("eval.setup.badReplicates"));
      const parsed = textToEnv(text("setup.env"));
      if ("badLine" in parsed) throw new Error(t("eval.setup.badEnv", { line: parsed.badLine }));
      const names = orderedConditions(library.keys()).filter((name) => flag(`cond.${name}`));
      if (names.length === 0) throw new Error(t("eval.setup.noCondition"));
      const conditions: Record<string, EvalCondition> = {};
      for (const name of names) {
        const base = library.get(name);
        if (base === undefined) continue;
        conditions[name] = name === "C"
          ? withDistiller(base, text("setup.distiller"), flag("setup.planner"), REQUIRES_NOTE)
          : base;
      }
      const workDir = text("setup.work_dir").trim();
      const experiment: EvalExperiment = {
        ...current.experiment,
        repo: text("setup.repo").trim(),
        branch: text("setup.branch").trim() || "HEAD",
        model: text("setup.model").trim(),
        effort: text("setup.effort").trim(),
        replicates,
        provider: text("setup.provider") as EvalExperiment["provider"],
        env: parsed.env,
        mpw_project: text("setup.mpw_project").trim() === "" ? null : text("setup.mpw_project").trim(),
        conditions,
      };
      await api.init(token, { exp: id, experiment, ...(workDir === "" ? {} : { work_dir: workDir }) });
      if (dead) return;
      await afterChange();
      say(t("eval.setup.saved"));
    });
  }

  function createExperiment(): void {
    execute(async () => {
      const id = text("new.id").trim();
      const repo = text("new.repo").trim();
      if (!isPlainId(id)) throw new Error(t("eval.new.badId"));
      if (repo === "") throw new Error(t("eval.new.noRepo"));
      await api.init(token, { exp: id, repo });
      if (dead) return;
      await loadList();
      drafts.delete("new.id");
      drafts.delete("new.repo");
      await selectExperiment(id);
      say(t("eval.new.created"));
    });
  }

  function buildTasks(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      const raw = text("setup.limit").trim();
      const limit = raw === "" ? undefined : Number(raw);
      if (limit !== undefined && (!Number.isInteger(limit) || limit < 1)) throw new Error(t("eval.setup.badLimit"));
      const result = await api.build(token, id, limit);
      if (dead) return;
      built = { tasks: result.tasks, train: result.train, heldOut: result.held_out };
      await refresh();
      say(t("eval.setup.built", { count: result.tasks, train: result.train, held: result.held_out }));
    });
  }

  function validateOracles(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      await api.validate(token, id);
      if (dead) return;
      section = "setup";
      await refresh();
      say(t("eval.setup.validating"));
    });
  }

  function openContract(task: string): void {
    contractTask = task;
    drafts.set("contract.text", contractTexts[task] ?? "");
    draw(`eval:task:${task}`);
  }

  async function loadContracts(): Promise<void> {
    const id = selected;
    if (id === null) return;
    const result = await api.contracts(token, id);
    if (dead || selected !== id) return;
    contractTexts = result.contracts;
    if (contractTask !== null) drafts.set("contract.text", contractTexts[contractTask] ?? "");
    draw();
  }

  function saveContract(): void {
    const id = selected;
    const task = contractTask;
    if (id === null || task === null) return;
    execute(async () => {
      const body = text("contract.text");
      await api.saveContract(token, id, task, body);
      if (dead) return;
      contractTexts = { ...contractTexts, [task]: body };
      checked = null;
      await refresh();
      say(t("eval.contracts.saved"));
    });
  }

  function importContracts(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      let parsed: unknown;
      try {
        parsed = JSON.parse(text("contract.import"));
      } catch {
        throw new Error(t("eval.contracts.badImport"));
      }
      const entries = typeof parsed === "object" && parsed !== null && !Array.isArray(parsed) ? Object.entries(parsed) : null;
      if (entries === null || entries.length === 0 || entries.some(([, body]) => typeof body !== "string")) {
        throw new Error(t("eval.contracts.badImport"));
      }
      const result = await api.importContracts(token, id, Object.fromEntries(entries) as Record<string, string>);
      if (dead) return;
      drafts.delete("contract.import");
      checked = null;
      await loadContracts();
      await refresh();
      say(t("eval.contracts.imported", { count: result.imported }));
    });
  }

  function checkContracts(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      const result = await api.checkContracts(token, id);
      if (dead) return;
      // The daemon lists every task that has a contract, with `missing: []` when it is complete.
      const gaps = result.gaps.filter((gap) => gap.missing.length > 0);
      checked = { gaps, without: result.without_contract };
      draw("eval:check");
      say(gaps.length === 0 && result.without_contract.length === 0 ? t("eval.contracts.complete") : "");
    });
  }

  function freezeContracts(): void {
    const id = selected;
    if (id === null) return;
    dialog = null;
    execute(async () => {
      const result = await api.freezeContracts(token, id);
      if (dead) return;
      frozenHash = result.hash;
      await refresh();
      draw("eval:freeze");
      say(t("eval.contracts.frozenNow"));
    });
  }

  function currentFilter(): { conditions: Set<string>; replicates: Set<number>; max: number | null; badMax: boolean } {
    const e = experimentOf();
    const names = e === null ? [] : orderedConditions(Object.keys(e.conditions));
    const conditions = new Set(names.filter((name) => !drafts.has(`batch.cond.${name}`) || flag(`batch.cond.${name}`)));
    const replicates = new Set<number>();
    for (let n = 1; n <= (e?.replicates ?? 0); n += 1) {
      if (!drafts.has(`batch.rep.${n}`) || flag(`batch.rep.${n}`)) replicates.add(n);
    }
    const raw = text("batch.max").trim();
    const max = raw === "" ? null : Number(raw);
    const badMax = max !== null && !(Number.isInteger(max) && max > 0);
    return { conditions, replicates, max: badMax ? null : max, badMax };
  }

  /**
   * Why a run must not start under the current choices, or null. The daemon reads an empty
   * `conditions` or `replicates` list as "everything", so an empty choice here must never be sent.
   */
  function batchProblem(plan: EvalState["plan"]): string | null {
    const filter = currentFilter();
    if (filter.badMax) return t("eval.batch.problem.max");
    if (filter.conditions.size === 0 || filter.replicates.size === 0) return t("eval.batch.problem.empty");
    if (runnable(plan, filter) === 0) return t("eval.batch.problem.none");
    return null;
  }

  /** Keeps the estimate, the problem line and the run button in step with the choices, without a redraw. */
  function syncBatch(): void {
    const live = batchLive;
    const current = state;
    if (live === null || current === null) return;
    const wanted = runnable(current.plan, currentFilter());
    live.estimate.textContent = t("eval.batch.estimate", { count: wanted });
    live.estimate.setAttribute("data-estimate", String(wanted));
    const problem = batchProblem(current.plan);
    live.problem.textContent = problem ?? "";
    live.run.setAttribute("aria-disabled", problem === null ? "false" : "true");
  }

  /** The only way to the run dialog (button and usage-limit banner): refuses a choice that would misfire. */
  function openRunDialog(): void {
    capture();
    const current = state;
    if (current === null) return;
    const problem = batchProblem(current.plan);
    if (problem !== null) {
      syncBatch();
      say(problem);
      return;
    }
    dialog = "run";
    draw("eval:dialog-name");
  }

  function startRun(): void {
    capture();
    const id = selected;
    const current = state;
    if (id === null || current === null) return;
    const typed = text("dialog.name").trim();
    // The daemon checks this too; refusing here keeps the click from even being sent.
    if (typed !== current.experiment.name) {
      say(t("eval.confirm.mismatch"));
      return;
    }
    const problem = batchProblem(current.plan);
    if (problem !== null) {
      dialog = null;
      drafts.delete("dialog.name");
      draw("eval:run");
      say(problem);
      return;
    }
    const filter = currentFilter();
    const e = current.experiment;
    const allConditions = Object.keys(e.conditions);
    const allReplicates = e.replicates;
    dialog = null;
    drafts.delete("dialog.name");
    draw("eval:run");
    execute(async () => {
      await api.run(token, {
        exp: id,
        confirm_name: typed,
        ...(filter.max === null ? {} : { max_trials: filter.max }),
        ...(filter.conditions.size === allConditions.length ? {} : { conditions: [...filter.conditions] }),
        ...(filter.replicates.size === allReplicates ? {} : { replicates: [...filter.replicates] }),
      });
      if (dead) return;
      section = "batch";
      await refresh();
      say(t("eval.batch.started"));
    });
  }

  function stopAfterTrial(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      await api.cancel(token, id);
      if (dead) return;
      await refresh();
      say(t("eval.batch.stopping"));
    });
  }

  function refreshReport(): void {
    const id = selected;
    if (id === null) return;
    execute(async () => {
      const baseline = text("report.baseline");
      await api.report(token, id, baseline === "" ? undefined : baseline);
      if (dead) return;
      await refresh();
      await loadDistiller();
      say(t("eval.report.refreshed"));
    });
  }

  /** Tokens the distiller spent are in each learning trial's `lessons.json`, not in the report. */
  async function loadDistiller(): Promise<void> {
    const id = selected;
    const current = state;
    if (id === null || current === null) return;
    distillerLoaded = true;
    const learners = new Set(Object.entries(current.experiment.conditions)
      .filter(([, condition]) => (condition.learn ?? []).length > 0).map(([name]) => name));
    const trials = (current.plan?.trials ?? []).filter((trial) =>
      learners.has(trial.condition) && trial.split === "train" && trial.has_raw).slice(0, 200);
    const totals = new Map<string, number>();
    for (const trial of trials) {
      try {
        const detail = await api.trial(token, id, trial.trial);
        if (dead || selected !== id) return;
        totals.set(trial.condition, (totals.get(trial.condition) ?? 0) + (detail.lessons?.total_tokens ?? 0));
      } catch {
        // A trial without lessons simply adds nothing.
      }
    }
    distiller.clear();
    for (const [name, value] of totals) distiller.set(name, value);
    draw();
  }

  function inspect(trial: string): void {
    const id = selected;
    if (id === null) return;
    inspected = { trial, detail: null, failed: null };
    draw("eval:inspect-close");
    void api.trial(token, id, trial).then((detail) => {
      if (dead || inspected?.trial !== trial) return;
      inspected = { trial, detail, failed: null };
      draw("eval:inspect-close");
    }).catch((error: unknown) => {
      if (dead || inspected?.trial !== trial) return;
      inspected = { trial, detail: null, failed: error instanceof Error ? error.message : String(error) };
      draw("eval:inspect-close");
    });
  }

  function summaryOf(report: EvalReport): string {
    const lines = [t("eval.copy.head", { name: report.experiment, model: report.model, effort: report.effort, baseline: report.baseline })];
    for (const metric of report.metrics.filter((item) => item.scope === scope)) {
      lines.push(t("eval.copy.metric", {
        condition: metric.condition,
        pass: pct(metric.pass_rate),
        score: num(metric.mean_partial_score, 2),
        tokens: num(metric.median_tokens),
        duration: num(metric.median_duration_s),
        cost: num(metric.median_cost_usd, 2),
      }));
    }
    for (const row of report.comparisons.filter((item) => item.scope === scope)) {
      const diff = row.pass_rate_difference;
      lines.push(t("eval.copy.compare", {
        baseline: row.baseline,
        condition: row.condition,
        mcnemar: pValue(row.mcnemar.p_value, env.i18n.locale === "id" ? "," : "."),
        diff: diff === null ? "–" : `${pct(diff.mean)} [${pct(diff.low)}, ${pct(diff.high)}]`,
      }));
    }
    return lines.join("\n");
  }

  function copySummary(report: EvalReport): void {
    const body = summaryOf(report);
    const clipboard = globalThis.navigator?.clipboard;
    if (clipboard === undefined) {
      copyText = body;
      draw("eval:copy-box");
      say(t("eval.report.copyManual"));
      return;
    }
    execute(async () => {
      await clipboard.writeText(body);
      if (!dead) say(t("eval.report.copied"));
    });
  }

  // ------------------------------------------------------------ drawing: parts

  const decimal = (): string => (env.i18n.locale === "id" ? "," : ".");

  function jobPanel(kinds: readonly EvalJob["kind"][]): DomNode | null {
    const job = state?.job;
    if (job === null || job === undefined || !kinds.includes(job.kind)) return null;
    const log = h("pre", { class: "mpw-terminal", attrs: { role: "log", tabindex: 0, "aria-label": t("eval.job.log") } });
    log.textContent = job.log.join("\n");
    if (log.scrollHeight !== undefined) log.scrollTop = log.scrollHeight;
    const result = job.result;
    const detail = job.status === "failed" && job.error !== null
      ? banner(env.dom, { tone: "danger", title: t("eval.job.failed"), message: job.error })
      : result === null ? null
        : h("p", { class: "mpw-meta", attrs: { role: "status" } }, job.kind === "run"
          ? t("eval.job.runResult", {
            ran: num(Number(result["ran"] ?? 0)),
            passed: num(Number(result["passed"] ?? 0)),
            blocked: num(Number(result["blocked"] ?? 0)),
            errors: num(Number(result["setup_errors"] ?? 0)),
          })
          : t("eval.job.validateResult", { invalid: Array.isArray(result["invalid"]) ? result["invalid"].length : 0 }));
    return h("div", { class: "mpw-stack", attrs: { "data-job": job.kind } },
      h("div", { class: "mpw-row-tags" }, tag(env.dom, t(`eval.job.${job.status}`), job.status === "running" ? "warn" : job.status === "done" ? "ok" : "default"),
        h("span", { class: "mpw-meta" }, t(`eval.job.kind.${job.kind}`))),
      log, detail);
  }

  function lockNote(): DomNode | null {
    if (state === null) return null;
    const lock = lockOf(state);
    if (lock === null) return null;
    return banner(env.dom, { tone: "warn", title: t(`eval.lock.${lock}.title`), message: t(`eval.lock.${lock}.body`) });
  }

  function otherJob(): DomNode | null {
    const active = state?.active_job;
    if (active === null || active === undefined || active.experiment === selected) return null;
    return banner(env.dom, { tone: "warn", title: t("eval.other.title"), message: t("eval.other.body", { kind: t(`eval.job.kind.${active.kind}`), name: active.experiment }) });
  }

  const taskTag = (task: EvalTask): DomNode => {
    const validation = task.validation ?? null;
    if (validation === null) return tag(env.dom, t("eval.task.unvalidated"));
    return validation.fails_before && validation.passes_after
      ? tag(env.dom, t("eval.task.valid"), "ok")
      : tag(env.dom, t("eval.task.invalid"), "warn", { title: t(validation.fails_before ? "eval.task.noPass" : "eval.task.noFail") });
  };

  // ------------------------------------------------------------ drawing: sections

  /** A daemon that restarted has a new owner token: forget this one and ask again, in place. */
  function changeToken(): void {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    generation += 1;
    token = "";
    connected = false;
    experiments = [];
    say("");
    void selectExperiment(null);
  }

  function picker(): DomNode {
    const options: [string, string][] = [["", t("eval.pick.none")],
      ...experiments.map((item): [string, string] => [item.id, item.name ?? item.id])];
    drafts.set("pick", selected ?? "");
    const select = choose("pick", options);
    select.addEventListener("change", () => {
      capture();
      void selectExperiment(text("pick") === "" ? null : text("pick")).catch(fail);
    });
    const form = h("details", { class: "mpw-actions", attrs: { ...(experiments.length === 0 ? { open: "" } : {}) } },
      h("summary", {}, t("eval.new.title")),
      labelled(t("eval.new.id"), input("new.id"), t("eval.new.idHint")),
      labelled(t("eval.new.repo"), input("new.repo"), t("eval.new.repoHint")),
      act(t("eval.new.create"), "eval:create", createExperiment, "primary"));
    return card(env.dom, { title: t("eval.pick.title"), subtitle: t("eval.pick.lead"), level: "h3" },
      labelled(t("eval.pick.label"), select),
      act(t("eval.pick.reload"), "eval:reload", () => execute(async () => { await loadList(); draw("eval:reload"); }), "ghost"),
      act(t(env.credential === undefined ? "eval.connect.change" : "eval.connect.reconnect"), "eval:token", changeToken, "ghost"),
      experiments.length === 0 ? h("p", { class: "mpw-meta" }, t("eval.pick.empty")) : null,
      form);
  }

  function setupSection(current: EvalState): Child[] {
    const lock = lockOf(current);
    const all = lock === "started";
    const names = orderedConditions([...library.keys(), ...CONDITION_ORDER.filter((name) => library.has(name))]);
    const efforts = [...EFFORTS];
    if (text("setup.effort") !== "" && !efforts.includes(text("setup.effort"))) efforts.push(text("setup.effort"));
    const conditionRows = names.map((name) => {
      const definition = library.get(name);
      const strips = definition?.strip_static_rules === true;
      return h("div", { class: "mpw-stack", attrs: { "data-condition": name } },
        h("div", { class: "mpw-row-tags" },
          checkbox(t("eval.cond.label", { name }), toggle(`cond.${name}`, all)),
          tag(env.dom, t(strips ? "eval.cond.strips" : "eval.cond.keeps"), strips ? "warn" : "default", { "data-strip": String(strips) }),
          definition?.requires != null ? tag(env.dom, t("eval.cond.requires"), "warn") : null),
        h("p", { class: "mpw-meta" }, definition?.description ?? ""));
    });
    const learner = library.has("C") ? [
      h("div", { class: "mpw-stack", attrs: { "data-distiller": "true" } },
        h("h4", { class: "ui2-h3" }, t("eval.distiller.title")),
        labelled(t("eval.distiller.model"), input("setup.distiller", "text", all), t("eval.distiller.hint")),
        checkbox(t("eval.distiller.planner"), toggle("setup.planner", all)),
        h("p", { class: "mpw-meta" }, t("eval.distiller.note"))),
    ] : [];
    const workError = current.work_dir_error;
    const tasks = current.taskset?.tasks ?? [];
    const rows = tasks.map((task) => listRow(env.dom, {
      title: task.title,
      meta: t("eval.task.meta", { order: task.order, pr: task.pr, split: t(`eval.split.${task.split}`) }),
      tags: [taskTag(task)],
      attrs: { "data-task": task.id },
    }));
    return [
      card(env.dom, { title: t("eval.setup.title"), subtitle: t("eval.setup.lead"), level: "h3" },
        lockNote(),
        current.not_ready === null ? null : h("p", { class: "mpw-meta", attrs: { "data-not-ready": "true" } }, t("eval.setup.notReady", { reason: current.not_ready })),
        labelled(t("eval.setup.repo"), input("setup.repo", "text", all || lock === "frozen")),
        labelled(t("eval.setup.branch"), input("setup.branch", "text", all || lock === "frozen"), t("eval.setup.branchHint")),
        labelled(t("eval.setup.model"), input("setup.model", "text", all)),
        labelled(t("eval.setup.effort"), choose("setup.effort", [["", t("eval.setup.effortNone")], ...efforts.map((value): [string, string] => [value, value])], all)),
        labelled(t("eval.setup.replicates"), input("setup.replicates", "number", all)),
        labelled(t("eval.setup.provider"), choose("setup.provider", [["claude", "Claude Code"], ["codex", "Codex"], ["agy", "agy"]], all), t("eval.setup.providerHint")),
        labelled(t("eval.setup.env"), area("setup.env", 3, all), t("eval.setup.envHint")),
        labelled(t("eval.setup.mpwProject"), input("setup.mpw_project", "text", all), t("eval.setup.mpwProjectHint")),
        labelled(t("eval.setup.workDir"), input("setup.work_dir", "text", all), workError ?? t("eval.setup.workDirHint")),
        h("fieldset", { class: "mpw-action-checks" }, h("legend", {}, t("eval.cond.title")), ...conditionRows, ...learner),
        all ? null : act(t("eval.setup.save"), "eval:save", saveSetup, "primary")),
      card(env.dom, { title: t("eval.tasks.title"), subtitle: t("eval.tasks.lead"), level: "h3" },
        built === null ? null : h("p", { class: "mpw-meta", attrs: { role: "status" } }, t("eval.setup.built", { count: built.tasks, train: built.train, held: built.heldOut })),
        h("div", { class: "mpw-row-tags" },
          labelled(t("eval.setup.limit"), input("setup.limit", "number", lock !== null), t("eval.setup.limitHint")),
          act(t("eval.setup.build"), "eval:build", buildTasks, "secondary", lock !== null),
          act(t("eval.setup.validate"), "eval:validate", validateOracles, "secondary", all || tasks.length === 0 || !current.ready)),
        jobPanel(["validate"]),
        tasks.length === 0
          ? emptyState(env.dom, { title: t("eval.tasks.empty.title"), body: t("eval.tasks.empty.body") })
          : listCard(env.dom, rows, { "data-list": "eval-tasks" })),
    ];
  }

  function contractsSection(current: EvalState): Child[] {
    const tasks = current.taskset?.tasks ?? [];
    if (tasks.length === 0) {
      return [emptyState(env.dom, {
        title: t("eval.contracts.noTasks.title"), body: t("eval.contracts.noTasks.body"),
        actionLabel: t("eval.contracts.toSetup"), onAction: () => { section = "setup"; draw("eval:section"); },
      })];
    }
    const frozen = current.contracts.frozen_flag;
    const editable = lockOf(current) === null;
    const drafted = new Set(current.contracts.drafts);
    const rows = tasks.map((task) => listRow(env.dom, {
      title: task.title,
      meta: t("eval.task.meta", { order: task.order, pr: task.pr, split: t(`eval.split.${task.split}`) }),
      tags: [drafted.has(task.id)
        ? tag(env.dom, t(frozen ? "eval.contracts.frozenTag" : "eval.contracts.drafted"), "ok")
        : tag(env.dom, t("eval.contracts.missing"), "warn")],
      onClick: () => openContract(task.id),
      attrs: { "data-task": task.id, "data-fid": `eval:task:${task.id}`, "aria-current": String(contractTask === task.id) },
    }));
    const editor = contractTask === null ? h("p", { class: "mpw-meta" }, t("eval.contracts.pick"))
      : h("div", { class: "mpw-stack", attrs: { "data-editor": contractTask } },
        h("h4", { class: "ui2-h3" }, tasks.find((task) => task.id === contractTask)?.title ?? contractTask),
        labelled(t("eval.contracts.text"), area("contract.text", 10, !editable)),
        editable ? act(t("eval.contracts.save"), "eval:contract-save", saveContract, "primary")
          : h("p", { class: "mpw-meta" }, t("eval.contracts.readonly")));
    const importer = editable ? h("details", { class: "mpw-actions" },
      h("summary", {}, t("eval.contracts.import")),
      labelled(t("eval.contracts.importText"), area("contract.import", 6), t("eval.contracts.importHint")),
      act(t("eval.contracts.importRun"), "eval:contract-import", importContracts)) : null;
    const lockFiles = current.contracts.frozen?.files ?? null;
    const report = checked === null ? null : h("div", { class: "mpw-stack", attrs: { "data-check": "true", role: "status" } },
      checked.gaps.length === 0 && checked.without.length === 0
        ? h("p", {}, t("eval.contracts.complete"))
        : null,
      ...checked.gaps.map((gap) => h("p", { class: "mpw-text", attrs: { "data-gap": gap.task } },
        t("eval.contracts.gap", { task: tasks.find((task) => task.id === gap.task)?.title ?? gap.task, names: gap.missing.join(", ") }))),
      checked.without.length === 0 ? null : h("p", { class: "mpw-text", attrs: { "data-without": "true" } },
        t("eval.contracts.without", { count: checked.without.length })));
    return [
      card(env.dom, { title: t("eval.contracts.title"), subtitle: t("eval.contracts.lead"), level: "h3" },
        lockNote(),
        h("div", { class: "mpw-row-tags" },
          tag(env.dom, t(frozen ? "eval.contracts.state.frozen" : "eval.contracts.state.open"), frozen ? "ok" : "warn"),
          h("span", { class: "mpw-meta" }, t("eval.contracts.counts", { drafted: drafted.size, total: tasks.length }))),
        current.contracts.error === null ? null : h("p", { class: "mpw-meta", attrs: { "data-contract-error": "true" } }, current.contracts.error),
        listCard(env.dom, rows, { "data-list": "eval-contracts" }),
        editor, importer,
        h("div", { class: "mpw-row-tags" },
          act(t("eval.contracts.check"), "eval:check", checkContracts, "secondary", drafted.size === 0),
          frozen || lockOf(current) !== null ? null
            : act(t("eval.contracts.freeze"), "eval:freeze", () => { dialog = "freeze"; draw("eval:dialog-confirm"); }, "primary", drafted.size === 0)),
        report,
        lockFiles === null && frozenHash === null ? null : h("div", { class: "mpw-stack", attrs: { "data-frozen": "true" } },
          h("p", { class: "mpw-meta" }, t("eval.contracts.hash")),
          frozenHash === null ? null : h("code", { class: "mpw-code", attrs: { "data-hash": "true" } }, frozenHash))),
    ];
  }

  function batchSection(current: EvalState): Child[] {
    const plan = current.plan;
    const e = current.experiment;
    if (plan === null) {
      return [emptyState(env.dom, {
        title: t("eval.batch.noPlan.title"), body: t("eval.batch.noPlan.body"),
        actionLabel: t("eval.contracts.toSetup"), onAction: () => { section = "setup"; draw("eval:section"); },
      })];
    }
    const counts = planCounts(plan);
    const running = current.job?.status === "running";
    const runJob = running && current.job?.kind === "run";
    const names = orderedConditions(Object.keys(e.conditions));
    const filter = currentFilter();
    const wanted = runnable(plan, filter);
    const limit = usageLimit(plan);
    const facts = h("dl", { class: "mpw-facts", attrs: { "aria-label": t("eval.batch.summary") } },
      h("div", { class: "mpw-kv", attrs: { "data-count": "done" } }, h("dt", {}, t("eval.batch.done")), h("dd", {}, num(counts.done))),
      h("div", { class: "mpw-kv", attrs: { "data-count": "remaining" } }, h("dt", {}, t("eval.batch.remaining")), h("dd", {}, num(counts.remaining))),
      h("div", { class: "mpw-kv", attrs: { "data-count": "blocked" } }, h("dt", {}, t("eval.batch.blocked")), h("dd", {}, num(counts.blocked))));
    const perCondition = names.map((name) => {
      const planned = plan.planned_per_condition[name] ?? 0;
      const reason = plan.blocked[name];
      const done = plan.trials.filter((trial) => trial.condition === name && trial.done).length;
      return h("p", { class: "mpw-meta", attrs: { "data-per-condition": name } },
        t("eval.batch.perCondition", { name, done, planned }), reason === undefined ? "" : ` · ${t("eval.batch.blockedBy", { reason })}`);
    });
    const filters = h("fieldset", { class: "mpw-action-checks" }, h("legend", {}, t("eval.batch.filter")),
      h("div", { class: "mpw-row-tags" }, ...names.map((name) => {
        drafts.set(`batch.cond.${name}`, filter.conditions.has(name));
        return checkbox(t("eval.cond.label", { name }), toggle(`batch.cond.${name}`, false, syncBatch));
      })),
      h("div", { class: "mpw-row-tags" }, ...Array.from({ length: e.replicates }, (_, index) => {
        const n = index + 1;
        drafts.set(`batch.rep.${n}`, filter.replicates.has(n));
        return checkbox(t("eval.batch.replicate", { n }), toggle(`batch.rep.${n}`, false, syncBatch));
      })),
      labelled(t("eval.batch.max"), input("batch.max", "number", false, undefined, syncBatch), t("eval.batch.maxHint")));
    const canRun = !running && current.ready;
    const problem = batchProblem(plan);
    const start = act(t("eval.batch.run"), "eval:run", openRunDialog, "primary", !canRun || state?.active_job != null);
    start.setAttribute("aria-disabled", problem === null ? "false" : "true");
    const estimate = h("p", { class: "mpw-meta", attrs: { "data-estimate": String(wanted) } }, t("eval.batch.estimate", { count: wanted }));
    const problemLine = h("p", { class: "mpw-meta", attrs: { role: "status", "data-batch-problem": "true" } }, problem ?? "");
    batchLive = { estimate, problem: problemLine, run: start };
    return [
      card(env.dom, { title: t("eval.batch.title"), subtitle: t("eval.batch.lead"), level: "h3" },
        otherJob(),
        limit === null || running ? null : banner(env.dom, {
          tone: "warn", title: t("eval.limit.title"),
          message: limit.resets === null ? t("eval.limit.bodyNoReset") : t("eval.limit.body", { resets: limit.resets }),
          actionLabel: t("eval.limit.resume"),
          onAction: openRunDialog,
        }),
        current.ready ? null : h("p", { class: "mpw-meta" }, t("eval.setup.notReady", { reason: current.not_ready ?? "" })),
        facts, ...perCondition,
        h("meter", { class: "mpw-meter", attrs: { min: 0, max: Math.max(1, counts.total), value: counts.done, "aria-label": t("eval.batch.progress", { done: counts.done, total: counts.total }) } }),
        h("p", { class: "mpw-meta" }, t("eval.batch.progress", { done: counts.done, total: counts.total })),
        filters,
        estimate, problemLine,
        h("div", { class: "mpw-row-tags" }, start,
          runJob ? act(t("eval.batch.stop"), "eval:stop", stopAfterTrial) : null),
        jobPanel(["run"])),
    ];
  }

  function matrix(headers: readonly string[], rows: readonly (readonly Child[])[], label: string): DomNode {
    return h("div", { class: "mpw-scroll" },
      h("table", { class: "mpw-table", attrs: { "aria-label": label } },
        h("thead", {}, h("tr", {}, ...headers.map((header) => h("th", { attrs: { scope: "col" } }, header)))),
        h("tbody", {}, ...rows.map((cells) => h("tr", {}, ...cells.map((cell, index) =>
          h(index === 0 ? "th" : "td", index === 0 ? { attrs: { scope: "row" } } : {}, cell)))))));
  }

  function reportSection(current: EvalState): Child[] {
    const summary = current.report.summary;
    if (text("report.baseline") === "") {
      drafts.set("report.baseline", summary?.baseline ?? orderedConditions(Object.keys(current.experiment.conditions))[0] ?? "");
    }
    const head = h("div", { class: "mpw-row-tags" },
      labelled(t("eval.report.baseline"), choose("report.baseline",
        orderedConditions(Object.keys(current.experiment.conditions)).map((name): [string, string] => [name, name]))),
      act(t("eval.report.refresh"), "eval:report", refreshReport, "primary", current.job?.status === "running"),
      summary === null ? null : act(t("eval.report.copy"), "eval:copy", () => copySummary(summary)));
    if (summary === null) {
      return [card(env.dom, { title: t("eval.report.title"), subtitle: t("eval.report.lead"), level: "h3" }, head,
        emptyState(env.dom, { title: t("eval.report.empty.title"), body: t("eval.report.empty.body") })),
      inspectionCard(current)];
    }
    const dec = decimal();
    const scopes = segmented<Scope>(env.dom, {
      ariaLabel: t("eval.report.scope"),
      options: (["all", "train", "held_out"] as const).map((value) => ({ value, label: t(`eval.scope.${value}`) })),
      value: scope,
      onChange: (value) => { scope = value; draw(`seg-${value}`); },
    });
    const coverage = new Map(summary.coverage.map((item) => [item.condition, item]));
    const metricRows = summary.metrics.filter((item) => item.scope === scope).map((item) => [
      item.condition, num(item.trials), pct(item.pass_rate), num(item.mean_partial_score, 2), num(item.median_tokens),
      num(item.median_duration_s), num(item.median_cost_usd, 2),
      num(coverage.get(item.condition)?.setup_error_tokens ?? 0),
      distiller.has(item.condition) ? num(distiller.get(item.condition) ?? 0) : "–",
    ] as Child[]);
    const compareRows = summary.comparisons.filter((item) => item.scope === scope).map((item) => {
      const ci = item.pass_rate_difference;
      return [`${item.baseline} → ${item.condition}`, num(item.tasks),
        pValue(item.mcnemar.p_value, dec),
        ci === null ? "–" : `${pct(ci.mean)} [${pct(ci.low)}, ${pct(ci.high)}]`,
        pValue(item.tokens.wilcoxon.p_value, dec), pValue(item.duration_s.wilcoxon.p_value, dec),
        pValue(item.partial_score.wilcoxon.p_value, dec)] as Child[];
    });
    const names = summary.metrics.map((item) => item.condition).filter((name, index, all) => all.indexOf(name) === index);
    const curve = curveOf(summary.curve, orderedConditions(names));
    const chart = curve.lines.length === 0 ? h("p", { class: "mpw-meta" }, t("eval.curve.empty"))
      : h("div", { class: "mpw-graph", attrs: { "data-curve": "true" } },
        svg("svg", { class: "mpw-graph__svg", attrs: { viewBox: `0 0 ${curve.width} ${curve.height}`, role: "img",
          "aria-label": t("eval.curve.label", { conditions: curve.lines.length, steps: curve.steps }) } },
        svg("line", { class: "mpw-curve__axis", attrs: { x1: 24, y1: 216, x2: 616, y2: 216 } }),
        svg("line", { class: "mpw-curve__axis", attrs: { x1: 24, y1: 24, x2: 24, y2: 216 } }),
        ...curve.lines.map((line, index) => svg("polyline", { class: `mpw-curve__line mpw-curve__line--${index % 4}`,
          attrs: { points: line.points, fill: "none", "data-line": line.condition } }))),
        h("div", { class: "mpw-row-tags" }, ...curve.lines.map((line, index) =>
          h("span", { class: `mpw-curve__key mpw-curve__key--${index % 4}` }, line.condition))),
        h("p", { class: "mpw-meta" }, t("eval.curve.note")));
    const curveTable = summary.curve.length === 0 ? null : h("details", { class: "mpw-actions" },
      h("summary", {}, t("eval.curve.data")),
      matrix([t("eval.curve.step"), ...names],
        [...summary.curve].sort((a, b) => a.order - b.order).map((row) => [
          `${row.order} · ${row.task}`,
          ...names.map((name) => pct(row.points[name]?.cumulative ?? null)),
        ] as Child[]), t("eval.curve.data")));
    return [
      card(env.dom, { title: t("eval.report.title"), subtitle: t("eval.report.lead"), level: "h3" }, head,
        copyText === null ? null : labelled(t("eval.report.copyBox"), Object.assign(h("textarea", { attrs: { rows: 6, readonly: "", "data-fid": "eval:copy-box" } }), { value: copyText })),
        h("p", { class: "mpw-meta" }, t("eval.report.about", { model: summary.model, effort: summary.effort, baseline: summary.baseline, train: summary.train_tasks, held: summary.held_out_tasks })),
        scopes,
        h("h4", { class: "ui2-h3" }, t("eval.metrics.title")),
        matrix([t("eval.metrics.condition"), t("eval.metrics.trials"), t("eval.metrics.pass"), t("eval.metrics.score"), t("eval.metrics.tokens"),
          t("eval.metrics.duration"), t("eval.metrics.cost"), t("eval.metrics.setupTokens"), t("eval.metrics.distillerTokens")], metricRows, t("eval.metrics.title")),
        h("h4", { class: "ui2-h3" }, t("eval.compare.title")),
        compareRows.length === 0 ? h("p", { class: "mpw-meta" }, t("eval.compare.empty"))
          : matrix([t("eval.compare.pair"), t("eval.compare.tasks"), t("eval.compare.mcnemar"), t("eval.compare.ci"),
            t("eval.compare.wTokens"), t("eval.compare.wDuration"), t("eval.compare.wScore")], compareRows, t("eval.compare.title")),
        h("p", { class: "mpw-meta" }, t("eval.compare.note"))),
      card(env.dom, { title: t("eval.curve.title"), subtitle: t("eval.curve.lead"), level: "h3" }, chart, curveTable),
      inspectionCard(current),
    ];
  }

  /** Trials with raw output can be opened as soon as they exist, report or not. */
  function inspectionCard(current: EvalState): DomNode {
    const trials: readonly EvalPlanTrial[] = (current.plan?.trials ?? []).filter((trial) => trial.has_raw);
    const trialRows = trials.slice(0, shownTrials).map((trial) => listRow(env.dom, {
      title: t("eval.inspect.row", { task: trial.task, condition: trial.condition, n: trial.replicate }),
      meta: trial.note ?? undefined,
      tags: [tag(env.dom, trial.status === null ? "–" : t(`eval.trial.${trial.status}`), trial.passed === true ? "ok" : "default")],
      onClick: () => inspect(trial.trial),
      attrs: { "data-trial": trial.trial, "data-fid": `eval:trial:${trial.trial}` },
    }));
    const drawer = inspected === null ? null : h("section", { class: "mpw-drawer", attrs: { "aria-label": t("eval.inspect.title"), "data-drawer": inspected.trial },
      on: { keydown: (event: DomEvent) => { if (event.key === "Escape") { event.preventDefault(); closeInspect(); } } } },
      h("div", { class: "mpw-row-tags" }, h("h4", { class: "ui2-h3" }, t("eval.inspect.title")),
        act(t("eval.inspect.close"), "eval:inspect-close", closeInspect, "ghost")),
      inspected.failed !== null ? h("p", { class: "mpw-error", attrs: { role: "alert" } }, t("eval.failure", { message: inspected.failed }))
        : inspected.detail === null ? h("p", { class: "mpw-loading", attrs: { role: "status" } }, t("eval.working"))
          : inspectBody(inspected.detail));
    return card(env.dom, { title: t("eval.inspect.list"), subtitle: t("eval.inspect.lead"), level: "h3" },
      trialRows.length === 0 ? h("p", { class: "mpw-meta" }, t("eval.inspect.empty")) : listCard(env.dom, trialRows, { "data-list": "eval-trials" }),
      trials.length > shownTrials ? act(t("eval.inspect.more"), "eval:more", () => { shownTrials += TRIAL_PAGE; draw("eval:more"); }, "ghost") : null,
      drawer);
  }

  function closeInspect(): void {
    const trial = inspected?.trial;
    inspected = null;
    draw(trial === undefined ? undefined : `eval:trial:${trial}`);
  }

  function inspectBody(detail: EvalTrialDetail): DomNode {
    const patch = h("pre", { class: "mpw-terminal", attrs: { tabindex: 0, "aria-label": t("eval.inspect.patch"), "data-patch": "true" } });
    patch.textContent = detail.change_patch.preview ?? t("eval.inspect.noPatch");
    const lessons = detail.lessons;
    const candidates = h("pre", { class: "mpw-terminal", attrs: { tabindex: 0, "aria-label": t("eval.inspect.lessons"), "data-lessons": "true" } });
    candidates.textContent = lessons === null ? t("eval.inspect.noLessons") : JSON.stringify(lessons.candidates ?? [], null, 2);
    return h("div", { class: "mpw-stack" },
      h("h5", { class: "ui2-h3" }, t("eval.inspect.patch")), patch,
      detail.change_patch.truncated ? h("p", { class: "mpw-meta" }, t("eval.inspect.truncated")) : null,
      h("h5", { class: "ui2-h3" }, t("eval.inspect.lessons")),
      lessons === null ? null : h("p", { class: "mpw-meta" }, t("eval.inspect.lessonMeta", {
        model: lessons.model ?? "–", tokens: num(lessons.total_tokens ?? null), promoted: lessons.promoted?.length ?? 0 })),
      candidates);
  }

  // ------------------------------------------------------------ drawing: the screen

  function dialogNode(current: EvalState): DomNode | null {
    if (dialog === null) return null;
    const kind = dialog;
    const close = (): void => {
      dialog = null;
      drafts.delete("dialog.name");
      draw(kind === "run" ? "eval:run" : "eval:freeze");
    };
    const keys = (event: DomEvent): void => {
      if (event.defaultPrevented) return;
      if (event.key === "Escape") {
        event.preventDefault();
        close();
      }
      if (event.key !== "Tab") return;
      const controls = Array.from(panel.querySelectorAll?.("button, input") ?? [])
        .filter((node) => node.getAttribute("disabled") === null);
      const first = controls[0];
      const last = controls.at(-1);
      if ((event.shiftKey ? first : last) === event.target) {
        event.preventDefault();
        (event.shiftKey ? last : first)?.focus();
      }
    };
    const name = current.experiment.name;
    const typed = kind === "run" ? input("dialog.name", "text", false, "eval:dialog-name") : null;
    const mismatch = h("p", { class: "mpw-meta", attrs: { role: "status" } },
      kind === "run" && text("dialog.name").trim() !== name ? t("eval.confirm.mismatch") : "");
    const confirm = button(env.dom, {
      label: t(kind === "run" ? "eval.confirm.start" : "eval.freeze.confirm"), variant: "primary",
      attrs: { "data-fid": "eval:dialog-confirm", "aria-disabled": String(kind === "run" && text("dialog.name").trim() !== name) },
      onClick: () => (kind === "run" ? startRun() : freezeContracts()),
    });
    // The confirm button follows what is typed without redrawing, so the caret stays where it is.
    typed?.addEventListener("input", () => {
      const same = typed.value.trim() === name;
      confirm.setAttribute("aria-disabled", String(!same));
      mismatch.textContent = same ? "" : t("eval.confirm.mismatch");
    });
    const panel = h("section", { class: "mpw-dispatch-dialog", attrs: { role: "dialog", "aria-modal": "true", "aria-labelledby": "mpw-eval-dialog" }, on: { keydown: keys } },
      h("h2", { class: "ui2-h2", attrs: { id: "mpw-eval-dialog", tabindex: -1 } }, t(kind === "run" ? "eval.confirm.title" : "eval.freeze.title")),
      kind === "run"
        ? h("p", {}, t("eval.confirm.body", { count: runnable(current.plan, currentFilter()), model: current.experiment.model, effort: current.experiment.effort }))
        : h("p", {}, t("eval.freeze.body", { count: current.contracts.drafts.length })),
      typed === null ? null : labelled(t("eval.confirm.type", { name }), typed),
      mismatch,
      h("div", { class: "mpw-row-tags" }, confirm, act(t("eval.confirm.cancel"), "eval:dialog-cancel", close, "ghost")));
    return h("div", { class: "mpw-dialog-scrim" }, panel);
  }

  /** Connects with the host-supplied credential, or with the one that was typed. */
  function connect(): void {
    execute(async () => {
      const host = env.credential;
      token = (host === undefined ? text("token") : await host()).trim();
      await loadList();
      if (dead) return;
      connected = true;
      drafts.delete("token");
      draw("eval:reload");
    });
  }

  function connectCard(): DomNode {
    const hosted = env.credential !== undefined;
    return card(env.dom, { title: t("eval.connect.title"), subtitle: t(hosted ? "eval.connect.hosted" : "eval.connect.lead"), level: "h3" },
      hosted ? null : labelled(t("action.token"), input("token", "password")),
      act(t("action.unlock"), "eval:connect", connect, "primary"));
  }

  function draw(focusFid?: string): void {
    if (dead) return;
    capture();
    const before = options.activeElement()?.getAttribute?.("data-fid") ?? null;
    fields = [];
    const parts: Child[] = [
      heading(env, "h2", "mpw-eval-title", t("eval.title"), "ui2-h2"),
      h("p", { class: "mpw-meta" }, t("eval.lead")),
      statusLine,
    ];
    if (!connected) {
      parts.push(connectCard());
    } else {
      parts.push(picker());
      const current = state;
      if (selected !== null && current === null) {
        parts.push(h("p", { class: "mpw-loading", attrs: { role: "status" } }, t("eval.working")));
      } else if (current !== null) {
        parts.push(otherJob());
        parts.push(segmented<EvalSection>(env.dom, {
          ariaLabel: t("eval.sections"),
          options: SECTIONS.map((value) => ({ value, label: t(`eval.section.${value}`) })),
          value: section,
          onChange: (value) => {
            section = value;
            if (value === "contracts") void loadContracts().catch(fail);
            if (value === "report" && !distillerLoaded) void loadDistiller();
            draw(`seg-${value}`);
          },
        }));
        parts.push(...(section === "setup" ? setupSection(current)
          : section === "contracts" ? contractsSection(current)
            : section === "batch" ? batchSection(current) : reportSection(current)));
        parts.push(dialogNode(current));
      } else {
        parts.push(emptyState(env.dom, { title: t("eval.none.title"), body: t("eval.none.body") }));
      }
    }
    root.replaceChildren(...parts.filter((part): part is DomNode => typeof part !== "string" && part !== null && part !== undefined && part !== false));
    const target = focusFid ?? before;
    if (target !== null) {
      const node = root.querySelector(`[data-fid="${target}"]`) ?? (focusFid === undefined ? null : root.querySelector('[data-heading="true"]'));
      node?.focus();
    }
  }

  draw();
  // A host that supplies the credential connects at once; a failure leaves the button to retry.
  if (env.credential !== undefined) connect();
  return {
    node: root,
    /** The language changed: the same screen, the same drafts, new words. */
    rebind(next: Env): void {
      env = next;
      draw();
    },
    destroy(): void {
      dead = true;
      token = "";
      drafts.clear();
      if (timer !== undefined) clearTimeout(timer);
    },
  };
}
