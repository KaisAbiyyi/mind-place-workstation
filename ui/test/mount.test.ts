import assert from "node:assert/strict";
import test from "node:test";
import {
  createHttpDaemonClient,
  mount,
  parseRoute,
  type DaemonClient,
  type HomeView,
  type LanePage,
} from "../src/index.ts";
import { createHost, settle, type FakeNode } from "./fake-dom.ts";
import { fakeClient, HOUR, home, lanePage, NOW, projectView, task } from "./fixtures.ts";

const options = { now: () => NOW, refreshMs: 0 };

function sectionOf(root: FakeNode, id: string): FakeNode {
  const heading = root.find((node) => node.attributes["id"] === id);
  assert.ok(heading, `section heading ${id}`);
  const section = root.find((node) => node.tagName === "section" && node.attributes["aria-labelledby"] === id);
  assert.ok(section, `section ${id}`);
  return section;
}

async function mounted(hash = "", client: DaemonClient = fakeClient().client) {
  const host = createHost(hash);
  const handle = mount(host.el, client, options);
  await settle();
  return { ...host, handle };
}

// ------------------------------------------------------------------ home

test("home shows what needs you, what is running, what runs long, and the projects", async () => {
  const { root } = await mounted();
  const needs = sectionOf(root, "mpw-needs-you");
  assert.match(needs.text(), /Needs you2/);
  assert.match(needs.text(), /Which folder\?/);
  assert.match(needs.text(), /agent-one · waiting 9 h/);
  assert.deepEqual(
    needs.byTag("li").map((li) => li.attributes["data-kind"]),
    ["question", "review"],
  );

  const active = sectionOf(root, "mpw-in-progress");
  assert.equal(active.byAttr("data-project", "demo").length >= 1, true);
  assert.match(active.text(), /Demo project/);
  assert.match(active.text(), /wrote the parser/);
  assert.match(active.text(), /1 open question/);

  const long = sectionOf(root, "mpw-running-long");
  const warnings = long.findAll((node) => node.attributes["data-warning"] !== undefined);
  assert.deepEqual(
    warnings.map((node) => node.attributes["data-warning"]),
    ["stale_heartbeat", "slow_in_status", "review_loop"],
  );
  assert.match(long.text(), /No sign of life for 10 h/);
  assert.match(long.text(), /Changes requested 3 times/);
  assert.match(long.text(), /usually under 8 h/);

  const projects = sectionOf(root, "mpw-projects");
  assert.match(projects.text(), /Demo project/);
  assert.match(projects.text(), /oldest active task 10 h/);
  assert.match(projects.text(), /3 tasks done in 7 days/);
  assert.match(projects.text(), /nothing active/);
});

test("empty sections say so", async () => {
  const empty: HomeView = {
    ...home(),
    projects: [],
    needs_you: [],
    in_progress: [],
    running_long: [],
  };
  const { client } = fakeClient({ home: async () => empty });
  const { root } = await mounted("", client);
  const text = root.text();
  for (const message of [
    "Nothing is waiting for you.",
    "No task is being worked on.",
    "Nothing is taking longer than usual.",
    "No project has any record yet.",
  ]) {
    assert.ok(text.includes(message), message);
  }
});

test("text from the log is shown as text and never becomes markup", async () => {
  const hostile = '<img src=x onerror="alert(1)"> <script>boom()</script>';
  const data: HomeView = {
    ...home(),
    needs_you: [
      {
        kind: "question",
        task: 'demo/task/"><x',
        title: hostile,
        text: hostile,
        by: hostile,
        since_ms: NOW - HOUR,
      },
    ],
    running_long: [task({ key: "demo/task/x", title: hostile, last_note: hostile })],
  };
  const { client } = fakeClient({ home: async () => data });
  const { root } = await mounted("", client);
  assert.equal(root.byTag("img").length + root.byTag("script").length, 0);
  assert.ok(root.text().includes(hostile));
  // A link to a project whose id is not a plain slug is inert, not a way to run script.
  const links = root.byTag("a").filter((a) => (a.attributes["href"] ?? "").includes('"'));
  assert.ok(links.every((a) => (a.attributes["href"] ?? "").startsWith("#/p/")));
  assert.deepEqual(parseRoute('#/p/"><x'), { name: "home" });
});

// ------------------------------------------------------------------ navigation

test("a project link opens the project page, and the back button returns", async () => {
  const { client, calls } = fakeClient();
  const { root, win } = await mounted("", client);
  const link = sectionOf(root, "mpw-projects").byTag("a")[0];
  assert.ok(link);
  assert.equal(link.attributes["href"], "#/p/demo");
  assert.equal(link.click(), true, "the click is handled in the page");
  await settle();

  assert.equal(win.location.hash, "#/p/demo");
  assert.deepEqual(calls.project, ["demo"]);
  assert.match(root.byTag("h1")[0]?.text() ?? "", /Demo project/);
  assert.match(root.byTag("nav")[0]?.text() ?? "", /Home\/Demo project/);
  assert.equal(root.byAttr("data-lane", "now").length, 1);

  win.navigate("#/");
  await settle();
  assert.equal(calls.home, 2);
  assert.ok(root.find((node) => node.attributes["aria-labelledby"] === "mpw-needs-you"));
  assert.equal(win.listenerCount("hashchange"), 1);
});

test("a modified click is left to the browser", async () => {
  const { root } = await mounted();
  const link = sectionOf(root, "mpw-projects").byTag("a")[0];
  assert.ok(link);
  assert.equal(link.click({ ctrlKey: true }), false);
  assert.equal(link.click({ metaKey: true }), false);
  assert.equal(link.click({ button: 1 }), false);
});

test("opening the page on a project hash loads that project", async () => {
  const { client, calls } = fakeClient();
  const { root } = await mounted("#/p/demo", client);
  assert.deepEqual(calls.project, ["demo"]);
  assert.equal(calls.home, 0);
  assert.equal(root.byAttr("data-lane", "last_done").length, 1);
});

// ------------------------------------------------------------------ project page

test("a project page has three lanes of five, and load more adds five at a time", async () => {
  const { client, calls } = fakeClient();
  const { root } = await mounted("#/p/demo", client);
  const lane = (name: string) => root.byAttr("data-lane", name)[0];
  const now = lane("now");
  assert.ok(now);
  assert.equal(now.byTag("li").length, 5);
  assert.match(now.text(), /Now11/);
  assert.ok(lane("up_next")?.text().includes("Nothing here."));
  assert.equal(lane("last_done")?.byTag("button").length, 0, "no button when everything is shown");

  const button = now.byTag("button")[0];
  assert.ok(button);
  assert.equal(button.text(), "Load more (6 left)");
  button.click();
  await settle();
  assert.deepEqual(calls.lane, [["demo", "now", 0, 10]]);
  const after = lane("now");
  assert.equal(after?.byTag("li").length, 10);
  assert.equal(after?.byTag("button")[0]?.text(), "Load more (1 left)");

  after?.byTag("button")[0]?.click();
  await settle();
  assert.equal(lane("now")?.byTag("li").length, 11);
  assert.equal(lane("now")?.byTag("button").length, 0);
});

test("a failed load more says so and can be tried again", async () => {
  let fail = true;
  const { client } = fakeClient({
    lane: async (_p, lane, offset, limit): Promise<LanePage> => {
      if (fail) {
        throw new Error("daemon went away");
      }
      return lanePage(lane, 11, offset, limit);
    },
  });
  const { root } = await mounted("#/p/demo", client);
  const now = () => root.byAttr("data-lane", "now")[0];
  now()?.byTag("button")[0]?.click();
  await settle();
  assert.match(now()?.text() ?? "", /Could not load more: daemon went away/);
  assert.equal(now()?.byTag("li").length, 5);
  fail = false;
  now()?.byTag("button")[0]?.click();
  await settle();
  assert.equal(now()?.byTag("li").length, 10);
});

test("the rule chain lists the newest first and marks what is in effect", async () => {
  const { root } = await mounted("#/p/demo");
  const rules = root.byTag("li").filter((li) => li.attributes["data-rule"] !== undefined);
  assert.deepEqual(
    rules.map((li) => li.attributes["data-rule"]),
    ["demo/rule/a2", "demo/rule/b1", "demo/rule/a1"],
  );
  assert.deepEqual(
    rules.map((li) => li.attributes["data-effective"]),
    ["true", "true", "false"],
  );
  assert.match(rules[0]?.text() ?? "", /R-001 Check your work, and say how/);
  assert.match(rules[0]?.text() ?? "", /In effect/);
  assert.match(rules[0]?.text() ?? "", /Amend/);
  assert.match(rules[0]?.text() ?? "", /Replaces demo\/rule\/a1/);
  assert.match(rules[2]?.text() ?? "", /Superseded/);
});

test("the chain graph draws one node per rule and one edge per replacement", async () => {
  const { root } = await mounted("#/p/demo");
  const graphButton = root.byAttr("data-mode", "graph")[0];
  assert.ok(graphButton);
  assert.equal(graphButton.attributes["aria-pressed"], "false");
  graphButton.click();
  await settle(1);

  const svg = root.byTag("svg")[0];
  assert.ok(svg);
  assert.equal(svg.attributes["role"], "img");
  assert.match(svg.attributes["aria-label"] ?? "", /3 versions in 2 generations/);
  const nodes = svg.byTag("g");
  assert.equal(nodes.length, 3);
  assert.equal(svg.byTag("path").length, 1);
  assert.ok(nodes.some((node) => node.className.includes("mpw-node--past")));
  assert.equal(root.byAttr("data-mode", "graph")[0]?.attributes["aria-pressed"], "true");
  assert.equal(root.byTag("ol").length, 0, "the list is replaced, not duplicated");

  root.byAttr("data-mode", "list")[0]?.click();
  await settle(1);
  assert.equal(root.byTag("svg").length, 0);
  assert.equal(root.byTag("ol").length, 1);
});

test("a fork and ignored tasks are reported on the project page", async () => {
  const view = {
    ...projectView(),
    ignored: ["demo/task/odd"],
    ruleset: { ...projectView().ruleset, forks: ["demo/rule/a1"] },
  };
  const { client } = fakeClient({ project: async () => view });
  const { root } = await mounted("#/p/demo", client);
  const text = root.text();
  assert.match(text, /Unresolved fork: demo\/rule\/a1/);
  assert.match(text, /1 task without a valid status is not on the board: demo\/task\/odd/);
});

// ------------------------------------------------------------------ errors, refresh, lifecycle

test("a failed load shows the reason and loads again on request", async () => {
  let fail = true;
  const { client } = fakeClient({
    home: async () => {
      if (fail) {
        throw new Error("Daemon request /v1/home failed with status 500");
      }
      return home();
    },
  });
  const { root } = await mounted("", client);
  const alert = root.find((node) => node.attributes["role"] === "alert");
  assert.ok(alert);
  assert.match(alert.text(), /Could not load: Daemon request \/v1\/home failed with status 500/);
  fail = false;
  alert.byTag("button")[0]?.click();
  await settle();
  assert.equal(root.find((node) => node.attributes["role"] === "alert"), undefined);
  assert.ok(root.text().includes("Needs you"));
});

test("an unknown project is reported, not shown empty", async () => {
  const { root } = await mounted("#/p/nope");
  assert.match(root.text(), /Could not load: no project 'nope'/);
});

test("a refresh failure keeps the last view and says the data is old", async () => {
  let fail = false;
  const { client } = fakeClient({
    home: async () => {
      if (fail) {
        throw new Error("gone");
      }
      return home();
    },
  });
  const host = createHost();
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 5 });
  await settle();
  fail = true;
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.ok(host.root.text().includes("Needs you"), "the last data is still shown");
  assert.match(host.root.text(), /Could not refresh: gone/);
  assert.match(host.root.byClass("mpw-status")[0]?.text() ?? "", /Offline since/);
  handle.unmount();
});

test("the open view refreshes on a timer and keeps the extra lane pages", async () => {
  const { client, calls } = fakeClient();
  const host = createHost("#/p/demo");
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 5 });
  await settle();
  host.root.byAttr("data-lane", "now")[0]?.byTag("button")[0]?.click();
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.ok(calls.project.length >= 2, "refreshed");
  assert.equal(host.root.byAttr("data-lane", "now")[0]?.byTag("li").length, 10, "the second page is kept");
  handle.unmount();
});

test("a slow answer for a page the person has left is ignored", async () => {
  let release!: (value: HomeView) => void;
  const { client } = fakeClient({
    home: () => new Promise<HomeView>((resolve) => (release = resolve)),
  });
  const host = createHost();
  mount(host.el, client, options);
  host.win.navigate("#/p/demo");
  await settle();
  assert.ok(host.root.byTag("h1")[0]?.text().includes("Demo project"));
  release(home());
  await settle();
  assert.ok(host.root.byTag("h1")[0]?.text().includes("Demo project"), "still the project page");
  assert.equal(host.root.text().includes("Needs you"), false);
});

test("unmount empties the host, stops the timer and the listener, and ignores late answers", async () => {
  let release!: (value: HomeView) => void;
  let calls = 0;
  const { client } = fakeClient({
    home: () => {
      calls += 1;
      return new Promise<HomeView>((resolve) => (release = resolve));
    },
  });
  const host = createHost();
  const handle = mount(host.el, client, { now: () => NOW, refreshMs: 5 });
  assert.match(host.root.text(), /Loading…/);
  handle.unmount();
  assert.equal(host.root.children.length, 0);
  assert.equal(host.win.listenerCount("hashchange"), 0);
  release(home());
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(host.root.children.length, 0);
  assert.equal(calls, 1, "no refresh after unmount");
  handle.unmount();
});

// ------------------------------------------------------------------ client

test("createHttpDaemonClient rejects non-loopback hosts, invalid protocols, and credentials", () => {
  assert.throws(() => createHttpDaemonClient("http://example.com:7474"), /non-loopback/i);
  assert.throws(() => createHttpDaemonClient("ws://127.0.0.1:7474"), /unsupported daemon URL protocol/i);
  assert.throws(() => createHttpDaemonClient("http://user:pass@127.0.0.1:7474"), /embedded credentials/i);
  const local = createHttpDaemonClient("http://127.0.0.1:7474");
  for (const method of ["health", "home", "project", "lane"] as const) {
    assert.equal(typeof local[method], "function");
  }
});

test("the HTTP client asks the daemon's read API and reports its errors", async () => {
  const urls: string[] = [];
  const answer = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchFn = (async (input: string | URL | Request) => {
    const url = String(input);
    urls.push(url);
    if (url.includes("/missing")) {
      return answer(404, { error: { code: "MPW_INVALID_INPUT", message: "no project 'missing'" } });
    }
    return answer(200, { ok: true });
  }) as typeof fetch;
  const client = createHttpDaemonClient("http://127.0.0.1:7474/", fetchFn);
  await client.health();
  await client.home();
  await client.project("a b/c");
  await client.lane("demo", "up_next", 5.9, 0);
  assert.deepEqual(urls, [
    "http://127.0.0.1:7474/health",
    "http://127.0.0.1:7474/v1/home",
    "http://127.0.0.1:7474/v1/projects/a%20b%2Fc",
    "http://127.0.0.1:7474/v1/projects/demo/lanes/up_next?offset=5&limit=1",
  ]);
  await assert.rejects(client.project("missing"), /status 404: no project 'missing'/);
});
