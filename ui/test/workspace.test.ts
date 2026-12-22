import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createHttpDaemonClient, mount, type DaemonClient, type MountOptions, type OperatorClient } from "../src/index.ts";
import type {
  AgentStatus, Candidate, ConnectionsView, InitPlan, InitSurvey, LedgerView, WorkspaceClient, WorkspaceProject, WorkspaceSession,
} from "../src/workspace-types.ts";
import { splitCommand } from "../src/screens/connections.ts";
import { createHost, settle, type FakeNode } from "./fake-dom.ts";
import { chain, fakeClient, home, HOUR, NOW, projectView } from "./fixtures.ts";

const TOKEN = "owner-token-value";

function agent(over: Partial<AgentStatus> = {}): AgentStatus {
  return {
    id: "claude", provider: "claude", kind: "isolated", label: "Claude Code", enabled: true, pending: false, found_as: null, path: "C:/bin/claude.exe", version: "2.5.0", state: "signed_out", auth_method: "none",
    expires_at: null, isolation: "isolated", reason: null, modes: ["ask", "plan", "auto_edit", "auto", "full"], checked_at_ms: NOW, ...over,
  };
}
const agy = (over: Partial<AgentStatus> = {}): AgentStatus =>
  agent({ id: "agy", provider: "agy", kind: "system", label: "Antigravity", path: "C:/bin/agy.exe", version: "1.5.28", isolation: "system", modes: ["ask", "plan", "auto_edit", "full"], ...over });

const folder: WorkspaceProject = {
  id: "01REGISTERED", name: "kebun", state: "registered", topics: [], path: "D:/kebun", added_at_ms: NOW, error: null,
};
const ready: WorkspaceProject = { id: "01READY", name: "Demo folder", state: "ready", topics: ["demo"], path: "D:/demo", added_at_ms: NOW, error: null };

function session(over: Partial<WorkspaceSession> = {}): WorkspaceSession {
  return {
    id: "01SESSION", kind: "session", project: ready.id, project_name: ready.name, provider: "claude", mode: "ask", model: null,
    place: "worktree", task: null, status: "working", started_at_ms: NOW - HOUR, finished_at_ms: null, exit_code: null,
    resumable: false, alive: true, note: null, ...over,
  };
}

const survey: InitSurvey = {
  id: folder.id, git: "none", changes: 0, new_repository: true, inside_repository: false, store: false, store_problem: null,
  identity: { ready: true, name: "Owner" }, files: 3, bytes: 2048, truncated: false, large: [],
  rule_files: [{ path: "AGENTS.md", bytes: 40, sha256: "aa" }], gitignore: "node_modules/\n", gitignore_before: "",
  commit_files: [".gitignore", "AGENTS.md", "catatan.txt"], commit_total: 3, commit_message: "Initialize with Mind Place Workstation",
};
const source = { path: "AGENTS.md", sha256: "aa", start_line: 2, end_line: 3 };
const plan: InitPlan = {
  valid: true, gitignore: "dist/\n", exclude: ["catatan.txt"], exclude_unmatched: [], problems: [],
  rules: [
    { title: "Uji dulu", body: "Jalankan tes.", source, problem: null },
    { title: "Bahasa", body: "Tulis dalam bahasa Indonesia.", source, problem: null },
  ],
};

interface World {
  projects: WorkspaceProject[];
  agents: AgentStatus[];
  candidates: Candidate[];
  skipped: boolean;
  sessions: WorkspaceSession[];
  plan: InitPlan | null;
  ledger: LedgerView;
  connections: ConnectionsView;
  issues: { severity: string; message: string }[];
  alive: boolean;
}

/** A workspace in memory that records every call with its arguments, token first. */
function fakeWorkspace(over: Partial<World> = {}) {
  const world: World = {
    projects: [], agents: [agent(), agy()], candidates: [], skipped: false, sessions: [], plan: null, ledger: { entries: [], pace: [] },
    connections: { skills: [], mcp: [], problems: [] }, issues: [], alive: true, ...over,
  };
  const calls: [string, ...unknown[]][] = [];
  const log = <T>(name: string, answer: (...args: never[]) => T) =>
    async (...args: unknown[]): Promise<T> => {
      calls.push([name, ...args]);
      return answer(...(args as never[]));
    };
  const api = {
    listed: async () => world.projects.map(({ id, name, state, topics }) => ({ id, name, state, topics })),
    projects: log("projects", () => world.projects),
    add: log("add", (_t: string, path: string) => {
      world.projects = [...world.projects, { ...folder, path }];
    }),
    remove: log("remove", (_t: string, id: string) => {
      world.projects = world.projects.filter((item) => item.id !== id);
    }),
    survey: log("survey", (_t: string, _id: string, gitignore?: string) => ({ ...survey, gitignore: gitignore ?? survey.gitignore })),
    startPlan: log("startPlan", () => {
      world.alive = true;
      world.sessions = [session({ id: "01PLAN", kind: "plan", project: folder.id, place: "project" })];
      return { id: "01PLAN" };
    }),
    plan: log("plan", () => world.plan),
    apply: log("apply", () => {
      world.projects = world.projects.map((item) => (item.id === folder.id ? { ...item, state: "ready" as const, topics: ["kebun"] } : item));
    }),
    settings: log("settings", () => ({
      default_mode: "plan" as const, home: "C:/data/mpw", version: "0.1.0", daemon: "C:/app/mpw.exe", setup_skipped: world.skipped,
    })),
    saveSettings: log("saveSettings", () => ({})),
    agents: log("agents", () => world.agents),
    login: log("login", () => ({ id: "01LOGIN" })),
    logout: log("logout", () => ({ id: "01LOGOUT" })),
    refreshAgent: log("refreshAgent", () => undefined),
    detectAccounts: log("detectAccounts", () => world.candidates),
    createAccount: log("createAccount", (_t: string, request: { label?: string }) => {
      const made = agent({ id: "made", label: request.label ?? "Claude B" });
      world.agents = [...world.agents, made];
      return made;
    }),
    skipSetup: log("skipSetup", () => {
      world.skipped = true;
    }),
    enableAccount: log("enableAccount", () => undefined),
    disableAccount: log("disableAccount", () => undefined),
    renameAccount: log("renameAccount", () => undefined),
    sessions: log("sessions", () => world.sessions),
    start: log("start", () => ({ id: "01SESSION" })),
    resume: log("resume", (_t: string, request: { id: string }) => ({ id: request.id })),
    read: async () => ({
      data_base64: Buffer.from("halo dari program").toString("base64"), next_offset: 17, truncated: false, alive: world.alive,
      cols: 80, rows: 24, exit_code: world.alive ? null : 0,
    }),
    send: log("send", () => undefined),
    resize: log("resize", () => undefined),
    close: log("close", () => {
      world.alive = false;
      world.sessions = world.sessions.map((item) => ({ ...item, alive: false, status: "done" }));
    }),
    ledger: log("ledger", () => world.ledger),
    createRule: log("createRule", () => ({ key: "demo/rule/new", saved: true, issues: world.issues })),
    updateRule: log("updateRule", () => ({ key: "demo/rule/next", saved: true, issues: world.issues })),
    connections: log("connections", () => world.connections),
    addMcp: log("addMcp", () => world.connections),
    removeMcp: log("removeMcp", () => world.connections),
  } as unknown as WorkspaceClient;
  const of = (name: string): unknown[][] => calls.filter(([called]) => called === name).map(([, ...args]) => args);
  return { world, api, calls, of };
}

async function open(context: TestContext, fake = fakeWorkspace(), options: MountOptions = {}, client: Partial<DaemonClient> = {}) {
  const host = createHost();
  const handle = mount(host.el, {
    ...fakeClient().client, ...client, operator: { workspace: fake.api } as unknown as OperatorClient,
  }, { now: () => NOW, refreshMs: 0, workspacePollMs: 15, credential: async () => TOKEN, ...options });
  context.after(() => handle.destroy());
  await settle();
  const { root } = host;
  return {
    ...host, handle, fake, ...fake,
    press: async (fid: string) => {
      root.byFid(fid).click();
      await settle(10);
    },
    fill: (fid: string, value: string) => Object.assign(root.byFid(fid), { value }),
    choose: async (fid: string, value: string) => {
      const node = root.byFid(fid);
      Object.assign(node, { value });
      node.dispatch("change");
      await settle();
    },
    tick: async (fid: string, checked: boolean) => {
      const node = root.byFid(fid);
      Object.assign(node, { checked });
      node.dispatch("change");
      await settle();
    },
    later: () => new Promise((resolve) => setTimeout(resolve, 80)),
  };
}

const disabled = (node: FakeNode): boolean => node.attributes["disabled"] !== undefined;

// ------------------------------------------------------------ tabs and token

test("seven tabs in the owner's order, and each one opens without an id anywhere", async (context) => {
  const view = await open(context);
  const tabs = view.root.byAttr("role", "tab").map((tab) => tab.text());
  assert.deepEqual(tabs, ["Beranda", "Proyek", "Sesi agent", "Butuh kamu", "Connections", "Ledger", "Pengaturan"]);
  for (const [tab, title] of [
    ["projects", "Proyek"], ["sessions", "Sesi agent"], ["inbox", "Butuh kamu"], ["connections", "Connections"], ["ledger", "Ledger"], ["settings", "Pengaturan"],
  ]) {
    await view.press(`tab:${tab}`);
    assert.equal(view.root.byFid(`tab:${tab}`).attributes["aria-selected"], "true");
    assert.ok(view.root.byTag("h2").some((node) => node.text() === title), title);
  }
});

test("a read-only client says what the workspace tabs need", async (context) => {
  const host = createHost();
  const handle = mount(host.el, fakeClient().client, { now: () => NOW, refreshMs: 0 });
  context.after(() => handle.destroy());
  await settle();
  for (const tab of ["sessions", "connections", "ledger", "settings"]) {
    host.root.byFid(`tab:${tab}`).click();
    await settle();
    assert.match(host.root.text(), /Butuh klien operator/, tab);
  }
});

test("in a plain browser the token is typed once, used everywhere and never drawn", async (context) => {
  const host = createHost();
  const fake = fakeWorkspace({ projects: [folder] });
  const handle = mount(host.el, { ...fakeClient().client, operator: { workspace: fake.api } as unknown as OperatorClient },
    { now: () => NOW, refreshMs: 0, workspacePollMs: 0 });
  context.after(() => handle.destroy());
  await settle();
  host.root.byFid("tab:projects").click();
  await settle();
  assert.equal(fake.calls.length, 0, "nothing is asked without a token");
  Object.assign(host.root.byFid("gate-token"), { value: TOKEN });
  host.root.byTag("button").find((node) => node.text() === "Hubungkan")!.click();
  await settle();
  assert.match(host.root.text(), /kebun/);
  host.root.byFid("tab:ledger").click();
  await settle();
  assert.equal(host.root.byAttr("type", "password").length, 0);
  assert.ok(fake.calls.every(([, token]) => token === TOKEN));
  assert.equal(host.root.all().some((node) => Object.values(node.attributes).includes(TOKEN)) || host.root.text().includes(TOKEN), false);
});

// ------------------------------------------------------------ setup

test("Home starts with the setup card while no provider is ready, and drops it once one is", async (context) => {
  const view = await open(context);
  const card = view.root.byAttr("data-setup", "true")[0];
  assert.ok(card);
  const content = view.root.byAttr("id", "mpw-main")[0]!;
  assert.ok(content.all().indexOf(card) < content.all().indexOf(content.byAttr("data-lead", "home")[0]!), "it comes first");
  assert.match(card.text(), /Claude Code/);
  assert.match(card.text(), /Antigravity/);
  assert.match(card.text(), /Terisolasi di Mind Place/);
  assert.match(card.text(), /Login sistem, dipakai bersama terminal biasa/);
  view.world.agents = [agent({ state: "ready", auth_method: "claude.ai" }), agy()];
  await view.later();
  assert.equal(view.root.byAttr("data-setup", "true").length, 0);
});

test("a missing program gets the official install hint and no login; an old one says to update", async (context) => {
  const view = await open(context, fakeWorkspace({
    agents: [agent({ state: "missing", path: null, version: null, reason: "not_installed" }), agy({ state: "unknown", reason: "version_has_no_status", version: "1.5.25" })],
  }));
  assert.match(view.root.text(), /code\.claude\.com\/docs/);
  assert.match(view.root.text(), /agy update/);
  assert.ok(disabled(view.root.byFid("login:claude")));
  assert.ok(disabled(view.root.byFid("login:agy")));
});

test("login shows the provider's own terminal; what it says about itself follows", async (context) => {
  const view = await open(context);
  await view.press("login:claude");
  assert.deepEqual(view.of("login"), [[TOKEN, { profile: "claude" }]]);
  assert.match(view.root.byAttr("data-login", "claude")[0]?.text() ?? "", /halo dari program/);
  assert.deepEqual(view.of("send"), [], "nothing is typed for the owner");
  view.world.alive = false;
  view.world.agents = [agent({ state: "ready", auth_method: "claude.ai" }), agy()];
  await view.later();
  assert.match(view.root.text(), /Siap/);
  assert.match(view.root.text(), /claude\.ai/);
});

test("Home redrawing for new data leaves the login terminal scrolled where it was", async (context) => {
  let drawn = 0;
  const view = await open(context, fakeWorkspace(), { refreshMs: 20 }, {
    // Every look brings something new, so the page is drawn again each time.
    home: async () => ({ ...home(), needs_you: home().needs_you.slice(0, ++drawn % 2) }),
  });
  await view.press("login:claude");
  const scroller = view.root.byClass("mpw-term__scroll")[0]!;
  Object.assign(scroller, { scrollTop: 400, scrollHeight: 900, clientHeight: 100 });
  const before = drawn;
  await view.later();
  assert.ok(drawn > before + 1, "the home data was read again");
  assert.equal(view.root.byClass("mpw-term__scroll")[0], scroller);
  assert.equal(scroller.scrollTop, 400);
  // The card redraws itself too, when what a program says about itself changes.
  view.world.agents = [agent({ version: "2.1.346" }), agy()];
  await view.later();
  assert.match(view.root.text(), /2\.1\.346/);
  assert.equal(scroller.scrollTop, 400);
});

test("the planning terminal stays scrolled when the plan arrives", async (context) => {
  const fake = fakeWorkspace({ projects: [folder], agents: [agent({ state: "ready" })] });
  const view = await open(context, fake);
  await view.press("tab:projects");
  await view.press(`init:${folder.id}`);
  await view.press("init-plan");
  const scroller = view.root.byClass("mpw-term__scroll")[0]!;
  Object.assign(scroller, { scrollTop: 120, scrollHeight: 900, clientHeight: 100 });
  fake.world.plan = plan;
  await view.later();
  assert.ok(view.root.byAttr("data-plan-ignore", "true").length + view.root.byAttr("data-commit", "true").length > 0);
  assert.equal(view.root.byClass("mpw-term__scroll")[0], scroller);
  assert.equal(scroller.scrollTop, 120);
});

test("logout asks first, and a system login asks for an explicit yes", async (context) => {
  const view = await open(context, fakeWorkspace({ agents: [agent({ state: "ready" }), agy({ state: "ready" })] }));
  await view.press("tab:settings");
  await view.press("logout:claude");
  assert.match(view.root.text(), /Hanya logout di Mind Place/);
  assert.equal(view.of("logout").length, 0);
  await view.press("logout-no:claude");
  await view.press("logout:agy");
  assert.ok(disabled(view.root.byFid("logout-yes:agy")));
  await view.tick("logout-agree:agy", true);
  await view.press("logout-yes:agy");
  assert.deepEqual(view.of("logout"), [[TOKEN, { profile: "agy", confirm_system: true }]]);
});

test("leaving while a login is still being opened closes its terminal", async (context) => {
  const fake = fakeWorkspace();
  let arrive = (): void => undefined;
  fake.api.login = () => new Promise((resolve) => {
    arrive = () => resolve({ id: "01LATE" });
  });
  const view = await open(context, fake);
  view.root.byFid("login:claude").click();
  await settle();
  await view.press("tab:ledger");
  arrive();
  await settle(10);
  assert.deepEqual(view.of("close"), [[TOKEN, "01LATE"]]);
});

test("a redraw leaves the terminal scrolled where it was", async (context) => {
  const view = await open(context, fakeWorkspace({ projects: [ready], sessions: [session()] }));
  await view.press("tab:sessions");
  await view.press("session:01SESSION");
  const scroller = view.root.byClass("mpw-term__scroll")[0]!;
  const redrawn = async (top: number, status: "working" | "waiting") => {
    Object.assign(scroller, { scrollTop: top, scrollHeight: 500, clientHeight: 100 });
    view.world.sessions = [session({ status })];
    await view.later();
    assert.equal(view.root.byClass("mpw-term__scroll")[0], scroller);
    return scroller.scrollTop;
  };
  assert.equal(await redrawn(120, "waiting"), 120, "reading earlier output");
  assert.equal(await redrawn(400, "working"), 500, "following the end");
});

// ------------------------------------------------------------ accounts

const two = (): AgentStatus[] => [
  agent({ id: "default", label: "Claude A", state: "ready" }),
  agent({ id: "second", label: "Claude B", state: "ready", found_as: ".claude-b" }),
  agy({ state: "ready" }),
];

test("a login that was found is only offered a separate login of its own", async (context) => {
  const view = await open(context, fakeWorkspace({
    agents: [agy({ state: "ready" })],
    candidates: [{ folder: ".claude-b", suggested_label: "Claude B" }],
  }));
  const offer = view.root.byAttr("data-candidate", ".claude-b")[0]!;
  assert.match(offer.text(), /Akun ditemukan di \.claude-b.*Claude B.*Login di terminal tidak berubah/);
  assert.equal(view.of("createAccount").length, 0, "nothing is made before the owner asks");
  await view.press("separate:.claude-b");
  assert.deepEqual(view.of("createAccount"), [[TOKEN, { provider: "claude", label: "Claude B", found_as: ".claude-b" }]]);
  assert.deepEqual(view.of("login"), [[TOKEN, { profile: "made" }]]);
  assert.equal(view.root.byAttr("data-login", "made").length, 1);
  assert.equal(view.root.byAttr("data-candidate", ".claude-b").length, 0);
});

test("found accounts keep the setup open beside a ready Antigravity, until the owner says later", async (context) => {
  const view = await open(context, fakeWorkspace({
    agents: [agy({ state: "ready" })], candidates: [{ folder: ".claude", suggested_label: "Claude A" }],
  }));
  assert.equal(view.root.byAttr("data-setup", "true").length, 1);
  await view.press("setup-later");
  await view.later();
  assert.equal(view.of("skipSetup").length, 1);
  assert.equal(view.root.byAttr("data-setup", "true").length, 0);
  await view.press("tab:settings");
  assert.equal(view.root.byAttr("data-candidate", ".claude").length, 1, "it stays in Settings");
});

test("an account waiting for its first login stays on Home until the owner says later", async (context) => {
  const view = await open(context, fakeWorkspace({
    agents: [agent({ id: "new", pending: true, enabled: false, state: "signed_out", found_as: ".claude" }), agy({ state: "ready" })],
    candidates: [],
  }));
  assert.equal(view.root.byAttr("data-setup", "true").length, 1);
  assert.ok(view.root.byFid("login:new"));
  await view.press("setup-later");
  await view.later();
  assert.equal(view.root.byAttr("data-setup", "true").length, 0);
});

test("Settings names each account; one can be added, renamed, detached and enabled again", async (context) => {
  const view = await open(context, fakeWorkspace({
    agents: [...two(), agent({ id: "old", label: "Lama", enabled: false })],
  }));
  await view.press("tab:settings");
  assert.equal(view.of("detectAccounts").length, 1, "looked for once");
  assert.match(view.root.byAttr("data-account", "second")[0]!.text(), /Claude B.*Ditawarkan dari folder\.claude-b/);
  await view.press("rename:second");
  view.fill("name:second", "Kantor");
  await view.press("rename-save:second");
  assert.deepEqual(view.of("renameAccount"), [[TOKEN, "second", "Kantor"]]);
  await view.press("detach:second");
  assert.deepEqual(view.of("disableAccount"), [[TOKEN, "second"]]);
  assert.match(view.root.byAttr("data-account", "old")[0]!.text(), /Dilepas/);
  await view.press("enable:old");
  assert.deepEqual(view.of("enableAccount"), [[TOKEN, "old"]]);
  await view.press("account-add");
  assert.deepEqual(view.of("createAccount"), [[TOKEN, { provider: "claude" }]]);
});

test("with two accounts Mind Place does not pick; a project brings the one it used last", async (context) => {
  const fake = workingWorld({ agents: two() });
  const view = await open(context, fake);
  await view.press("tab:sessions");
  await view.press("session-new");
  const picked = () => (view.root.byFid("session-account") as FakeNode & { value: string }).value;
  assert.equal(picked(), "");
  assert.ok(disabled(view.root.byFid("session-start")));
  // The mode is filled in before an account is chosen.
  assert.equal((view.root.byFid("session-mode") as FakeNode & { value: string }).value, "plan");
  fake.world.projects = [{ ...ready, last_profile: "second" }];
  fake.world.agents = two().map((item) => (item.id === "second" ? { ...item, state: "signed_out" as const } : item));
  await view.press("session-cancel");
  await view.later();
  await view.press("session-new");
  // The remembered account stays chosen although it is not ready; nothing moves to another one.
  await view.press("tab:ledger");
  await view.press("tab:sessions");
  await view.press("session-new");
  assert.equal(picked(), "second");
  assert.ok(disabled(view.root.byFid("session-start")));
  await view.choose("session-account", "default");
  await view.press("session-start");
  assert.deepEqual(view.of("start"), [[TOKEN, { project: ready.id, provider: "claude", profile: "default", mode: "plan", place: "worktree" }]]);
});

test("a session and the ledger name their account; one that is detached cannot be resumed", async (context) => {
  const spent = { id: "second", label: "Claude B" };
  const entry = {
    id: "01A", project: ready.id, project_name: ready.name, task: "demo/t", free: true, provider: "claude", profile: spent,
    source: "claude", mode: "ask" as const, place: "worktree", started_at_ms: NOW - HOUR, duration_ms: 1000, tokens: null,
    cost_usd: null, running: false,
  };
  const view = await open(context, workingWorld({
    agents: two().map((item) => (item.id === "second" ? { ...item, enabled: false } : item)),
    sessions: [session({ profile: spent, alive: false, resumable: true, status: "done" })],
    ledger: { entries: [entry, { ...entry, id: "01B", profile: null }], pace: [] },
  }));
  await view.press("tab:sessions");
  assert.match(view.root.text(), /Claude B · Demo folder/);
  await view.press("session:01SESSION");
  assert.ok(disabled(view.root.byFid("session-resume")));
  assert.match(view.root.byAttr("data-resume-off", "true")[0]!.text(), /Claude B dilepas atau belum login/);
  await view.press("tab:ledger");
  assert.match(view.root.byAttr("data-entry", "01A")[0]!.text(), /Claude B/);
  assert.match(view.root.byAttr("data-entry", "01B")[0]!.text(), /Akun tidak tercatat/);
});

// ------------------------------------------------------------ projects and initialization

test("a folder is added with the app's picker, shows as not initialized, and can leave the list", async (context) => {
  const view = await open(context, fakeWorkspace(), { desktop: { pickFolder: async () => "D:/kebun" } });
  await view.press("tab:projects");
  assert.equal(view.root.findAll((node) => node.attributes["data-fid"] === "project-path").length, 0, "no path is typed in the app");
  await view.press("project-add");
  assert.deepEqual(view.of("add"), [[TOKEN, "D:/kebun"]]);
  const card = view.root.byAttr("data-workspace-project", folder.id)[0]!;
  assert.match(card.text(), /Belum diinisialisasi/);
  assert.equal(view.root.byFid(`init:${folder.id}`).text(), "Inisialisasi");
  await view.press(`remove:${folder.id}`);
  assert.match(view.root.text(), /Folder dan isinya tidak disentuh/);
  assert.equal(view.of("remove").length, 0);
  await view.press(`remove-yes:${folder.id}`);
  assert.deepEqual(view.of("remove"), [[TOKEN, folder.id]]);
  assert.equal(view.root.byAttr("data-workspace-project", folder.id).length, 0);
});

test("a cancelled picker adds nothing; a browser types the path", async (context) => {
  const cancelled = await open(context, fakeWorkspace(), { desktop: { pickFolder: async () => null } });
  await cancelled.press("tab:projects");
  await cancelled.press("project-add");
  assert.equal(cancelled.of("add").length, 0);
  const typed = await open(context);
  await typed.press("tab:projects");
  typed.fill("project-path", "D:/kebun ");
  await typed.press("project-add");
  assert.deepEqual(typed.of("add"), [[TOKEN, "D:/kebun"]]);
});

test("initialization: survey, a plan in the agent's terminal, one rule edited, one discarded, then one apply", async (context) => {
  const view = await open(context, fakeWorkspace({ projects: [{ ...folder }], agents: [agent({ state: "ready" }), agy()] }));
  await view.press("tab:projects");
  await view.press(`init:${folder.id}`);
  assert.equal(view.doc.activeElement?.text(), "Inisialisasi proyek", "focus moves to the heading");
  assert.match(view.root.text(), /repositori baru akan dibuat/);
  assert.match(view.root.text(), /AGENTS\.md/);
  await view.press("init-plan");
  assert.deepEqual(view.of("startPlan"), [[TOKEN, { id: folder.id, provider: "claude", profile: "claude" }]]);
  assert.match(view.root.byAttr("data-terminal", "true")[0]?.text() ?? "", /halo dari program/);
  assert.ok(disabled(view.root.byFid("init-apply")), "not while the agent still runs");
  view.world.plan = plan;
  await view.later();
  assert.match(view.root.text(), /Dari AGENTS\.md, baris 2–3/);
  await view.press("init-close");
  await view.later();
  view.fill("draft-body:0", "Jalankan semua tes.");
  await view.tick("draft-keep:1", false);
  assert.equal(view.of("apply").length, 0, "nothing is applied before the owner says so");
  await view.press("init-apply");
  assert.deepEqual(view.of("apply"), [[TOKEN, {
    id: folder.id, gitignore: "dist/\n", exclude: ["catatan.txt"], rules: [{ title: "Uji dulu", body: "Jalankan semua tes.", source }],
  }]]);
  await view.later();
  assert.match(view.root.text(), /Proyek siap/);
});

test("what the owner typed in .gitignore stays when the plan arrives, with the plan's beside it", async (context) => {
  const fake = fakeWorkspace({ projects: [folder] });
  const view = await open(context, fake);
  await view.press("tab:projects");
  await view.press(`init:${folder.id}`);
  view.fill("init-gitignore", "rahasia/\n");
  fake.world.plan = plan;
  await view.later();
  const field = () => view.root.byFid("init-gitignore") as unknown as { value: string };
  assert.equal(field().value, "rahasia/\n");
  assert.equal((view.root.byFid("init-gitignore-plan") as unknown as { value: string }).value, "dist/\n");
  await view.press("init-use-plan-ignore");
  assert.equal(field().value, "dist/\n");
  assert.equal(view.root.byAttr("data-plan-ignore", "true").length, 0);
});

test("a cut scan and plan entries that match nothing are said; a folder left out takes its files", async (context) => {
  const fake = fakeWorkspace({
    projects: [folder],
    plan: { ...plan, exclude: ["pribadi/", ".mindplace/"], exclude_unmatched: ["*.log"] },
  });
  const look = fake.api.survey;
  fake.api.survey = async (token, id, gitignore) => ({
    ...(await look(token, id, gitignore)), truncated: true,
    commit_files: [".gitignore", ".mindplace/log/a.jsonl", "pribadi/a.txt", "pribadi/b.txt", "tetap.txt"], commit_total: 5,
  });
  const view = await open(context, fake);
  await view.press("tab:projects");
  await view.press(`init:${folder.id}`);
  assert.match(view.root.text(), /Folder terlalu besar/);
  assert.match(view.root.byAttr("data-unmatched", "true")[0]!.text(), /\*\.log/);
  const commit = view.root.byAttr("data-commit", "true")[0]!.text();
  // The project log goes in whatever the plan says.
  assert.ok(commit.includes("3 file masuk commit") && commit.includes("tetap.txt") && commit.includes(".mindplace/log/a.jsonl"), commit);
  assert.ok(!commit.includes("pribadi/a.txt"), commit);
});

test("an existing repository: the owner's changes are named, and a missing author is asked for", async (context) => {
  const fake = fakeWorkspace({ projects: [{ ...folder }] });
  Object.assign(fake.api, {
    survey: async () => ({
      ...survey, git: "dirty", changes: 4, new_repository: false, gitignore: null, commit_files: [".gitignore"], commit_total: 1,
      identity: { ready: false, name: null },
    }),
  });
  const view = await open(context, fake);
  await view.press("tab:projects");
  await view.press(`init:${folder.id}`);
  assert.match(view.root.text(), /4 perubahan milikmu yang belum di-commit tetap seperti sekarang/);
  assert.match(view.root.text(), /hanya berisi file Mind Place/);
  view.fill("init-name", "Owner");
  view.fill("init-email", "owner@example.test");
  await view.press("init-apply");
  assert.deepEqual(view.of("apply"), [[TOKEN, {
    id: folder.id, exclude: [], rules: [], identity: { name: "Owner", email: "owner@example.test" },
  }]]);
});

// ------------------------------------------------------------ sessions

const workingWorld = (over: Partial<World> = {}) =>
  fakeWorkspace({ projects: [ready, folder], agents: [agent({ state: "ready" }), agy({ state: "ready" })], ...over });

test("a picked account that is detached stays picked, and Start stays off", async (context) => {
  const fake = workingWorld({ agents: two() });
  const view = await open(context, fake);
  await view.press("tab:sessions");
  await view.press("session-new");
  await view.choose("session-account", "second");
  fake.world.agents = two().map((item) => (item.id === "second" ? { ...item, enabled: false } : item));
  const picked = () => (view.root.byFid("session-account") as FakeNode & { value: string }).value;
  // The form stays open while the list of accounts is asked again, and is drawn once more after.
  await view.later();
  assert.equal(picked(), "second");
  await view.choose("session-mode", "ask");
  assert.equal(picked(), "second", "a later redraw does not fill in the one that is left");
  assert.ok(disabled(view.root.byFid("session-start")));
  assert.match(view.root.text(), /Claude B \(dilepas\).*sudah dilepas dari Mind Place/);
});

test("a new session: only ready projects, the default mode, and modes a provider lacks are off with the reason", async (context) => {
  const view = await open(context, workingWorld());
  await view.press("tab:sessions");
  await view.press("session-new");
  assert.deepEqual(view.root.byFid("session-project").byTag("option").map((node) => node.text()), ["Demo folder"]);
  assert.equal((view.root.byFid("session-mode") as FakeNode & { value: string }).value, "plan", "what Settings says");
  await view.choose("session-account", "agy");
  const auto = view.root.byFid("session-mode").byAttr("value", "auto")[0]!;
  assert.ok(disabled(auto));
  assert.match(auto.text(), /tidak didukung versi Antigravity ini/);
  await view.choose("session-mode", "auto_edit");
  view.fill("session-prompt", "Halo");
  await view.press("session-start");
  assert.deepEqual(view.of("start"), [[TOKEN, { project: ready.id, provider: "agy", profile: "agy", mode: "auto_edit", place: "worktree", prompt: "Halo" }]]);
  assert.equal(view.doc.activeElement?.text(), "Sesi agent");
});

test("full access is refused in the project folder and needs a fresh yes in a worktree", async (context) => {
  const view = await open(context, workingWorld());
  await view.press("tab:sessions");
  await view.press("session-new");
  await view.choose("session-mode", "full");
  assert.ok(disabled(view.root.byFid("session-start")));
  await view.tick("session-full", true);
  assert.equal(disabled(view.root.byFid("session-start")), false);
  await view.tick("place:project", true);
  assert.match(view.root.text(), /Full access tidak tersedia di folder proyek/);
  assert.ok(disabled(view.root.byFid("session-start")));
  await view.tick("place:worktree", true);
  await view.press("session-start");
  assert.deepEqual(view.of("start"), [[TOKEN, { project: ready.id, provider: "claude", profile: "claude", mode: "full", place: "worktree", confirm_full_access: true }]]);
});

test("the list shows every session; a full access one keeps its warning, and resuming it asks again", async (context) => {
  const view = await open(context, workingWorld({
    sessions: [session({ mode: "full" }), session({ id: "01OLD", provider: "agy", alive: false, status: "failed", note: "daemon_stopped", finished_at_ms: NOW - HOUR })],
  }));
  await view.press("tab:sessions");
  assert.match(view.root.byAttr("data-list", "sessions-active")[0]?.text() ?? "", /Claude Code · Demo folder.*Full access.*berjalan 1 jam/);
  assert.match(view.root.byAttr("data-list", "sessions-past")[0]?.text() ?? "", /Antigravity.*Terhenti/);
  await view.press("session:01SESSION");
  assert.match(view.root.text(), /berjalan tanpa pertanyaan izin/);
  assert.match(view.root.text(), /halo dari program/);
  view.world.sessions = [session({ mode: "full", resumable: true })];
  await view.press("session-close");
  await view.later();
  assert.deepEqual(view.of("close"), [[TOKEN, "01SESSION"]]);
  assert.ok(disabled(view.root.byFid("session-resume")));
  await view.tick("resume-full", true);
  await view.press("session-resume");
  assert.deepEqual(view.of("resume"), [[TOKEN, { id: "01SESSION", confirm_full_access: true }]]);
});

test("back from a session returns the focus to its row", async (context) => {
  const view = await open(context, workingWorld({ sessions: [session()] }));
  await view.press("tab:sessions");
  await view.press("session:01SESSION");
  await view.press("crumb:0");
  assert.equal(view.doc.activeElement?.attributes["data-fid"], "session:01SESSION");
});

// ------------------------------------------------------------ rules

const withText = (): Partial<DaemonClient> => ({
  project: async () => ({
    ...projectView(),
    chain: chain().map((entry) => ({ ...entry, body: `Isi ${entry.title}`, reason: "Pernah gagal", author: "Human — Owner", source: "ui" })),
  }),
});

async function rulesPage(context: TestContext, fake = workingWorld()) {
  const view = await open(context, fake, {}, withText());
  await view.press("tab:projects");
  await view.press(`projects-row:${ready.id}`);
  await view.press("subtab:rules");
  return view;
}

test("a new rule is checked first, then saved as a new version", async (context) => {
  const view = await rulesPage(context);
  await view.press("rule-new");
  view.fill("rule-title", "Uji");
  view.fill("rule-body", "Jalankan tes.");
  await view.press("rule-save");
  assert.equal(view.of("createRule").length, 0, "a reason is required");
  assert.match(view.root.text(), /Isi judul, isi, dan alasan/);
  view.fill("rule-reason", "Bug kemarin");
  await view.press("rule-save");
  const text = { title: "Uji", body: "Jalankan tes.", reason: "Bug kemarin" };
  assert.deepEqual(view.of("createRule"), [[TOKEN, "demo", { ...text, dry_run: true }], [TOKEN, "demo", text]]);
  assert.match(view.root.text(), /Rule tersimpan sebagai versi ruleset baru/);
});

test("a change shows the contradiction warnings before anything is saved", async (context) => {
  const view = await rulesPage(context, workingWorld({ issues: [{ severity: "warning", message: "says the opposite of R-002" }] }));
  const current = chain().find((entry) => entry.effective)!;
  await view.press(`rule:${current.key}`);
  assert.match(view.root.byFid(`rule:${current.key}`).text(), /versi 2/, "a replacement counts on");
  assert.match(view.root.text(), /Pernah gagal/);
  assert.match(view.root.text(), /Human — Owner/);
  await view.press("rule-change");
  assert.equal((view.root.byFid("rule-body") as FakeNode & { value: string }).value, `Isi ${current.title}`);
  view.fill("rule-body", "Isi baru");
  view.fill("rule-reason", "Lebih jelas");
  await view.press("rule-save");
  assert.equal(view.of("updateRule").length, 1);
  assert.equal((view.of("updateRule")[0]?.[2] as { dry_run?: boolean }).dry_run, true);
  assert.match(view.root.text(), /says the opposite of R-002/);
  await view.press("rule-save");
  assert.deepEqual(view.of("updateRule")[1], [TOKEN, "demo", { key: current.key, title: current.title, body: "Isi baru", reason: "Lebih jelas" }]);
});

// ------------------------------------------------------------ inbox, connections, ledger, settings

test("the inbox filters by project and opens a waiting session", async (context) => {
  const other: WorkspaceProject = { ...ready, id: "01OTHER", name: "Lain", topics: ["other"] };
  const waiting = {
    kind: "session_waiting" as const, task: null, session: "01SESSION", project: "01OTHER", title: "Lain", text: "", by: "claude", since_ms: NOW - HOUR,
  };
  const view = await open(context, workingWorld({ projects: [ready, other], sessions: [session({ project: "01OTHER", status: "waiting" })] }), {}, {
    home: async () => ({ ...home(), needs_you: [...home().needs_you, waiting] }),
  });
  await view.press("tab:inbox");
  const kinds = () => view.root.byAttr("data-list", "inbox")[0]?.byClass("ui2-list-row").map((row) => row.attributes["data-kind"]);
  assert.equal(kinds()?.length, 3);
  await view.choose("inbox-project", "01OTHER");
  assert.deepEqual(kinds(), ["session_waiting"]);
  assert.match(view.root.text(), /Agent menunggu jawaban di terminal.*Lain · Claude Code · menunggu 1 jam/);
  await view.press("needs:01SESSION");
  assert.match(view.root.text(), /halo dari program/);
});

test("a command line is split at spaces outside quotes, wherever the quotes are", () => {
  assert.deepEqual(splitCommand('node server.js --dir="C:\\My Files"'), ["node", "server.js", "--dir=C:\\My Files"]);
  assert.deepEqual(splitCommand('"C:\\Program Files\\node.exe"  -y ""'), ["C:\\Program Files\\node.exe", "-y", ""]);
  assert.deepEqual(splitCommand('a b"c d"e "unfinished part'), ["a", "bc de", "unfinished part"]);
  assert.deepEqual(splitCommand("   "), []);
});

test("MCP secrets are masked whatever arrives; a server can be added and removed", async (context) => {
  const view = await open(context, workingWorld({
    connections: {
      skills: [{ name: "tulis", description: "Menulis rapi", registry: "lokal", commit: null, trusted: true, trust_label: null, tags: [] }],
      mcp: [
        { name: "berkas", command: "npx", args: ["-y", "server"], url: null, env: [{ name: "API_KEY", value: "leak-me" }], headers: [], scope: "project", source: ".mcp.json", editable: true },
        { name: "jauh", command: null, args: [], url: "http://localhost:9", env: [], headers: [{ name: "Authorization", value: "leak-too" }], scope: "profile", source: "claude/default", editable: false },
      ],
      problems: [],
    },
  }));
  await view.press("tab:connections");
  assert.match(view.root.text(), /Menulis rapi/);
  await view.press("subtab:mcp");
  assert.match(view.root.text(), /API_KEY = ••••/);
  assert.match(view.root.text(), /Authorization = ••••/);
  assert.doesNotMatch(view.root.text(), /leak/);
  assert.equal(view.root.findAll((node) => node.attributes["data-fid"] === "mcp-remove:jauh").length, 0, "a profile's server is read only");
  view.fill("mcp-name", "uji");
  view.fill("mcp-target", "node \"C:/my tools/server.js\" --stdio");
  await view.press("mcp-add");
  assert.deepEqual(view.of("addMcp"), [[TOKEN, ready.id, { name: "uji", command: "node", args: ["C:/my tools/server.js", "--stdio"] }]]);
  await view.press("mcp-remove:berkas");
  await view.press("mcp-remove-yes:berkas");
  assert.deepEqual(view.of("removeMcp"), [[TOKEN, ready.id, "berkas"]]);
});

test("the ledger shows the mode of every session, pace warnings, and filters by provider", async (context) => {
  const entry = {
    id: "01A", project: ready.id, project_name: ready.name, task: "session:01A", free: true, provider: "claude", source: "claude", mode: "full" as const,
    place: "worktree", started_at_ms: NOW - HOUR, duration_ms: HOUR / 2, tokens: { input_tokens: 1000, cached_tokens: 0, output_tokens: 234 }, cost_usd: 0.5, running: false,
  };
  const view = await open(context, workingWorld({
    ledger: {
      entries: [entry, { ...entry, id: "01B", provider: "agy", mode: "auto_edit", tokens: null, cost_usd: null, duration_ms: null, running: true }],
      pace: [{ project: ready.id, project_name: ready.name, source: "claude", level: "red", pace: { daily_burn: 40, safe_daily_pace: 10 } }],
    },
  }));
  await view.press("tab:ledger");
  const rows = () => view.root.findAll((node) => node.attributes["data-entry"] !== undefined).map((node) => node.text());
  assert.match(rows()[0] ?? "", /Claude Code.*Sesi bebas.*Full access.*30 mnt.*1\.234/);
  assert.match(rows()[1] ?? "", /Antigravity.*Auto edit.*berjalan/);
  assert.match(view.root.text(), /akan habis sebelum waktunya/);
  await view.choose("ledger-provider", "agy");
  assert.equal(rows().length, 1);
});

test("Settings holds the default mode, the data location, Evaluasi and Tentang", async (context) => {
  let moved = 0;
  const view = await open(context, workingWorld(), {
    desktop: { pickFolder: async () => null, changeHome: async () => { moved += 1; return "E:/mpw"; } },
  });
  await view.press("tab:settings");
  assert.deepEqual(view.root.byClass("mpw-tab--sub").map((node) => node.text()), ["Agent", "Lokasi data", "Evaluasi", "Tentang"]);
  assert.equal(view.root.byFid("default-mode").byAttr("value", "full").length, 0, "full access is never a default");
  await view.choose("default-mode", "auto_edit");
  await view.press("default-mode-save");
  assert.deepEqual(view.of("saveSettings"), [[TOKEN, "auto_edit"]]);
  await view.press("subtab:data");
  assert.match(view.root.text(), /C:\/data\/mpw/);
  await view.press("home-change");
  assert.equal(moved, 1);
  await view.press("subtab:about");
  assert.match(view.root.text(), /0\.1\.0.*C:\/app\/mpw\.exe/);
});

// ------------------------------------------------------------ the client

test("ids go into the path encoded, folders and text only into the body, and reads stay reads", async () => {
  const seen: { method: string; url: string; body: unknown }[] = [];
  const client = createHttpDaemonClient("http://127.0.0.1:7474", async (url, init) => {
    seen.push({ method: init?.method ?? "GET", url: String(url).replace("http://127.0.0.1:7474", ""), body: init?.body === undefined ? null : JSON.parse(String(init.body)) });
    return Response.json({});
  });
  const api = client.operator!.workspace!;
  await api.add(TOKEN, "D:/my folder");
  await api.survey(TOKEN, "01A");
  await api.read(TOKEN, "a/b", 5, 1000);
  await api.updateRule(TOKEN, "demo", { key: "demo/rule/a", body: "x", reason: "y" });
  await api.connections("demo");
  assert.deepEqual(seen, [
    { method: "POST", url: "/v1/operator/workspace/projects/add", body: { path: "D:/my folder" } },
    { method: "POST", url: "/v1/operator/workspace/projects/init/survey", body: { id: "01A" } },
    { method: "GET", url: "/v1/operator/terminal/a%2Fb?offset=5&wait_ms=1000", body: null },
    { method: "POST", url: "/v1/operator/projects/demo/rules/update", body: { key: "demo/rule/a", body: "x", reason: "y" } },
    { method: "GET", url: "/v1/projects/demo/connections", body: null },
  ]);
  assert.ok(seen.every((call) => !call.url.includes(TOKEN)));
});
