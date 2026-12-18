import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import {
  createHttpDaemonClient,
  mount,
  type DaemonClient,
  type EvalClient,
  type EvalExperimentSummary,
  type EvalReport,
  type EvalState,
  type MountOptions,
  type OperatorClient,
} from "../src/index.ts";
import {
  combinedHash,
  curveOf,
  distillerOf,
  envToText,
  isPlainId,
  planCounts,
  runnable,
  textToEnv,
  usageLimit,
  withDistiller,
} from "../src/screens/eval-model.ts";
import { createHost, settle, type FakeNode } from "./fake-dom.ts";
import { fakeClient, NOW } from "./fixtures.ts";

const REQUIRES = "the owner's choice of distiller model, and `--promoter-tier planner` on the learn command";

// ------------------------------------------------------------ fixtures

function conditions(): EvalState["experiment"]["conditions"] {
  return {
    A: { description: "Static rules as they are", strip_static_rules: false },
    B: { description: "Compiler without learning", strip_static_rules: true },
    C: {
      description: "Compiler with lessons",
      strip_static_rules: true,
      learn: [["{mpw}", "eval", "learn", "--project", "{learning_project}", "--model", "claude-haiku-5-5"]],
      requires: REQUIRES,
    },
    D: { description: "Whole rule chain in the prompt", strip_static_rules: true },
  };
}

type PlanTrial = NonNullable<EvalState["plan"]>["trials"][number];

function trial(task: string, condition: string, replicate: number, extra: Partial<PlanTrial> = {}): PlanTrial {
  return {
    trial: `${task}.${condition}.r${replicate}`,
    task,
    condition,
    replicate,
    split: task === "pr-3" ? "held_out" : "train",
    status: null,
    passed: null,
    api_error: null,
    note: null,
    finished_at: null,
    has_raw: false,
    done: false,
    blocked: condition === "C" ? "the owner's choice of distiller" : null,
    ...extra,
  };
}

function plan(adjust: (item: PlanTrial) => Partial<PlanTrial> = () => ({})) {
  const trials = ["pr-2", "pr-3"].flatMap((task) => ["A", "B", "C", "D"].flatMap((condition) =>
    [1, 2].map((replicate) => {
      const base = trial(task, condition, replicate);
      return { ...base, ...adjust(base) };
    })));
  return {
    trials_done: trials.filter((item) => item.done).length,
    planned_per_condition: { A: 4, B: 4, C: 4, D: 4 },
    blocked: { C: "the owner's choice of distiller" },
    trials,
  };
}

function summary(): EvalReport {
  const point = (position: number, rate: number, cumulative: number) => ({ position, rate, cumulative });
  const paired = (p: number) => ({
    n: 2, median_baseline: 10, median_other: 8,
    wilcoxon: { n: 2, p_value: p, method: "exact" },
    difference: { mean: -2, low: -4, high: 0, resamples: 1000 },
  });
  return {
    experiment: "pilot", model: "claude-sonnet-5-5", effort: "high", baseline: "A", replicates: 2, train_tasks: 1, held_out_tasks: 1,
    coverage: [
      { condition: "A", description: "", blocked: null, planned: 4, trials: 4, passed: 2, failed: 2, timed_out: 0, setup_errors: 1, setup_error_tokens: 1234 },
      { condition: "B", description: "", blocked: null, planned: 4, trials: 4, passed: 3, failed: 1, timed_out: 0, setup_errors: 0, setup_error_tokens: 0 },
    ],
    metrics: (["all", "train", "held_out"] as const).flatMap((scope) => [
      { condition: "A", scope, trials: 4, pass_rate: 0.5, median_tokens: 12000, median_duration_s: 120, median_cost_usd: 0.31, mean_partial_score: 0.6, scored: 4 },
      { condition: "B", scope, trials: 4, pass_rate: scope === "train" ? 1 : 0.75, median_tokens: 9000, median_duration_s: 90, median_cost_usd: 0.22, mean_partial_score: 0.8, scored: 4 },
    ]),
    comparisons: [{
      baseline: "A", condition: "B", scope: "all", tasks: 2,
      mcnemar: { only_first: 0, only_second: 1, p_value: 0.0004, method: "exact" },
      pass_rate_difference: { mean: 0.25, low: -0.1, high: 0.6, resamples: 1000 },
      tokens: paired(0.5), duration_s: paired(0.25), partial_score: paired(0.125),
    }],
    curve: [
      { order: 1, task: "pr-2", split: "train", points: { A: point(1, 0.5, 0.5), B: point(1, 1, 1) } },
      { order: 2, task: "pr-3", split: "held_out", points: { A: point(2, 0.5, 0.5), B: point(2, 0.5, 0.75) } },
    ],
  };
}

function evalState(over: Partial<EvalState> = {}): EvalState {
  return {
    experiment: {
      schema: 1, name: "pilot", repo: "D:/repo", branch: "HEAD", model: "claude-sonnet-5-5", effort: "high",
      provider: "claude", replicates: 2, seed: "seed", held_out_percent: 30, mpw_project: "D:/mpw-project",
      env: { CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1" }, conditions: conditions(),
    },
    ready: true, not_ready: null, work_dir: "D:/eval-work/pilot", work_dir_error: null,
    taskset: {
      tasks: [
        { id: "pr-2", pr: 2, title: "Add a", order: 1, split: "train", validation: null },
        { id: "pr-3", pr: 3, title: "Add b", order: 2, split: "held_out", validation: { fails_before: true, passes_after: true } },
      ],
    },
    contracts: { drafts: ["pr-2", "pr-3"], frozen: null, frozen_flag: false, verified: false, error: null },
    meta: null,
    plan: plan(),
    report: { summary: null, markdown: null, markdown_truncated: false },
    job: null,
    active_job: null,
    ...over,
  };
}

type Call = readonly [string, ...unknown[]];

interface Fake {
  readonly api: EvalClient;
  readonly calls: Call[];
  current: EvalState;
  list: EvalExperimentSummary[];
  texts: Record<string, string>;
  check?: { gaps: { task: string; missing: string[] }[]; without_contract: string[] };
  trialDetail: Awaited<ReturnType<EvalClient["trial"]>>;
}

function evalFake(initial: EvalState = evalState()): Fake {
  const calls: Call[] = [];
  const fake: Fake = {
    calls,
    current: initial,
    list: [{ id: "pilot", name: "pilot", model: "claude-sonnet-5-5", effort: "high", ready: true, error: null, locked: false, contracts_frozen: false, trials_recorded: 0, job: null }],
    texts: { "pr-2": "contract of a" },
    trialDetail: {
      trial: "pr-2.B.r1",
      lessons: { total_tokens: 400, model: "claude-haiku-5-5", candidates: [{ title: "<b>Prefer small steps</b>" }], promoted: ["r1"] },
      change_patch: { preview: "+<script>alert(1)</script>\n+fn a() {}", truncated: false },
      files: ["change.patch", "lessons.json"],
    },
    api: undefined as unknown as EvalClient,
  };
  const record = <T>(name: string, value: T, ...args: unknown[]): Promise<T> => {
    calls.push([name, ...args]);
    return Promise.resolve(structuredClone(value));
  };
  Object.assign(fake, {
    api: {
      experiments: (token) => { assert.equal(token, "operator-token"); return record("experiments", fake.list); },
      state: (_token, exp) => record("state", fake.current, exp),
      contracts: (_token, exp) => record("contracts", { contracts: fake.texts, frozen: fake.current.contracts.frozen }, exp),
      trial: (_token, exp, id) => record("trial", fake.trialDetail, exp, id),
      init: (_token, request) => record("init", { experiment: request.experiment ?? fake.current.experiment, work_dir: request.work_dir ?? null, ready: true, not_ready: null }, request),
      build: (_token, exp, limit) => record("build", { tasks: 2, train: 1, held_out: 1, excluded: [] }, exp, limit),
      saveContract: (_token, exp, task, text) => { fake.texts[task] = text; return record("saveContract", {}, exp, task, text); },
      importContracts: (_token, exp, contracts) => record("importContracts", { imported: Object.keys(contracts).length }, exp, contracts),
      checkContracts: (_token, exp) => record("checkContracts", fake.check ?? { gaps: [{ task: "pr-2", missing: ["merge_decision", "--mode"] }], without_contract: ["pr-3"] }, exp),
      freezeContracts: (_token, exp) => {
        const files = { "pr-2": "aa", "pr-3": "bb" };
        fake.current = { ...fake.current, contracts: { ...fake.current.contracts, frozen: { frozen_at: 1, files }, frozen_flag: true } };
        return record("freezeContracts", { hash: "f".repeat(64), files }, exp);
      },
      validate: (_token, exp) => record("validate", {}, exp),
      run: (_token, request) => record("run", {}, request),
      cancel: (_token, exp) => record("cancel", {}, exp),
      report: (_token, exp, baseline) => record("report", { trials: 8, markdown: "# report", summary: summary() }, exp, baseline),
    } satisfies EvalClient,
  });
  return fake;
}

const base: MountOptions = { now: () => NOW, refreshMs: 0, evalPollMs: 10 };

async function studio(fake: Fake = evalFake(), options: MountOptions = {}) {
  const client: DaemonClient = { ...fakeClient().client, operator: { eval: fake.api } as unknown as OperatorClient };
  const host = createHost();
  const handle = mount(host.el, client, { ...base, ...options });
  await settle();
  host.root.byFid("tab:settings").click();
  host.root.byFid("subtab:eval").click();
  await settle();
  return { ...host, handle, fake };
}

const button = (root: FakeNode, label: string): FakeNode => {
  const found = root.byTag("button").find((node) => node.text() === label);
  assert.ok(found, `button "${label}"`);
  return found;
};
const press = async (root: FakeNode, label: string): Promise<void> => {
  button(root, label).click();
  await settle();
};
const call = (fake: Fake, name: string): Call[] => fake.calls.filter((item) => item[0] === name);

async function connected(fake: Fake = evalFake(), options: MountOptions = {}) {
  const view = await studio(fake, options);
  Object.assign(view.root.byAttr("type", "password")[0]!, { value: "operator-token" });
  await press(view.root, "Hubungkan");
  const select = view.root.byTag("select")[0]!;
  Object.assign(select, { value: "pilot" });
  select.dispatch("change");
  await settle();
  return view;
}

// ------------------------------------------------------------ guards and navigation

test("a read-only client gets a clear message instead of evaluation controls", async () => {
  const host = createHost();
  const handle = mount(host.el, fakeClient().client, base);
  await settle();
  host.root.byFid("tab:settings").click();
  host.root.byFid("subtab:eval").click();
  await settle();
  assert.match(host.root.text(), /Evaluasi butuh klien operator/);
  assert.equal(host.root.byAttr("type", "password").length, 0);
  assert.doesNotMatch(host.root.text(), /Jalankan Batch|Bangun Taskset|Bekukan Kontrak/);
  handle.destroy();
});

test("Evaluasi is a part of Pengaturan with arrow-key navigation that keeps focus", async () => {
  const { root, doc, handle } = await studio();
  assert.deepEqual(root.byClass("mpw-tab--sub").map((tab) => tab.text()), ["Agent", "Lokasi data", "Evaluasi", "Tentang"]);
  assert.equal(root.byFid("tab:settings").attributes["aria-selected"], "true");
  assert.equal(root.byFid("subtab:eval").attributes["aria-selected"], "true");
  root.byFid("subtab:eval").key("ArrowRight");
  await settle();
  assert.equal(root.byFid("subtab:about").attributes["aria-selected"], "true");
  assert.equal(doc.activeElement?.attributes["data-fid"], "subtab:about");
  root.byFid("subtab:about").key("ArrowLeft");
  await settle();
  assert.equal(root.byFid("subtab:eval").attributes["aria-selected"], "true");
  handle.destroy();
});

test("the credential and the open experiment survive a switch of tab and of language", async () => {
  const { root, handle, fake } = await connected();
  assert.match(root.text(), /Setup Eksperimen/);
  root.byFid("tab:home").click();
  await settle();
  root.byFid("tab:settings").click();
  root.byFid("subtab:eval").click();
  await settle();
  assert.equal(root.byAttr("type", "password").length, 0, "still connected");
  assert.match(root.text(), /Simpan Setup/);
  handle.setLocale("en");
  assert.match(root.text(), /Save setup/);
  assert.match(root.text(), /Evaluation steps|1\. Experiment setup/);
  assert.equal(call(fake, "experiments").length, 1, "the list was not asked again");
  handle.destroy();
});

// ------------------------------------------------------------ setup

test("setup shows every field of the experiment, the condition toggles and which strip static rules", async () => {
  const { root, handle } = await connected();
  const value = (label: RegExp): string => {
    const field = root.byTag("label").find((node) => label.test(node.text()));
    assert.ok(field, String(label));
    return (field.find((node) => ["input", "select", "textarea"].includes(node.tagName)) as FakeNode & { value: string }).value;
  };
  assert.equal(value(/^Folder repositori$/), "D:/repo");
  assert.equal(value(/Branch atau commit/), "HEAD");
  assert.equal(value(/^Model/), "claude-sonnet-5-5");
  assert.equal(value(/^Effort/), "high");
  assert.equal(value(/Ulangan per task/), "2");
  assert.equal(value(/Folder kerja/), "D:/eval-work/pilot");
  assert.match(value(/^Environment/), /CLAUDE_CODE_DISABLE_AUTO_MEMORY=1/);
  assert.deepEqual(root.byAttr("data-condition", "A")[0]?.byAttr("data-strip", "false").length, 1);
  for (const name of ["B", "C", "D"]) assert.equal(root.byAttr("data-condition", name)[0]?.byAttr("data-strip", "true").length, 1);
  assert.ok(root.byAttr("data-distiller", "true")[0], "C has distiller and planner settings");
  handle.destroy();
});

test("saving the setup sends the whole experiment: a dropped condition, the distiller model and the planner permission", async () => {
  const { root, handle, fake } = await connected();
  const set = (label: RegExp, value: string): void => {
    const field = root.byTag("label").find((node) => label.test(node.text()))!;
    Object.assign(field.find((node) => ["input", "select", "textarea"].includes(node.tagName))!, { value });
  };
  set(/^Model/, "claude-opus-5-5");
  set(/Ulangan per task/, "3");
  set(/Model distiller/, "claude-haiku-5-5");
  const tick = (label: RegExp, checked: boolean): void => {
    const field = root.byTag("label").find((node) => label.test(node.text()))!;
    Object.assign(field.find((node) => node.tagName === "input")!, { checked });
  };
  tick(/Kondisi D/, false);
  tick(/Izinkan promosi tingkat planner/, true);
  await press(root, "Simpan Setup");
  const [, request] = call(fake, "init")[0] as unknown as [string, { exp: string; experiment: EvalState["experiment"]; work_dir: string }];
  assert.equal(request.exp, "pilot");
  assert.equal(request.work_dir, "D:/eval-work/pilot");
  assert.equal(request.experiment.model, "claude-opus-5-5");
  assert.equal(request.experiment.replicates, 3);
  assert.deepEqual(Object.keys(request.experiment.conditions), ["A", "B", "C"]);
  assert.equal(request.experiment.conditions["C"]?.requires, null, "model and planner permission lift the block");
  assert.deepEqual(request.experiment.conditions["C"]?.learn?.[0]?.slice(-4), ["--model", "claude-haiku-5-5", "--promoter-tier", "planner"]);
  assert.equal(request.experiment.seed, "seed", "fields the screen does not edit travel through");
  assert.match(root.text(), /Setup disimpan/);
  handle.destroy();
});

test("a bad value is said before anything is sent", async () => {
  const { root, handle, fake } = await connected();
  const field = root.byTag("label").find((node) => /Ulangan per task/.test(node.text()))!;
  Object.assign(field.find((node) => node.tagName === "input")!, { value: "0" });
  await press(root, "Simpan Setup");
  assert.match(root.text(), /Ulangan harus bilangan bulat/);
  assert.equal(call(fake, "init").length, 0);
  handle.destroy();
});

test("a run that started locks the whole setup and a frozen set locks the repository and branch", async () => {
  const started = evalFake(evalState({ meta: { model: "m", effort: "high", started_at: 1 } }));
  const first = await connected(started);
  assert.match(first.root.text(), /Eksperimen sudah dijalankan/);
  assert.equal(first.root.byTag("button").filter((node) => node.text() === "Simpan Setup").length, 0);
  assert.equal(first.root.byTag("input").filter((node) => node.attributes["disabled"] !== undefined).length > 4, true);
  first.handle.destroy();

  const frozen = evalFake(evalState({ contracts: { drafts: ["pr-2"], frozen: { frozen_at: 1, files: { "pr-2": "aa" } }, frozen_flag: true, verified: true, error: null } }));
  const second = await connected(frozen);
  const repo = second.root.byTag("label").find((node) => /^Folder repositori$/.test(node.text()))!.find((node) => node.tagName === "input")!;
  assert.notEqual(repo.attributes["disabled"], undefined);
  const model = second.root.byTag("label").find((node) => /^Model$/.test(node.text()))!.find((node) => node.tagName === "input")!;
  assert.equal(model.attributes["disabled"], undefined, "the model can still change");
  second.handle.destroy();
});

test("building the task set and validating oracles show the tasks with a status each, and live progress", async () => {
  const fake = evalFake();
  const { root, handle } = await connected(fake);
  await press(root, "Bangun Taskset");
  assert.deepEqual(call(fake, "build")[0], ["build", "pilot", undefined]);
  assert.match(root.text(), /Taskset: 2 task \(1 latih, 1 uji tahan\)/);
  const rows = root.byAttr("data-list", "eval-tasks")[0]!.byClass("ui2-list-row");
  assert.deepEqual(rows.map((row) => row.byClass("ui2-tag")[0]?.text()), ["Belum divalidasi", "Oracle valid"]);

  fake.current = evalState({ job: { kind: "validate", status: "running", started_at: 1, finished_at: null, log: ["replaying pr-2"], result: null, error: null, error_code: null }, active_job: { kind: "validate", experiment: "pilot" } });
  await press(root, "Validasi Oracle");
  assert.equal(call(fake, "validate").length, 1);
  assert.match(root.byAttr("role", "log")[0]!.text(), /replaying pr-2/);
  const polls = call(fake, "state").length;

  fake.current = evalState({
    taskset: { tasks: [
      { id: "pr-2", pr: 2, title: "Add a", order: 1, split: "train", validation: { fails_before: true, passes_after: false } },
      { id: "pr-3", pr: 3, title: "Add b", order: 2, split: "held_out", validation: { fails_before: true, passes_after: true } },
    ] },
    job: { kind: "validate", status: "done", started_at: 1, finished_at: 2, log: ["replaying pr-2", "replaying pr-3"], result: { invalid: ["pr-2"] }, error: null, error_code: null },
  });
  await new Promise((resolve) => setTimeout(resolve, 80));
  assert.ok(call(fake, "state").length > polls, "a running job is looked at again");
  assert.match(root.text(), /Validasi selesai: 1 task tidak valid/);
  const after = call(fake, "state").length;
  await new Promise((resolve) => setTimeout(resolve, 80));
  assert.equal(call(fake, "state").length, after, "polling stops once the job ended");
  assert.deepEqual(root.byAttr("data-list", "eval-tasks")[0]!.byClass("ui2-list-row").map((row) => row.byClass("ui2-tag")[0]?.text()), ["Oracle tidak valid", "Oracle valid"]);
  handle.destroy();
});

// ------------------------------------------------------------ contracts

test("contracts: edit a draft, import, check completeness, then freeze it with a confirmation and see the SHA-256", async () => {
  const fake = evalFake();
  const { root, doc, handle } = await connected(fake);
  root.byFid("seg-contracts").click();
  await settle();
  assert.match(root.text(), /2 dari 2 task punya kontrak/);
  root.byFid("eval:task:pr-2").click();
  await settle();
  const editor = root.byAttr("data-editor", "pr-2")[0]!;
  const text = editor.byTag("textarea")[0] as FakeNode & { value: string };
  assert.equal(text.value, "contract of a");
  Object.assign(text, { value: "contract of a, revised" });
  await press(root, "Simpan Draft");
  assert.deepEqual(call(fake, "saveContract")[0], ["saveContract", "pilot", "pr-2", "contract of a, revised"]);

  const importer = root.byTag("textarea").find((node) => node.attributes["rows"] === "6")!;
  Object.assign(importer, { value: "not json" });
  await press(root, "Impor Draft");
  assert.match(root.text(), /objek JSON/);
  assert.equal(call(fake, "importContracts").length, 0);
  Object.assign(importer, { value: JSON.stringify({ "pr-2": "x", "pr-3": "y" }) });
  await press(root, "Impor Draft");
  assert.equal(call(fake, "importContracts").length, 1);

  await press(root, "Cek Kelengkapan");
  assert.match(root.byAttr("data-gap", "pr-2")[0]!.text(), /Add a: belum menyebut merge_decision, --mode/);
  assert.match(root.byAttr("data-without", "true")[0]!.text(), /1 task belum punya kontrak/);

  button(root, "Bekukan Kontrak").click();
  await settle();
  const dialog = root.byAttr("role", "dialog")[0]!;
  assert.match(dialog.text(), /Bekukan kontrak\?/);
  assert.equal(call(fake, "freezeContracts").length, 0, "nothing is frozen by the first click");
  dialog.key("Escape");
  await settle();
  assert.equal(root.byAttr("role", "dialog").length, 0);
  assert.equal(doc.activeElement?.attributes["data-fid"], "eval:freeze", "focus goes back to what opened it");

  button(root, "Bekukan Kontrak").click();
  await settle();
  await press(root.byAttr("role", "dialog")[0]!, "Bekukan");
  assert.equal(call(fake, "freezeContracts").length, 1);
  assert.equal(root.byAttr("data-hash", "true")[0]?.text(), "f".repeat(64));
  assert.match(root.text(), /Kontrak dibekukan/);

  // Frozen: the draft cannot be changed and the buttons that change it are gone.
  assert.equal(root.byTag("button").filter((node) => ["Simpan Draft", "Impor Draft", "Bekukan Kontrak"].includes(node.text())).length, 0);
  const readonly = root.byAttr("data-editor", "pr-2")[0]!.byTag("textarea")[0]!;
  assert.notEqual(readonly.attributes["readonly"], undefined);
  assert.match(root.text(), /Kontrak tidak bisa diubah lagi/);
  handle.destroy();
});

test("the combined hash of a frozen set is the one the daemon computes", async () => {
  const files = { "pr-3": "bb", "pr-2": "aa" };
  const hash = createHash("sha256");
  for (const task of ["pr-2", "pr-3"]) {
    hash.update(task).update(Buffer.from([0])).update(files[task as keyof typeof files]).update(Buffer.from([0]));
  }
  assert.equal(await combinedHash(files), hash.digest("hex"));
});

// ------------------------------------------------------------ batch

test("running a batch needs the experiment's name typed again, and the filter is what is sent", async () => {
  const fake = evalFake();
  const { root, doc, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  assert.equal(root.byAttr("data-count", "done")[0]!.byTag("dd")[0]!.text(), "0");
  assert.equal(root.byAttr("data-count", "remaining")[0]!.byTag("dd")[0]!.text(), "12");
  assert.equal(root.byAttr("data-count", "blocked")[0]!.byTag("dd")[0]!.text(), "4");
  assert.match(root.byAttr("data-per-condition", "C")[0]!.text(), /terblokir: the owner's choice of distiller/);

  // Only conditions A and B, only the first replicate, at most three trials.
  for (const name of ["C", "D"]) {
    const box = root.byTag("label").find((node) => node.text() === `Kondisi ${name}`)!.byTag("input")[0]!;
    Object.assign(box, { checked: false });
  }
  Object.assign(root.byTag("label").find((node) => node.text() === "Ulangan 2")!.byTag("input")[0]!, { checked: false });
  Object.assign(root.byTag("label").find((node) => /Maksimum trial/.test(node.text()))!.byTag("input")[0]!, { value: "3" });
  button(root, "Jalankan Batch").click();
  await settle();
  const dialog = root.byAttr("role", "dialog")[0]!;
  assert.match(dialog.text(), /Ini memulai agent dan memakai kuota model: 3 trial dengan model claude-sonnet-5-5, effort high\./);
  assert.equal(doc.activeElement?.attributes["data-fid"], "eval:dialog-name", "focus goes to the name field");
  const confirm = dialog.byFid("eval:dialog-confirm");
  assert.equal(confirm.attributes["aria-disabled"], "true");

  const name = dialog.byTag("input")[0]!;
  Object.assign(name, { value: "pilo" });
  name.dispatch("input");
  confirm.click();
  await settle();
  assert.equal(call(fake, "run").length, 0, "a wrong name starts nothing");
  assert.equal(confirm.attributes["aria-disabled"], "true");

  Object.assign(name, { value: "pilot" });
  name.dispatch("input");
  assert.equal(confirm.attributes["aria-disabled"], "false");
  confirm.click();
  await settle();
  assert.deepEqual(call(fake, "run"), [["run", { exp: "pilot", confirm_name: "pilot", max_trials: 3, conditions: ["A", "B"], replicates: [1] }]]);
  assert.equal(root.byAttr("role", "dialog").length, 0);
  handle.destroy();
});

test("with nothing filtered out the run asks for everything and Escape closes the dialog without running", async () => {
  const fake = evalFake();
  const { root, doc, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  button(root, "Jalankan Batch").click();
  await settle();
  root.byAttr("role", "dialog")[0]!.key("Escape");
  await settle();
  assert.equal(call(fake, "run").length, 0);
  assert.equal(doc.activeElement?.attributes["data-fid"], "eval:run");
  button(root, "Jalankan Batch").click();
  await settle();
  const name = root.byAttr("role", "dialog")[0]!.byTag("input")[0]!;
  Object.assign(name, { value: " pilot " });
  root.byFid("eval:dialog-confirm").click();
  await settle();
  assert.deepEqual(call(fake, "run")[0]![1], { exp: "pilot", confirm_name: "pilot" });
  handle.destroy();
});

test("live progress follows a running batch and 'Hentikan Setelah Trial Ini' asks it to stop", async () => {
  const running = (log: string[], done: number) => evalState({
    plan: plan((item) => (item.task === "pr-2" && item.condition === "A" && done > 0 ? { done: true, status: "passed", passed: true, finished_at: 5 } : {})),
    job: { kind: "run", status: "running", started_at: 1, finished_at: null, log, result: null, error: null, error_code: null },
    active_job: { kind: "run", experiment: "pilot" },
  });
  const fake = evalFake(running(["locked: m / effort high"], 0));
  const { root, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  assert.match(root.byAttr("role", "log")[0]!.text(), /locked: m/);
  assert.equal(root.byFid("eval:run").attributes["disabled"], "", "no second run while one runs");

  fake.current = running(["locked: m / effort high", "trial pr-2.A.r1 passed"], 1);
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.match(root.byAttr("role", "log")[0]!.text(), /trial pr-2\.A\.r1 passed/);
  assert.match(root.text(), /2 dari 16 trial selesai/);

  await press(root, "Hentikan Setelah Trial Ini");
  assert.deepEqual(call(fake, "cancel")[0], ["cancel", "pilot"]);
  assert.match(root.text(), /Batch akan berhenti setelah trial yang sedang berjalan/);

  fake.current = evalState({
    plan: plan(),
    job: { kind: "run", status: "cancelled", started_at: 1, finished_at: 9, log: ["stopped"], result: { ran: 1, passed: 1, blocked: 4, setup_errors: 0 }, error: null, error_code: null },
  });
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.match(root.text(), /Selesai: 1 trial dijalankan, 1 lulus, 4 terblokir, 0 galat setup/);
  assert.equal(root.byTag("button").filter((node) => node.text() === "Hentikan Setelah Trial Ini").length, 0);
  handle.destroy();
});

test("a usage limit shows a banner with the reset time and 'Lanjutkan Batch' goes through the same confirmation", async () => {
  const limited = evalState({
    plan: plan((item) => {
      if (item.trial === "pr-2.A.r1") return { done: true, status: "passed", passed: true, finished_at: 10 };
      if (item.trial === "pr-2.B.r1") {
        return { status: "setup_error", finished_at: 20, api_error: { kind: "usage_limit", status: 429, detail: "You hit your limit", resets: "9:10pm (Asia/Jakarta)" } };
      }
      return {};
    }),
    job: { kind: "run", status: "done", started_at: 1, finished_at: 20, log: [], result: { ran: 2, passed: 1, blocked: 4, setup_errors: 1, stopped: "stopped after usage limit" }, error: null, error_code: null },
  });
  const fake = evalFake(limited);
  const { root, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  const alert = root.byClass("ui2-banner")[0]!;
  assert.match(alert.text(), /Berhenti: batas pemakaian tercapai/);
  assert.match(alert.text(), /9:10pm \(Asia\/Jakarta\)/);
  await press(alert, "Lanjutkan Batch");
  assert.equal(root.byAttr("role", "dialog").length, 1, "resuming asks for the name too");
  assert.equal(call(fake, "run").length, 0);
  handle.destroy();
});

test("a failed batch says why and an old usage limit that a later run replaced shows no banner", async () => {
  const replaced = evalState({
    plan: plan((item) => {
      if (item.trial === "pr-2.B.r1") return { done: true, status: "passed", passed: true, finished_at: 30 };
      return {};
    }),
  });
  assert.equal(usageLimit(replaced.plan), null);
  const fake = evalFake(evalState({ job: { kind: "run", status: "failed", started_at: 1, finished_at: 2, log: [], result: null, error: "work_dir is inside the home folder", error_code: "MPW_INVALID_INPUT" } }));
  const { root, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  assert.match(root.text(), /work_dir is inside the home folder/);
  handle.destroy();
});

// ------------------------------------------------------------ report

test("the report shows metrics and pairwise statistics per scope, and the learning curve with a data table", async () => {
  const withReport = evalState({
    report: { summary: summary(), markdown: "# report", markdown_truncated: false },
    plan: plan((item) => (item.task === "pr-2" && item.condition === "B" ? { done: true, status: "passed", passed: true, finished_at: 5, has_raw: true } : {})),
  });
  const fake = evalFake(withReport);
  const { root, handle } = await connected(fake);
  root.byFid("seg-report").click();
  await settle();
  const metrics = root.byAttr("aria-label", "Metrik per kondisi")[0]!;
  const rows = metrics.byTag("tbody")[0]!.byTag("tr").map((row) => [...row.byTag("th"), ...row.byTag("td")].map((cell) => cell.text()));
  assert.deepEqual(rows[0], ["A", "4", "50,0%", "0,6", "12.000", "120", "0,31", "1.234", "–"]);
  assert.equal(rows[1]?.[2], "75,0%");
  const compare = root.byAttr("aria-label", "Perbandingan berpasangan")[0]!;
  assert.deepEqual([...compare.byTag("tbody")[0]!.byTag("tr")[0]!.byTag("td")].map((cell) => cell.text()),
    ["2", "< 0,001", "25,0% [-10,0%, 60,0%]", "0,500", "0,250", "0,125"]);

  button(root.byAttr("aria-label", "Cakupan task")[0]!, "Latih").click();
  await settle();
  assert.equal(root.byAttr("aria-label", "Metrik per kondisi")[0]!.byTag("tbody")[0]!.byTag("tr")[1]!.byTag("td")[1]!.text(), "100,0%");
  assert.match(root.text(), /Belum ada pasangan yang bisa dibandingkan/);

  const chart = root.byAttr("data-curve", "true")[0]!;
  assert.equal(chart.byTag("polyline").length, 2);
  assert.equal(chart.byTag("svg")[0]!.attributes["role"], "img");
  assert.match(chart.byTag("svg")[0]!.attributes["aria-label"]!, /2 kondisi dalam 2 langkah/);
  const dataTable = root.byTag("details").find((node) => /Data kurva/.test(node.text()))!;
  assert.deepEqual(dataTable.byTag("tbody")[0]!.byTag("tr")[1]!.byTag("td").map((cell) => cell.text()), ["50,0%", "75,0%"]);
  handle.destroy();
});

test("'Segarkan Laporan' rebuilds the report with the chosen baseline and adds the distiller's tokens", async () => {
  const withRaw = evalState({
    plan: plan((item) => (item.condition === "C" ? { blocked: null, done: true, status: "passed", passed: true, finished_at: 5, has_raw: true } : {})),
  });
  const fake = evalFake(withRaw);
  const { root, handle } = await connected(fake);
  root.byFid("seg-report").click();
  await settle();
  assert.match(root.text(), /Belum ada laporan/);
  const before = call(fake, "trial").length;
  fake.current = { ...fake.current, report: { summary: summary(), markdown: "# report", markdown_truncated: false } };
  await press(root, "Segarkan Laporan");
  assert.deepEqual(call(fake, "report")[0], ["report", "pilot", "A"]);
  // The distiller only runs after train trials of a learning condition: C on pr-2, two replicates.
  assert.equal(call(fake, "trial").length - before, 2);
  assert.ok(call(fake, "trial").every((item) => String(item[2]).startsWith("pr-2.C.")));
  assert.match(root.text(), /Laporan diperbarui/);
  handle.destroy();
});

test("inspecting a trial shows its patch and lessons as text, never as markup, and Escape closes it", async () => {
  const withRaw = evalState({
    report: { summary: summary(), markdown: "# report", markdown_truncated: false },
    plan: plan((item) => (item.trial === "pr-2.B.r1" ? { done: true, status: "passed", passed: true, finished_at: 5, has_raw: true } : {})),
  });
  const fake = evalFake(withRaw);
  const { root, doc, handle } = await connected(fake);
  root.byFid("seg-report").click();
  await settle();
  const row = root.byFid("eval:trial:pr-2.B.r1");
  assert.match(row.text(), /pr-2 . kondisi B . ulangan 1/, "replicates count from 1, as the daemon numbers them");
  row.click();
  await settle();
  const drawer = root.byAttr("data-drawer", "pr-2.B.r1")[0]!;
  assert.match(drawer.byAttr("data-patch", "true")[0]!.text(), /<script>alert\(1\)<\/script>/);
  assert.match(drawer.byAttr("data-lessons", "true")[0]!.text(), /<b>Prefer small steps<\/b>/);
  assert.equal(root.byTag("script").length, 0);
  assert.equal(root.byTag("b").length, 0);
  assert.match(drawer.text(), /claude-haiku-5-5 · 400 token · 1 dipromosikan/);
  assert.equal(doc.activeElement?.attributes["data-fid"], "eval:inspect-close");
  drawer.key("Escape");
  await settle();
  assert.equal(root.byAttr("data-drawer", "pr-2.B.r1").length, 0);
  assert.equal(doc.activeElement?.attributes["data-fid"], "eval:trial:pr-2.B.r1");
  handle.destroy();
});

test("'Salin Ringkasan' copies a plain-text summary, or shows it for manual copying when there is no clipboard", async (context) => {
  const withReport = evalState({ report: { summary: summary(), markdown: "# report", markdown_truncated: false } });
  const original = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  context.after(() => {
    if (original !== undefined) Object.defineProperty(globalThis, "navigator", original);
  });
  const copied: string[] = [];
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: { writeText: async (text: string) => { copied.push(text); } } } });
  const first = await connected(evalFake(withReport));
  first.root.byFid("seg-report").click();
  await settle();
  await press(first.root, "Salin Ringkasan");
  assert.equal(copied.length, 1);
  assert.match(copied[0]!, /Eksperimen pilot · model claude-sonnet-5-5 · effort high · baseline A/);
  assert.match(copied[0]!, /A: lulus 50,0%, skor parsial 0,6/);
  assert.match(copied[0]!, /A → B: McNemar p < 0,001/);
  assert.match(first.root.text(), /Ringkasan disalin/);
  first.handle.destroy();

  Object.defineProperty(globalThis, "navigator", { configurable: true, value: {} });
  const second = await connected(evalFake(withReport));
  second.root.byFid("seg-report").click();
  await settle();
  await press(second.root, "Salin Ringkasan");
  assert.match((second.root.byFid("eval:copy-box") as FakeNode & { value: string }).value, /baseline A/);
  second.handle.destroy();
});

// ------------------------------------------------------------ creation, errors, destroy

test("a new experiment needs a plain name and a repository, and is created and opened", async () => {
  const fake = evalFake();
  fake.list = [];
  const view = await studio(fake);
  Object.assign(view.root.byAttr("type", "password")[0]!, { value: "operator-token" });
  await press(view.root, "Hubungkan");
  const set = (label: RegExp, value: string): void => {
    Object.assign(view.root.byTag("label").find((node) => label.test(node.text()))!.byTag("input")[0]!, { value });
  };
  set(/Nama eksperimen/, "../escape");
  set(/Repositori yang diputar ulang/, "D:/repo");
  await press(view.root, "Buat eksperimen");
  assert.match(view.root.text(), /satu nama polos/);
  assert.equal(call(fake, "init").length, 0);
  set(/Nama eksperimen/, "pilot");
  fake.list = [{ id: "pilot", name: "pilot", model: null, effort: null, ready: false, error: null, locked: false, contracts_frozen: false, trials_recorded: 0, job: null }];
  await press(view.root, "Buat eksperimen");
  assert.deepEqual(call(fake, "init")[0], ["init", { exp: "pilot", repo: "D:/repo" }]);
  assert.match(view.root.text(), /Eksperimen dibuat/);
  assert.equal(call(fake, "state").length > 0, true, "the new experiment is opened");
  view.handle.destroy();
});

test("a daemon error is shown and nothing else changes", async () => {
  const fake = evalFake();
  const failing: EvalClient = { ...fake.api, build: async () => { throw new Error("Daemon request /v1/operator/eval/build failed with status 409: the experiment is locked"); } };
  const { root, handle } = await connected(Object.assign(fake, { api: failing }));
  await press(root, "Bangun Taskset");
  assert.match(root.text(), /Gagal · .*the experiment is locked/);
  handle.destroy();
});

test("destroying the view stops polling and drops the credential and the drafts", async () => {
  const fake = evalFake(evalState({
    job: { kind: "run", status: "running", started_at: 1, finished_at: null, log: [], result: null, error: null, error_code: null },
    active_job: { kind: "run", experiment: "pilot" },
  }));
  const { root, handle } = await connected(fake);
  handle.destroy();
  const after = fake.calls.length;
  await new Promise((resolve) => setTimeout(resolve, 80));
  assert.equal(fake.calls.length, after);
  assert.equal(root.children.length, 0);
});

// ------------------------------------------------------------ pure parts and the HTTP client

test("the distiller settings are written into C's learn command and read back", () => {
  const base = conditions()["C"]!;
  assert.deepEqual(distillerOf(base), { model: "claude-haiku-5-5", planner: false });
  const planner = withDistiller(base, "claude-opus-5-5", true, REQUIRES);
  assert.deepEqual(planner.learn?.[0]?.slice(-4), ["--model", "claude-opus-5-5", "--promoter-tier", "planner"]);
  assert.equal(planner.requires, null);
  assert.deepEqual(distillerOf(planner), { model: "claude-opus-5-5", planner: true });
  const back = withDistiller(planner, "claude-opus-5-5", false, REQUIRES);
  assert.deepEqual(back.learn?.[0]?.slice(-2), ["--model", "claude-opus-5-5"]);
  assert.equal(back.requires, REQUIRES, "without the permission C is blocked again");
  assert.notEqual(withDistiller(base, "", true, REQUIRES).requires, null, "a planner without a model stays blocked");
  assert.deepEqual(base.learn?.[0]?.slice(-2), ["--model", "claude-haiku-5-5"], "the input is not changed");
});

test("environment text, plain ids, plan counts and the run estimate", () => {
  assert.equal(envToText({ A: "1", B: "x=y" }), "A=1\nB=x=y");
  assert.deepEqual(textToEnv("A=1\n\n B = 2 \nC=x=y"), { env: { A: "1", B: " 2", C: "x=y" } });
  assert.deepEqual(textToEnv("A=1\nbroken"), { badLine: 2 });
  assert.deepEqual(["pilot", "pr-2.A", ".x", "x.", "a/b", "", "a b"].map(isPlainId), [true, true, false, false, false, false, false]);
  const value = evalState().plan;
  assert.deepEqual(planCounts(value), { done: 0, blocked: 4, remaining: 12, total: 16 });
  const all = { conditions: new Set(["A", "B", "C", "D"]), replicates: new Set([1, 2]), max: null };
  assert.equal(runnable(value, all), 12);
  assert.equal(runnable(value, { ...all, max: 5 }), 5);
  assert.equal(runnable(value, { ...all, conditions: new Set(["C"]) }), 0, "a blocked condition runs nothing");
  assert.equal(runnable(null, all), 0);
});

test("the learning curve spans the chronological order and skips a condition with no points", () => {
  const curve = curveOf(summary().curve, ["A", "B", "Z"]);
  assert.deepEqual(curve.lines.map((line) => line.condition), ["A", "B"]);
  assert.equal(curve.steps, 2);
  assert.equal(curve.lines[1]?.points.split(" ").length, 2);
  const [first, second] = curve.lines[1]!.points.split(" ");
  assert.ok(Number(first!.split(",")[0]) < Number(second!.split(",")[0]), "older tasks are on the left");
  assert.ok(Number(first!.split(",")[1]) < Number(second!.split(",")[1]), "a higher rate is higher on the page");
});

test("the HTTP client maps each eval method to its route, with the token and the experiment in the query or body", async () => {
  const seen: { method: string; url: string; body: unknown; auth: string | null }[] = [];
  const client = createHttpDaemonClient("http://127.0.0.1:7474", async (url, init) => {
    seen.push({
      method: init?.method ?? "GET",
      url: String(url).replace("http://127.0.0.1:7474", ""),
      body: init?.body === undefined ? null : JSON.parse(String(init.body)),
      auth: new Headers(init?.headers).get("authorization"),
    });
    return Response.json(String(url).endsWith("/experiments") ? { experiments: [] } : {});
  });
  const api = client.operator!.eval!;
  assert.deepEqual(await api.experiments("tok"), []);
  await api.state("tok", "my exp");
  await api.contracts("tok", "e");
  await api.trial("tok", "e", "pr-2.A.r1");
  await api.init("tok", { exp: "e", repo: "r" });
  await api.build("tok", "e", 5);
  await api.saveContract("tok", "e", "pr-2", "text");
  await api.importContracts("tok", "e", { "pr-2": "text" });
  await api.checkContracts("tok", "e");
  await api.freezeContracts("tok", "e");
  await api.validate("tok", "e");
  await api.run("tok", { exp: "e", confirm_name: "e", max_trials: 1 });
  await api.cancel("tok", "e");
  await api.report("tok", "e", "A");
  assert.deepEqual(seen.map((item) => `${item.method} ${item.url}`), [
    "GET /v1/operator/eval/experiments",
    "GET /v1/operator/eval/state?exp=my%20exp",
    "GET /v1/operator/eval/contracts?exp=e",
    "GET /v1/operator/eval/trial?exp=e&trial=pr-2.A.r1",
    "POST /v1/operator/eval/init",
    "POST /v1/operator/eval/build",
    "POST /v1/operator/eval/contracts/save",
    "POST /v1/operator/eval/contracts/import",
    "POST /v1/operator/eval/contracts/check",
    "POST /v1/operator/eval/contracts/freeze",
    "POST /v1/operator/eval/validate",
    "POST /v1/operator/eval/run",
    "POST /v1/operator/eval/cancel",
    "POST /v1/operator/eval/report",
  ]);
  assert.ok(seen.every((item) => item.auth === "Bearer tok"));
  assert.deepEqual(seen[11]!.body, { exp: "e", confirm_name: "e", max_trials: 1 });
  assert.deepEqual(seen[5]!.body, { exp: "e", limit: 5 });
});

// ------------------------------------------------------------ review fixes (PR #54)

const batchBox = (root: FakeNode, label: string): FakeNode =>
  root.byTag("label").find((node) => node.text() === label)!.byTag("input")[0]!;
const choice = (root: FakeNode, label: string, checked: boolean): void => {
  const box = batchBox(root, label);
  Object.assign(box, { checked });
  box.dispatch("change");
};
const typeMax = (root: FakeNode, value: string): void => {
  const box = root.byTag("label").find((node) => /Maksimum trial/.test(node.text()))!.byTag("input")[0]!;
  Object.assign(box, { value });
  box.dispatch("input");
};

test("the run estimate follows the choices live, and a choice that would run everything is refused", async () => {
  const fake = evalFake();
  const { root, handle } = await connected(fake);
  root.byFid("seg-batch").click();
  await settle();
  const estimate = (): string | null => root.byAttr("data-estimate", "12")[0]?.getAttribute("data-estimate") ?? root.byTag("p").find((node) => node.attributes["data-estimate"] !== undefined)!.attributes["data-estimate"]!;
  const run = (): FakeNode => root.byFid("eval:run");
  const problem = (): string => root.byAttr("data-batch-problem", "true")[0]!.text();
  assert.equal(estimate(), "12");
  assert.equal(run().attributes["aria-disabled"], "false");

  // The daemon reads an empty list as "all": no condition ticked must never reach it.
  for (const name of ["A", "B", "C", "D"]) choice(root, `Kondisi ${name}`, false);
  assert.equal(estimate(), "0");
  assert.match(problem(), /minimal satu kondisi dan satu ulangan/);
  assert.equal(run().attributes["aria-disabled"], "true");
  run().click();
  await settle();
  assert.equal(root.byAttr("role", "dialog").length, 0, "no dialog for a choice that runs nothing");
  assert.equal(call(fake, "run").length, 0);

  choice(root, "Kondisi A", true);
  assert.equal(estimate(), "4");
  choice(root, "Ulangan 1", false);
  choice(root, "Ulangan 2", false);
  assert.match(problem(), /minimal satu kondisi dan satu ulangan/, "no replicate is refused too");
  choice(root, "Ulangan 1", true);
  choice(root, "Ulangan 2", true);

  // A cap that is not a positive whole number is an error, never a silently dropped cap.
  for (const bad of ["0", "-1", "1.5", "abc"]) {
    typeMax(root, bad);
    assert.match(problem(), /bilangan bulat positif/, `max ${bad}`);
    assert.equal(run().attributes["aria-disabled"], "true");
    run().click();
    await settle();
    assert.equal(root.byAttr("role", "dialog").length, 0, `max ${bad} opens nothing`);
  }
  assert.equal(call(fake, "run").length, 0, "nothing was ever sent");

  typeMax(root, "3");
  assert.equal(problem(), "");
  assert.equal(estimate(), "3");
  assert.equal(run().attributes["aria-disabled"], "false");
  typeMax(root, "");
  assert.equal(estimate(), "4");
  handle.destroy();
});

test("a complete contract that the daemon lists with nothing missing is not a gap", async () => {
  const fake = evalFake();
  fake.check = { gaps: [{ task: "pr-2", missing: [] }, { task: "pr-3", missing: [] }], without_contract: [] };
  const { root, handle } = await connected(fake);
  root.byFid("seg-contracts").click();
  await settle();
  await press(root, "Cek Kelengkapan");
  assert.equal(root.byAttr("data-gap", "pr-2").length, 0);
  assert.equal(root.byAttr("data-gap", "pr-3").length, 0);
  assert.match(root.byAttr("data-check", "true")[0]!.text(), /Setiap nama yang dipakai tes sudah ada di kontrak/);
  handle.destroy();
});

test("switching experiments leaves nothing of the previous one in the form", async () => {
  const fake = evalFake();
  const first = evalState().experiment;
  const other = evalState({ experiment: { ...first, name: "other", conditions: { A: first.conditions["A"]!, B: first.conditions["B"]! } } });
  fake.list.push({ ...fake.list[0]!, id: "other", name: "other" });
  const { root, handle } = await connected(fake);
  assert.equal(root.byAttr("data-condition", "C").length, 1, "the first experiment has C");

  root.byFid("seg-report").click();
  await settle();
  const baseline = root.byTag("select").find((node) => node.attributes["data-fid"] === undefined && node.byTag("option").some((o) => o.text() === "D"))!;
  Object.assign(baseline, { value: "D" });
  baseline.dispatch("change");

  fake.current = other;
  const picker = root.byTag("select")[0]!;
  Object.assign(picker, { value: "other" });
  picker.dispatch("change");
  await settle();
  root.byFid("seg-setup").click();
  await settle();
  assert.equal(root.byAttr("data-condition", "C").length, 0, "C is not offered to an experiment that never had it");
  assert.equal(root.byAttr("data-condition", "D").length, 0);
  root.byFid("seg-report").click();
  await settle();
  const options = root.byTag("select").flatMap((node) => node.byTag("option").map((o) => o.text()));
  assert.equal(options.includes("D"), false, "the old baseline choice is gone");
  await press(root, "Segarkan Laporan");
  assert.deepEqual(call(fake, "report").at(-1)?.slice(1), ["other", "A"], "the report asks for a baseline that exists");
  handle.destroy();
});

test("a trial can be inspected before the first report is built", async () => {
  const fake = evalFake(evalState({
    report: { summary: null, markdown: null, markdown_truncated: false },
    plan: plan((item) => (item.trial === "pr-2.B.r1" ? { done: true, status: "passed", passed: true, finished_at: 5, has_raw: true } : {})),
  }));
  const { root, handle } = await connected(fake);
  root.byFid("seg-report").click();
  await settle();
  assert.match(root.text(), /Belum ada laporan/);
  root.byFid("eval:trial:pr-2.B.r1").click();
  await settle();
  assert.ok(root.byAttr("data-drawer", "pr-2.B.r1")[0], "the drawer opens without a report");
  handle.destroy();
});

test("clearing the distiller model removes the old --model, and the token can be changed in place", async () => {
  const cleared = withDistiller(conditions()["C"]!, "", false, REQUIRES);
  assert.equal(cleared.learn?.[0]?.includes("--model"), false);
  assert.equal(distillerOf(cleared).model, "");

  const fake = evalFake();
  const { root, handle } = await connected(fake);
  await press(root, "Ganti token");
  assert.equal(root.byAttr("type", "password").length, 1, "asks for a token again");
  assert.equal(root.byTag("select").length, 0, "nothing of the old session is left on screen");
  handle.destroy();
});
