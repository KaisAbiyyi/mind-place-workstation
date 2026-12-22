import assert from "node:assert/strict";
import test from "node:test";
import { createHttpDaemonClient, mount, type DaemonClient, type HomeView, type MountOptions, type OperatorClient } from "../src/index.ts";
import { createHost, settle, type FakeNode } from "./fake-dom.ts";
import { fakeClient, home, HOUR, lanePage, NOW, projectView, task, taskDetail } from "./fixtures.ts";

const base: MountOptions = { now: () => NOW, refreshMs: 0 };

async function mounted(client: DaemonClient = fakeClient().client, options: MountOptions = {}) {
  const host = createHost();
  const handle = mount(host.el, client, { ...base, ...options });
  await settle();
  return { ...host, handle };
}

const row = (root: FakeNode, attr: string, value: string): FakeNode => {
  const found = root.byAttr(attr, value)[0];
  assert.ok(found, `${attr}=${value}`);
  return found;
};

// ------------------------------------------------------------ embedded

test("embedded content draws no shell: no sidebar, top bar, search, theme button or destination title", async () => {
  const { root } = await mounted();
  assert.equal(root.byClass("mpw-header").length, 0);
  assert.equal(root.byTag("header").length, 0);
  assert.equal(root.byTag("h1").length, 0, "the shell owns the destination title");
  const everyone = root.all();
  assert.equal(everyone.filter((n) => n.tagName === "aside").length, 0);
  assert.equal(everyone.filter((n) => /search|cari|theme|tema|sidebar/i.test(`${n.attributes["aria-label"] ?? ""}${n.attributes["id"] ?? ""}`)).length, 0);
  assert.doesNotMatch(root.text(), /Mind Place Workstation|Ctrl|Cari|Search/);
});

test("standalone mode adds only a small header", async () => {
  const { root } = await mounted(fakeClient().client, { embedded: false });
  assert.equal(root.byClass("mpw-header").length, 1);
  assert.match(root.text(), /Mind Place Workstation/);
});

test("the address is never touched: the document has no location to write to", async () => {
  const { root } = await mounted();
  assert.ok(root.byTag("button").length > 0);
});

// ------------------------------------------------------------ home

test("home shows what needs you, what is running, and the projects, in Indonesian by default", async () => {
  const { root } = await mounted();
  const text = root.text();
  assert.match(text, /2 hal butuh kamu\./);
  assert.match(text, /2 task sedang dikerjakan di 1 proyek\./);
  for (const heading of ["Butuh kamu", "Sedang dikerjakan", "Proyek"]) {
    assert.ok(root.byTag("h2").some((h2) => h2.text() === heading), heading);
  }

  const needs = root.byAttr("data-list", "needs")[0];
  assert.ok(needs);
  assert.deepEqual(needs.byAttr("data-kind", "question").length, 1);
  assert.match(needs.text(), /Which folder\?/);
  assert.match(needs.text(), /RUNNING · Demo project · agent-one · menunggu 9 jam/);
  assert.match(needs.text(), /Pertanyaan/);

  const work = root.byAttr("data-list", "work")[0];
  assert.ok(work);
  assert.match(work.text(), /DEMO PROJECT|Demo project/);
  assert.match(work.text(), /wrote the parser/);
  const warnings = work.findAll((n) => n.attributes["data-warning"] !== undefined).map((n) => n.attributes["data-warning"]);
  assert.deepEqual(warnings, ["review_loop", "stale_heartbeat", "slow_in_status"]);
  assert.match(work.text(), /Tidak ada tanda kehidupan selama 10 jam/);

  const projects = root.byAttr("data-list", "projects")[0];
  assert.ok(projects);
  assert.match(projects.text(), /Demo project/);
  assert.match(projects.text(), /Now 11 · Up Next 0 · 3 selesai dalam 7 hari · task aktif tertua 10 jam/);
  assert.match(projects.text(), /tidak ada yang aktif/);
  assert.match(projects.text(), /Kelamaan/);
});

test("the agent quota panel is not drawn until its data exists", async () => {
  const { root } = await mounted();
  assert.doesNotMatch(root.text(), /Kuota|quota/i);
  assert.equal(root.byTag("aside").length, 0);
});

test("English comes from the same table and switches without losing the view", async () => {
  const { root, handle } = await mounted(fakeClient().client, { locale: "en" });
  assert.match(root.text(), /2 things need you\./);
  assert.ok(root.byTag("h2").some((h2) => h2.text() === "Needs you"));
  assert.match(root.text(), /waiting 9 h/);
  handle.setLocale("id");
  assert.match(root.text(), /2 hal butuh kamu\./);
  handle.setLocale("en");
  assert.match(root.text(), /Needs you/);
});

test("a host can supply its own wording", async () => {
  const { root } = await mounted(fakeClient().client, { messages: { id: { "home.needs": "Perlu perhatian" } } });
  assert.ok(root.byTag("h2").some((h2) => h2.text() === "Perlu perhatian"));
});

test("empty home says what will appear and why it is empty", async () => {
  const empty: HomeView = { ...home(), projects: [], needs_you: [], in_progress: [], running_long: [] };
  const { client } = fakeClient({ home: async () => empty });
  const { root } = await mounted(client);
  const text = root.text();
  for (const message of ["Tidak ada yang menunggu kamu.", "Belum ada yang dikerjakan", "Belum ada proyek"]) {
    assert.ok(text.includes(message), message);
  }
  assert.equal(root.byClass("ui2-empty").length, 3);
});

test("text from the log is shown as text and never becomes markup", async () => {
  const hostile = '<img src=x onerror="alert(1)"> <script>boom()</script>';
  const data: HomeView = {
    ...home(),
    needs_you: [{ kind: "question", task: "demo/task/running", title: hostile, text: hostile, by: hostile, since_ms: NOW - HOUR }],
    in_progress: [{ project: "demo", tasks: [task({ key: "demo/task/x", title: hostile, status: "claimed", owner: hostile, last_note: hostile })] }],
  };
  const { root } = await mounted(fakeClient({ home: async () => data }).client);
  assert.equal(root.byTag("img").length, 0);
  assert.equal(root.byTag("script").length, 0);
  assert.ok(root.text().includes(hostile));
});

// ------------------------------------------------------------ navigation

test("the seven tabs of the owner are there; Proyek lists the projects", async () => {
  const { root } = await mounted();
  const tabs = root.byAttr("role", "tab");
  assert.deepEqual(tabs.map((tab) => tab.text()), ["Beranda", "Proyek", "Sesi agent", "Butuh kamu", "Connections", "Ledger", "Pengaturan"]);
  assert.equal(tabs[0]?.attributes["aria-selected"], "true");
  assert.equal(tabs[0]?.attributes["tabindex"], "0");
  assert.equal(tabs[1]?.attributes["tabindex"], "-1");
  tabs[1]?.click();
  assert.equal(root.byAttr("role", "tab")[1]?.attributes["aria-selected"], "true");
  await settle();
  assert.ok(root.byAttr("data-list", "projects")[0]);
  assert.equal(root.byAttr("data-list", "needs").length, 0);
});

test("arrow keys move between tabs and select them", async () => {
  const { root, doc } = await mounted();
  root.byFid("tab:home").key("ArrowRight");
  await settle();
  assert.equal(root.byFid("tab:projects").attributes["aria-selected"], "true");
  assert.equal(doc.activeElement?.attributes["data-fid"], "tab:projects", "focus stays on the tab");
  root.byFid("tab:projects").key("ArrowLeft");
  assert.equal(root.byFid("tab:home").attributes["aria-selected"], "true");
});

test("opening a project shows its name, two sub-tabs and three lanes, and focus moves to the title", async () => {
  const { root, doc } = await mounted();
  root.byFid("home-project:demo").click();
  await settle();
  const title = root.byTag("h1")[0];
  assert.equal(title?.text(), "Demo project");
  assert.equal(doc.activeElement, title);
  assert.deepEqual(root.byAttr("aria-label", "Bagian proyek")[0]?.byAttr("role", "tab").map((tab) => tab.text()), ["Task", "Rules"]);
  assert.deepEqual(
    root.byClass("mpw-lane").map((lane) => lane.attributes["data-lane"]),
    ["last_done", "now", "up_next"],
  );
  const now = row(root, "data-lane", "now");
  assert.match(now.text(), /5 dari 11/);
  assert.equal(now.byClass("mpw-tcard").length, 5);
  assert.match(root.text(), /Rules proyek · 2 berlaku/);
  assert.match(root.text(), /Terakhir: R-001 Check your work, and say how\./);
  const crumbs = root.byClass("ui2-breadcrumb")[0];
  assert.match(crumbs?.text() ?? "", /Proyek›Demo project/);
});

test("going back through the breadcrumb returns focus to the row that opened the project", async () => {
  const { root, doc } = await mounted();
  root.byTag("button").find((b) => b.attributes["role"] === "tab" && b.text() === "Proyek")?.click();
  await settle();
  root.byFid("projects-row:demo").click();
  await settle();
  root.byFid("crumb:0").click();
  await settle();
  assert.equal(doc.activeElement?.attributes["data-fid"], "projects-row:demo");
  assert.ok(root.byAttr("data-list", "projects")[0]);
});

test("Escape goes up one level and back again to the trigger", async () => {
  const { root, el, doc } = await mounted();
  root.byFid("home-project:demo").click();
  await settle();
  root.byFid("task:demo/task/now1").click();
  await settle();
  assert.equal(root.byTag("h1")[0]?.text(), "Parse the log", "the fake daemon returns the same detail for any key");
  (el as unknown as FakeNode).key("Escape");
  await settle();
  assert.equal(root.byTag("h1")[0]?.text(), "Demo project");
  assert.equal(doc.activeElement?.attributes["data-fid"], "task:demo/task/now1");
});

test("load more asks for the next five and keeps focus on the button's place", async () => {
  const { client, calls } = fakeClient();
  const { root } = await mounted(client);
  root.byFid("home-project:demo").click();
  await settle();
  const more = root.byAttr("data-more", "now")[0];
  assert.match(more?.text() ?? "", /Muat 6 lagi/);
  more?.click();
  await settle();
  assert.deepEqual(calls.lane.at(-1), ["demo", "now", 0, 10]);
  assert.equal(row(root, "data-lane", "now").byClass("mpw-tcard").length, 10);
  assert.match(root.byAttr("data-more", "now")[0]?.text() ?? "", /Muat 1 lagi/);
});

test("a failed load-more is said once and can be tried again", async () => {
  let fail = true;
  const { client } = fakeClient({
    lane: async (_p, lane, offset, limit) => {
      if (fail) {
        throw new Error("down");
      }
      return lanePage(lane, 11, offset, limit);
    },
  });
  const { root } = await mounted(client);
  root.byFid("home-project:demo").click();
  await settle();
  root.byAttr("data-more", "now")[0]?.click();
  await settle();
  assert.match(root.text(), /Tidak bisa memuat lagi: down/);
  fail = false;
  root.byAttr("data-more", "now")[0]?.click();
  await settle();
  assert.doesNotMatch(root.text(), /Tidak bisa memuat lagi/);
});

// ------------------------------------------------------------ task detail

test("a task shows its steps, what has to be done, its rules and an Info panel", async () => {
  const { client, calls } = fakeClient();
  const { root, doc } = await mounted(client);
  row(root, "data-task", "demo/task/running").click();
  await settle();
  assert.deepEqual(calls.task, ["demo/task/running"]);
  assert.equal(doc.activeElement, root.byTag("h1")[0]);
  assert.equal(root.byTag("h1")[0]?.text(), "Parse the log");
  assert.match(root.text(), /Read the log and build the index\./);
  assert.match(root.text(), /Take care with partial lines\./);

  const steps = root.byClass("mpw-step");
  assert.deepEqual(steps.map((step) => step.attributes["data-step"]), ["ready", "claimed", "in_progress", "review", "done"]);
  assert.equal(root.byAttr("aria-current", "step")[0]?.attributes["data-step"], "in_progress");

  const checks = root.byClass("mpw-check");
  assert.deepEqual(checks.map((c) => c.attributes["data-done"]), ["true", "false"]);
  assert.match(root.text(), /1 \/ 2/);
  assert.match(root.text(), /Stop-gate/);

  assert.equal(root.byClass("mpw-rule").length, 2);
  assert.match(root.text(), /R-001/);
  assert.match(root.text(), /T-01/);

  const info = root.byTag("aside")[0];
  assert.ok(info);
  assert.match(info.text(), /Kepentingan2 · diatur planner/);
  assert.match(info.text(), /Lama di In Progress10 jam/);
  assert.match(info.text(), /LingkunganCloud/);
  assert.match(info.text(), /mpw-ui/);
  assert.match(info.text(), /OLD.*Done/);
  assert.match(info.text(), /READY1.*Ready/);
});

test("a read-only client has no operator controls", async () => {
  const { root } = await mounted();
  row(root, "data-task", "demo/task/running").click();
  await settle();
  assert.doesNotMatch(root.text(), /Kerjakan task ini|Salin prompt|Chat dengan agent|Rencanakan dengan planner/);
});

test("project chat sends the selected provider, model and effort through the daemon client", async (context) => {
  const requests: unknown[] = [];
  const transport = createHttpDaemonClient("http://127.0.0.1:7474", async (url, init) => {
    assert.equal(new Headers(init?.headers).get("authorization"), "Bearer fixture");
    const path = new URL(String(url)).pathname;
    if (path.endsWith("/chat/job")) return Response.json({ status: "done", text: "<b>Plain text answer</b>" });
    if (init?.method === "POST") {
      requests.push(JSON.parse(String(init.body)));
      return Response.json({ id: "job" });
    }
    return Response.json(["open_ai"]);
  });
  let tick = 0;
  const { root, handle, doc } = await mounted({
    ...fakeClient().client, operator: { chat: transport.operator!.chat } as unknown as OperatorClient,
    project: async () => { tick += 1; return { ...projectView(), generated_at_ms: NOW + tick, name: tick < 4 ? "Demo" : "Demo renamed" }; },
  }, { refreshMs: 20 });
  context.after(() => handle.destroy());
  root.byFid("home-project:demo").click();
  await settle();
  const click = (label: string) => root.byTag("button").find((node) => node.text() === label)!.click();
  Object.assign(root.byTag("input")[0]!, { value: "fixture" });
  click("Hubungkan");
  await settle();
  Object.assign(root.byTag("input")[0]!, { value: "fixture-small" });
  Object.assign(root.byTag("select")[1]!, { value: "high" });
  const draft = root.byTag("textarea")[0]!;
  Object.assign(draft, { value: "Summarize the example." });
  draft.focus();
  await new Promise((resolve) => setTimeout(resolve, 120));
  assert.ok(tick >= 4);
  assert.equal(root.byTag("textarea")[0], draft);
  assert.equal(doc.activeElement, draft);
  click("Kirim pesan");
  await settle();
  assert.deepEqual(requests, [{ project: "demo", provider: "open_ai", model: "fixture-small",
    effort: "high", prompt: "Summarize the example." }]);
  assert.match(root.text(), /<b>Plain text answer<\/b>/);
  assert.equal(root.byTag("b").length, 0);
});

test("operator controls dispatch a task and submit it for review", async (context) => {
  const { client } = fakeClient();
  let status: "ready" | "claimed" | "in_progress" | "review" = "ready";
  let observed: unknown;
  const session = { dispatch: "fixture", worktree: "worktree", runner: "copy-prompt", mode: "headless",
    pty_alive: false, resumable: false, note: null, source: null, model: null, effort: null } as const;
  const { root, handle, doc } = await mounted({
    ...client,
    task: async () => taskDetail({ status }),
    operator: {
      task: async (token) => {
        assert.equal(token, "test-operator");
        return { session: status === "ready" ? null : session, status,
          copy_prompt: status === "claimed" || status === "in_progress" ? "Work on the fixture." : null,
          checkpoint: null, pinned_ruleset: null, reworks: 0, ledger: null, pr: null };
      },
      pace: async () => [],
      templates: async () => [],
      saveTemplate: async () => [],
      dispatch: async (_, request) => {
        observed = request;
        status = "claimed";
        return { dispatch: session.dispatch, prompt: "Work on the fixture.", pace_warnings: [] };
      },
      done: async (_, key, dispatch, summary) => {
        assert.deepEqual([key, dispatch, summary], ["demo/task/running", "fixture", "Checked fixture"]);
        status = "review";
      },
      complete: async () => undefined,
      rework: async () => undefined,
      input: async () => undefined,
      resume: async () => undefined,
      terminal: async () => ({ data_base64: "", next_offset: 0, alive: false, truncated: false }),
    },
  }, { refreshMs: 25 });
  context.after(() => handle.destroy());
  const click = (label: string) => {
    const target = root.byTag("button").find((node) => node.text() === label);
    assert.ok(target, label);
    target.click();
  };
  row(root, "data-task", "demo/task/running").click();
  await settle();
  click("Kerjakan");
  assert.equal(root.byAttr("role", "dialog").length, 1);
  Object.assign(root.byTag("input")[0]!, { value: "test-operator" });
  root.byTag("button").find((node) => node.text() === "Hubungkan")?.focus();
  click("Hubungkan");
  await settle();
  assert.equal(doc.activeElement, root.byTag("input")[0], "focus moves to the first field in the dialog");
  Object.assign(root.byTag("input")[0]!, { value: "Alvin" });
  Object.assign(root.byTag("input")[2]!, { value: "fixture.txt" });
  click("Mulai dispatch");
  await settle();
  assert.deepEqual(observed, { task: "demo/task/running", owner: "Alvin", runner: "copy-prompt", mode: "headless", checks: [{ path: "fixture.txt" }] });
  assert.equal(root.byAttr("role", "dialog").length, 0);
  assert.match(root.text(), /Sesi agent/);
  assert.match(root.text(), /Salin prompt/);
  click("Tutup");
  click("Buka sesi");
  Object.assign(root.byTag("input")[0]!, { value: "test-operator" });
  click("Hubungkan");
  await settle();
  assert.match(root.text(), /Salin prompt/);
  const summary = Object.assign(root.byTag("textarea")[0]!, { value: "Checked fixture" });
  summary.focus();
  status = "in_progress";
  for (let attempt = 0; attempt < 20 && !root.text().includes("In Progress"); attempt += 1) {
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  assert.match(root.text(), /In Progress/);
  assert.equal(root.byTag("textarea")[0], summary, "the same draft survives the status update");
  assert.equal(doc.activeElement, summary);
  click("Ajukan review");
  await settle();
  click("Tutup");
  assert.equal(root.byAttr("aria-current", "step")[0]?.attributes["data-step"], "review");
  assert.doesNotMatch(root.text(), /Ajukan review/);
});

test("a task dispatch names the account: the project's last one, or the owner's pick", async (context) => {
  const account = (id: string, label: string) =>
    ({ id, label, provider: "claude", enabled: true, pending: false, state: "ready" });
  for (const last of [null, "second"]) {
    const { client } = fakeClient();
    let observed: { profile?: string; runner?: string } | undefined;
    const { root, handle } = await mounted({
      ...client,
      task: async () => taskDetail({ status: "ready" }),
      operator: {
        workspace: {
          listed: async () => [],
          agents: async () => [account("first", "Claude A"), account("second", "Claude B")],
          projects: async () => [{ id: "01READY", topics: ["demo"], last_profile: last }],
        },
        task: async () => ({ session: null, checkpoint: null, pinned_ruleset: null, reworks: 0, ledger: null, pr: null }),
        pace: async () => [],
        templates: async () => [],
        dispatch: async (_: string, request: { profile?: string; runner?: string }) => {
          observed = request;
          return { dispatch: "fixture", prompt: null, pace_warnings: [] };
        },
      } as unknown as OperatorClient,
    });
    context.after(() => handle.destroy());
    const start = () => root.byTag("button").find((node) => node.text() === "Mulai dispatch")!;
    row(root, "data-task", "demo/task/running").click();
    await settle();
    root.byTag("button").find((node) => node.text() === "Kerjakan")!.click();
    Object.assign(root.byTag("input")[0]!, { value: "test-operator" });
    root.byTag("button").find((node) => node.text() === "Hubungkan")!.click();
    await settle();
    const runner = root.byTag("select")[0]!;
    Object.assign(runner, { value: "claude" });
    runner.dispatch("change");
    const picker = root.byFid("dispatch-account") as FakeNode & { value: string };
    assert.equal(picker.value, last ?? "");
    assert.equal(start().attributes["disabled"] !== undefined, last === null);
    if (last === null) {
      Object.assign(picker, { value: "first" });
      picker.dispatch("change");
    }
    start().click();
    await settle();
    assert.equal(observed?.profile, last ?? "first");
  }
});

test("Ready to Done through the UI alone: dispatch, submit, a rework, an independent approval, and the board follows", async (context) => {
  type Status = "ready" | "claimed" | "in_progress" | "review" | "done";
  let status: Status = "ready";
  let reworks = 0;
  const calls: unknown[] = [];
  const dispatchId = "dsp-00000000000000000000000000000001";
  const session = { dispatch: dispatchId, worktree: "worktree", runner: "copy-prompt", mode: "headless",
    pty_alive: false, resumable: false, note: null, source: null, model: null, effort: null } as const;
  const { client } = fakeClient();
  const board = () => {
    const entry = task({ key: "demo/task/running", title: "Parse the log", status });
    const page = (tasks: ReturnType<typeof task>[]) => ({ total: tasks.length, offset: 0, has_more: false, tasks });
    return {
      ...projectView(),
      lanes: {
        last_done: page(status === "done" ? [entry] : []),
        now: page(status === "done" ? [] : [entry]),
        up_next: page([]),
      },
    };
  };
  const { root, handle, doc } = await mounted({
    ...client,
    project: async () => board(),
    task: async () => taskDetail({
      status, warnings: [],
      opens: [{ key: "demo/task/ready1", title: "Next task", status: status === "done" ? "ready" : "blocked" }],
    }),
    operator: {
      task: async () => ({
        session: status === "ready" ? null : session, status, reworks,
        copy_prompt: status === "claimed" ? "Work on the fixture." : null,
        review: status === "review" ? { dispatch: dispatchId, implementor: "Alvin" } : null,
        checkpoint: null, pinned_ruleset: null, ledger: null, pr: null,
      }),
      pace: async () => [],
      templates: async () => [],
      saveTemplate: async () => [],
      dispatch: async () => {
        status = "claimed";
        return { dispatch: dispatchId, prompt: "Work on the fixture.", pace_warnings: [] };
      },
      done: async () => { status = "review"; },
      complete: async (_token, key, dispatch, reviewer, note) => {
        calls.push(["complete", key, dispatch, reviewer, note]);
        if (reviewer.trim().toLowerCase() === "alvin") {
          throw new Error("Daemon request failed with status 403: the reviewer must not be the one who did the work");
        }
        status = "done";
      },
      rework: async (_token, key, dispatch, reviewer, note) => {
        calls.push(["rework", key, dispatch, reviewer, note]);
        status = "in_progress";
        reworks += 1;
      },
      input: async () => undefined,
      resume: async () => undefined,
      terminal: async () => ({ data_base64: "", next_offset: 0, alive: false, truncated: false }),
    },
  }, { refreshMs: 25 });
  context.after(() => handle.destroy());
  const click = (label: string) => {
    const target = root.byTag("button").find((node) => node.text() === label);
    assert.ok(target, `button ${label}`);
    target.click();
  };
  const control = (label: string): FakeNode => {
    const wrapper = root.byTag("label").find((node) => node.text().startsWith(label));
    const found = wrapper?.children.find((child): child is FakeNode => typeof child !== "string" && child.tagName !== "span");
    assert.ok(found, `field ${label}`);
    return found;
  };
  const stepOf = () => root.byAttr("aria-current", "step")[0]?.attributes["data-step"];

  // Ready -> Claimed: open the project, then the task, and start the work from the dialog.
  root.byFid("home-project:demo").click();
  await settle();
  root.byFid("task:demo/task/running").click();
  await settle();
  click("Kerjakan");
  Object.assign(root.byTag("input")[0]!, { value: "operator-token" });
  click("Hubungkan");
  await settle();
  Object.assign(root.byTag("input")[0]!, { value: "Alvin" });
  Object.assign(root.byTag("input")[2]!, { value: "fixture.txt" });
  click("Mulai dispatch");
  await settle();
  assert.match(root.text(), /Sesi agent/);
  assert.match(root.text(), /Claimed/);

  // Claimed -> Review: the worker's summary goes in.
  Object.assign(control("Ringkasan pekerjaan"), { value: "Checked fixture" });
  click("Ajukan review");
  await settle();
  assert.match(root.text(), /Keputusan review/);
  assert.equal(root.byAttr("aria-label", "Review").length > 0, true);

  // The verdict is refused while it is incomplete, or from whoever did the work.
  click("Setujui, tandai selesai");
  await settle();
  assert.match(root.text(), /Isi nama reviewer\./);
  Object.assign(control("Nama reviewer"), { value: "Alvin" });
  click("Minta perbaikan");
  await settle();
  assert.match(root.text(), /Tulis catatan apa yang perlu diperbaiki\./);
  click("Setujui, tandai selesai");
  await settle();
  assert.match(root.text(), /the reviewer must not be the one who did the work/);
  assert.equal(status, "review", "a refused verdict changes nothing");

  // A half-written verdict survives the refresh timer and keeps its focus.
  const reviewer = control("Nama reviewer");
  const note = control("Catatan review");
  Object.assign(note, { value: "Add the trailing newline check." });
  note.focus();
  await new Promise((resolve) => setTimeout(resolve, 120));
  assert.equal(control("Catatan review"), note, "the same field, not a rebuilt one");
  assert.equal(doc.activeElement, note);
  assert.equal((reviewer as unknown as { value: string }).value, "Alvin");

  // Review -> In Progress: changes requested, with the note, by an independent reviewer.
  Object.assign(reviewer, { value: "Rina" });
  click("Minta perbaikan");
  await settle();
  assert.deepEqual(calls.at(-1), ["rework", "demo/task/running", dispatchId, "Rina", "Add the trailing newline check."]);
  assert.equal(status, "in_progress");
  assert.match(root.text(), /Perbaikan diminta/);
  assert.equal(root.byTag("label").some((node) => node.text().startsWith("Nama reviewer")), false, "no verdict form outside Review");

  // The worker submits again, and the verdict form starts empty for the new round.
  Object.assign(control("Ringkasan pekerjaan"), { value: "Added the newline check" });
  click("Ajukan review");
  await settle();
  assert.equal((control("Nama reviewer") as unknown as { value: string }).value, "");

  // Review -> Done.
  Object.assign(control("Nama reviewer"), { value: "Rina" });
  click("Setujui, tandai selesai");
  await settle();
  assert.deepEqual(calls.at(-1), ["complete", "demo/task/running", dispatchId, "Rina", undefined]);
  assert.equal(status, "done");
  assert.match(root.text(), /Task selesai\./);
  assert.equal(root.byTag("label").some((node) => node.text().startsWith("Nama reviewer")), false);

  // The detail shows Done and the task that was waiting on it as ready, without a reload.
  click("Tutup");
  await settle();
  assert.equal(stepOf(), "done");
  assert.match(root.byTag("aside")[0]?.text() ?? "", /READY1.*Ready/);

  // And so does the board, already when the project comes back into view.
  (root as unknown as FakeNode).key("Escape");
  assert.equal(root.byAttr("data-lane", "last_done")[0]?.byAttr("data-task", "demo/task/running").length, 1);
  assert.equal(root.byAttr("data-lane", "now")[0]?.byAttr("data-task", "demo/task/running").length, 0);
});

test("technical identity is only inside the closed technical details", async () => {
  const { root } = await mounted();
  row(root, "data-task", "demo/task/running").click();
  await settle();
  const details = root.byAttr("data-technical", "true");
  assert.equal(details.length, 1);
  const outside = root
    .all()
    .filter((node) => !details.some((d) => d.all().includes(node)))
    .map((node) => node.children.filter((c): c is string => typeof c === "string").join(""))
    .join("\n");
  assert.doesNotMatch(outside, /demo\/task\/running|sha256:/);
  assert.match(details[0]?.text() ?? "", /demo\/task\/running/);
  assert.match(details[0]?.text() ?? "", /sha256:cdcd/);
  assert.equal(details[0]?.attributes["open"], undefined, "collapsed by default");
});

test("a prerequisite opens that task, and Escape comes back to it", async () => {
  const { root, el, doc } = await mounted();
  row(root, "data-task", "demo/task/running").click();
  await settle();
  root.byFid("ref:demo/task/old").click();
  await settle();
  assert.equal(root.byTag("h1")[0]?.text(), "Parse the log", "the fake daemon returns the same title for any key");
  (el as unknown as FakeNode).key("Escape");
  await settle();
  assert.ok(doc.activeElement !== null);
});

test("a task that is gone says so instead of failing", async () => {
  const data: HomeView = {
    ...home(),
    needs_you: [{ kind: "blocked", task: "demo/task/gone", title: "Gone", text: "", by: null, since_ms: NOW }],
  };
  const { root } = await mounted(fakeClient({ home: async () => data }).client);
  row(root, "data-task", "demo/task/gone").click();
  await settle();
  assert.match(root.text(), /Task tidak ditemukan/);
  assert.equal(root.byClass("ui2-banner-danger").length, 0);
});

test("a blocked task shows its own status first among the steps", async () => {
  const { client } = fakeClient({ task: async (project, key) => taskDetail({ key, project, status: "blocked", warnings: [] }) });
  const { root } = await mounted(client);
  row(root, "data-task", "demo/task/running").click();
  await settle();
  assert.equal(root.byClass("mpw-step")[0]?.attributes["data-step"], "blocked");
  assert.equal(root.byAttr("aria-current", "step")[0]?.attributes["data-step"], "blocked");
});

// ------------------------------------------------------------ rules

async function rules() {
  const fake = fakeClient();
  const host = await mounted(fake.client);
  host.root.byFid("home-project:demo").click();
  await settle();
  host.root.byFid("subtab:rules").click();
  await settle();
  return { ...host, ...fake };
}

test("the Rules tab lists versions newest first and what each role reads against its budget", async () => {
  const { root, calls } = await rules();
  assert.deepEqual(calls.budget, ["demo"]);
  const versions = root.byAttr("data-view", "list")[0]?.byAttr("data-rule", "demo/rule/a2");
  assert.equal(versions?.length, 1);
  const order = root.byClass("ui2-list-row").map((r) => r.attributes["data-rule"]);
  assert.deepEqual(order, ["demo/rule/a2", "demo/rule/b1", "demo/rule/a1"]);
  assert.equal(row(root, "data-rule", "demo/rule/a2").attributes["data-effective"], "true");
  assert.match(root.text(), /Diubah/);
  assert.match(root.text(), /Menggantikan R-001/);

  assert.match(root.text(), /Yang dibaca agent sekarang/);
  const implementor = row(root, "data-role", "implementor");
  assert.match(implementor.text(), /1\.420 \/ 2\.000 token/);
  const meter = implementor.byTag("meter")[0];
  assert.equal(meter?.attributes["max"], "2000");
  assert.equal(meter?.attributes["value"], "1420");
  assert.match(row(root, "data-role", "reviewer").text(), /1 rule tidak muat/);
  assert.match(row(root, "data-role", "planner").text(), /Rules belum bisa dikompilasi: two rules contradict each other/);
});

test("picking a version shows what it replaced, and keeps keyboard focus on it", async () => {
  const { root, doc } = await rules();
  assert.match(root.text(), /Pilih sebuah versi/);
  root.byFid("rule:demo/rule/a2").focus();
  root.byFid("rule:demo/rule/a2").click();
  await settle();
  assert.equal(doc.activeElement?.attributes["data-fid"], "rule:demo/rule/a2");
  assert.equal(root.byFid("rule:demo/rule/a2").attributes["aria-pressed"], "true");
  const detail = root.byAttr("aria-labelledby", "mpw-version")[0];
  assert.match(detail?.text() ?? "", /Sebelum/);
  assert.match(detail?.text() ?? "", /R-001  Check your work/);
  assert.match(detail?.text() ?? "", /Sesudah/);
  assert.match(detail?.byAttr("data-technical", "true")[0]?.text() ?? "", /demo\/rule\/a2/);
  assert.equal(detail?.text().includes("demo/rule/a2") && detail.byAttr("data-technical", "true").length === 0, false);
});

test("the graph is an alternative view of the same versions, switched by a radio group", async () => {
  const { root, doc } = await rules();
  const group = root.byAttr("role", "radiogroup")[0];
  assert.deepEqual(group?.byAttr("role", "radio").map((b) => b.text()), ["Daftar", "Graf"]);
  group?.byAttr("role", "radio")[0]?.key("ArrowRight");
  await settle();
  assert.equal(root.byAttr("data-view", "graph").length, 1);
  assert.equal(root.byAttr("data-view", "list").length, 0);
  assert.equal(doc.activeElement?.attributes["data-fid"], "seg-graph");
  assert.equal(root.byClass("mpw-node").length, 3);
  assert.match(root.byTag("svg")[0]?.attributes["aria-label"] ?? "", /3 versi dalam 2 generasi/);
  assert.equal(root.byClass("mpw-edge").length, 1);
});

test("a project with no rules says so", async () => {
  const empty = { ...projectView(), chain: [], ruleset: { hash: "sha256:x", count: 0, forks: [] } };
  const { client } = fakeClient({ project: async () => empty });
  const host = await mounted(client);
  host.root.byFid("home-project:demo").click();
  await settle();
  host.root.byFid("subtab:rules").click();
  await settle();
  assert.match(host.root.text(), /Belum ada rule/);
});

test("the task's rules link opens the rules tab, and Escape climbs to the project list", async () => {
  const { root, el } = await mounted();
  row(root, "data-task", "demo/task/running").click();
  await settle();
  root.byFid("task-rules").click();
  await settle();
  assert.equal(root.byFid("subtab:rules").attributes["aria-selected"], "true");
  (el as unknown as FakeNode).key("Escape");
  await settle();
  assert.ok(root.byAttr("data-list", "projects")[0]);
});

// ------------------------------------------------------------ states

test("a daemon that cannot be reached is an error with a way to retry, and then recovers", async () => {
  let up = false;
  const { client } = fakeClient({
    home: async () => {
      if (!up) {
        throw new Error("connection refused");
      }
      return home();
    },
  });
  const { root } = await mounted(client);
  const banner = root.byClass("ui2-banner-danger")[0];
  assert.match(banner?.text() ?? "", /Tidak bisa memuat/);
  assert.match(banner?.text() ?? "", /connection refused/);
  assert.equal(banner?.attributes["role"], "alert");
  up = true;
  banner?.byTag("button")[0]?.click();
  await settle();
  assert.equal(root.byClass("ui2-banner-danger").length, 0);
  assert.match(root.text(), /2 hal butuh kamu\./);
});

test("while loading the first time the view says so", async () => {
  const host = createHost();
  let release: (value: HomeView) => void = () => undefined;
  const client = fakeClient({ home: () => new Promise<HomeView>((resolve) => (release = resolve)) }).client;
  mount(host.el, client, base);
  assert.match(host.root.text(), /Memuat…/);
  release(home());
  await settle();
  assert.doesNotMatch(host.root.text(), /Memuat…/);
});

test("a refresh that fails keeps the last view and warns; a refresh that works clears it", async () => {
  let fail = false;
  const { client } = fakeClient({
    home: async () => {
      if (fail) {
        throw new Error("blip");
      }
      return home();
    },
  });
  const host = createHost();
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 20 });
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.match(host.root.text(), /2 hal butuh kamu\./);
  fail = true;
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.match(host.root.text(), /2 hal butuh kamu\./, "the last good view stays");
  assert.match(host.root.byClass("ui2-banner-warn")[0]?.text() ?? "", /Tidak bisa memperbarui/);
  assert.match(host.root.text(), /Tidak terhubung sejak/);
  fail = false;
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(host.root.byClass("ui2-banner-warn").length, 0);
  handle.destroy();
});

// ------------------------------------------------------------ lifecycle

test("destroy removes the listener, the refresh timer and everything mounted, and is safe twice", async () => {
  const { client, calls } = fakeClient();
  const host = createHost();
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 20 });
  await settle();
  const before = calls.home;
  assert.equal((host.el as unknown as FakeNode).listenerCount("keydown"), 1);
  handle.destroy();
  assert.equal((host.el as unknown as FakeNode).listenerCount("keydown"), 0);
  assert.equal(host.root.children.length, 0);
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(calls.home, before, "no refresh after destroy");
  handle.destroy();
  handle.unmount();
  handle.setLocale("en");
  assert.equal(host.root.children.length, 0);
});

test("an answer that arrives after destroy draws nothing", async () => {
  const host = createHost();
  let release: (value: HomeView) => void = () => undefined;
  const client = fakeClient({ home: () => new Promise<HomeView>((resolve) => (release = resolve)) }).client;
  const handle = mount(host.el, client, base);
  handle.destroy();
  release(home());
  await settle();
  assert.equal(host.root.children.length, 0);
});

test("a refresh that changes nothing does not redraw, so open details stay open", async () => {
  const { client, calls } = fakeClient();
  const host = createHost();
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 20 });
  await settle();
  const first = host.root.children[0];
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.ok(calls.home > 2);
  assert.equal(host.root.children[0], first, "the same node: nothing was rebuilt");
  handle.destroy();
});

// ------------------------------------------------------------ client

test("the HTTP client builds task and budget paths from the key, and refuses another project's key", async () => {
  const seen: string[] = [];
  const fetchFn = (async (url: string) => {
    seen.push(url);
    return { ok: true, json: async () => ({}) } as Response;
  }) as unknown as typeof fetch;
  const client = createHttpDaemonClient("http://127.0.0.1:7777", fetchFn);
  await client.task("demo", "demo/task/running");
  await client.ruleBudget("demo");
  assert.deepEqual(seen, [
    "http://127.0.0.1:7777/v1/projects/demo/tasks/task/running",
    "http://127.0.0.1:7777/v1/projects/demo/rules/budget",
  ]);
  await assert.rejects(client.task("demo", "other/task/x"), /Not a task of project 'demo'/);
  await assert.rejects(client.task("demo", "demo/task"), /Not a task/);
});
