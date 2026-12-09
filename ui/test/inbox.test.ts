import assert from "node:assert/strict";
import test from "node:test";
import { mount, type HomeView, type MountOptions, type NeedsYouItem, type NotificationStatus } from "../src/index.ts";
import { createHost, settle } from "./fake-dom.ts";
import { fakeClient, home, HOUR, NOW } from "./fixtures.ts";

const item = (kind: NeedsYouItem["kind"], name: string, extra: Partial<NeedsYouItem> = {}): NeedsYouItem => ({
  kind,
  task: `demo/task/${name}`,
  title: `Task ${name}`,
  text: "",
  by: null,
  since_ms: NOW - HOUR,
  ...extra,
});

/** One item of every kind the inbox knows. */
const everything: NeedsYouItem[] = [
  item("question", "ask", { text: "Which folder?", by: "agent-one", since_ms: NOW - 9 * HOUR }),
  item("review", "rev", { text: "finally done", by: "agent-two", since_ms: NOW - 8 * HOUR }),
  item("blocked", "stuck", { text: "needs an owner decision", since_ms: NOW - 7 * HOUR }),
  item("changes_requested", "again", { text: "Add the trailing newline check.", by: "Rina", since_ms: NOW - 4 * HOUR }),
  item("ci_red", "red", { since_ms: NOW - 3 * HOUR }),
  item("lease_expired", "lapsed", { since_ms: NOW - 2 * HOUR }),
];

async function inbox(needs: NeedsYouItem[], notifications?: NotificationStatus, options: MountOptions = {}) {
  const data: HomeView = { ...home(), needs_you: needs, ...(notifications === undefined ? {} : { notifications }) };
  const fake = fakeClient({ home: async () => data });
  const host = createHost();
  const handle = mount(host.el, fake.client, { now: () => NOW, refreshMs: 0, ...options });
  await settle();
  const list = host.root.byAttr("data-list", "needs")[0];
  return { ...host, ...fake, handle, list };
}

const on: NotificationStatus = { active: true, ntfy: true, telegram: false, misconfigured: false };

test("the inbox lists every kind of thing that needs a person, with its tag, its words and how long it has waited", async () => {
  const { list, root } = await inbox(everything, on);
  assert.ok(list);
  const rows = list.byClass("ui2-list-row");
  assert.deepEqual(rows.map((r) => r.attributes["data-kind"]), [
    "question", "review", "blocked", "changes_requested", "ci_red", "lease_expired",
  ]);
  const tags = rows.map((r) => r.byClass("ui2-tag")[0]?.text());
  assert.deepEqual(tags, ["Pertanyaan", "Menunggu review", "Blocked", "Perlu perbaikan", "CI merah", "Lease habis"]);

  const row = (kind: string) => rows.find((r) => r.attributes["data-kind"] === kind)!.text();
  assert.match(row("question"), /Which folder\?/);
  assert.match(row("question"), /ASK · Demo project · agent-one · menunggu 9 jam/);
  assert.match(row("changes_requested"), /Add the trailing newline check\./);
  assert.match(row("changes_requested"), /AGAIN · Demo project · Rina · menunggu 4 jam/);
  // Red checks and a lost lease say in words what happened, under the task's own title.
  assert.match(row("ci_red"), /Task red/);
  assert.match(row("ci_red"), /Check PR merah · RED · Demo project · menunggu 3 jam/);
  assert.match(row("lease_expired"), /Task lapsed/);
  assert.match(row("lease_expired"), /Lease berakhir, task kembali ke Ready · LAPSED/);
  assert.match(root.text(), /6 hal butuh kamu\./);
});

test("the same inbox in English", async () => {
  const { list } = await inbox(everything, on, { locale: "en" });
  const rows = list!.byClass("ui2-list-row");
  assert.deepEqual(rows.map((r) => r.byClass("ui2-tag")[0]?.text()), [
    "Question", "Waiting for review", "Blocked", "Needs changes", "CI red", "Lease expired",
  ]);
  assert.match(rows[4]?.text() ?? "", /The pull request checks are red · RED · Demo project · waiting 3 h/);
  assert.match(rows[5]?.text() ?? "", /The lease ran out and the task went back to Ready/);
});

test("a row opens the task it is about, whatever the kind", async () => {
  const { root, calls, doc } = await inbox(everything, on);
  assert.ok(root.byAttr("data-list", "needs")[0]?.byTag("button").length === 6, "every row is a button, so the keyboard reaches it");
  for (const [kind, name] of [
    ["question", "ask"], ["review", "rev"], ["blocked", "stuck"],
    ["changes_requested", "again"], ["ci_red", "red"], ["lease_expired", "lapsed"],
  ] as const) {
    const key = `demo/task/${name}`;
    root.byFid(`needs:${key}:${kind}`).click();
    await settle();
    assert.equal(calls.task.at(-1), key, kind);
    assert.equal(root.byTag("h1")[0]?.text(), "Parse the log", "the task's own page, with its title");
    assert.equal(doc.activeElement, root.byTag("h1")[0]);
    root.byFid("tab:home").click();
    await settle();
  }
});

test("an empty inbox says what will appear, and still says whether the phone will hear about it", async () => {
  const { root, list } = await inbox([], { active: true, ntfy: true, telegram: true, misconfigured: false });
  assert.equal(list, undefined);
  assert.match(root.text(), /Tidak ada yang menunggu/);
  assert.match(root.text(), /Pertanyaan agent, review, dan task yang terhambat/);
  assert.match(root.text(), /Notifikasi HP aktif: ntfy, Telegram\./);
});

test("phone notifications: on, off, set up wrongly, and a daemon that does not say", async () => {
  const onText = (await inbox(everything, on)).root;
  assert.equal(onText.byAttr("data-notify", "on").length, 1);
  assert.match(onText.text(), /Notifikasi HP aktif: ntfy\./);

  const off = (await inbox(everything, { active: false, ntfy: false, telegram: false, misconfigured: false })).root;
  assert.equal(off.byAttr("data-notify", "off").length, 1);
  assert.match(off.text(), /Notifikasi HP belum aktif/);
  assert.equal(off.byClass("ui2-banner-warn").length, 0);

  const wrong = (await inbox(everything, { active: false, ntfy: false, telegram: false, misconfigured: true })).root;
  assert.equal(wrong.byClass("ui2-banner-warn").length, 1);
  assert.match(wrong.byClass("ui2-banner-warn")[0]?.text() ?? "", /belum lengkap/);
  assert.equal(wrong.byAttr("role", "alert").length >= 1, true);

  const silent = (await inbox(everything)).root;
  assert.doesNotMatch(silent.text(), /Notifikasi HP/);
});

test("the status line names the targets by kind and never shows an address or a secret", async () => {
  const both = (await inbox(everything, { active: true, ntfy: true, telegram: true, misconfigured: false })).root;
  const text = both.text();
  assert.match(text, /ntfy, Telegram/);
  assert.doesNotMatch(text, /https?:|topic|token|chat id|\bMPW_/i);
});

test("the inbox follows a refresh: a new item appears and a settled one goes", async () => {
  let items = [item("question", "ask", { text: "Which folder?" })];
  const fake = fakeClient({ home: async () => ({ ...home(), needs_you: items, notifications: on }) });
  const host = createHost();
  const handle = mount(host.el, fake.client, { now: () => NOW, refreshMs: 20 });
  try {
    await new Promise((resolve) => setTimeout(resolve, 60));
    assert.equal(host.root.byAttr("data-list", "needs")[0]?.byClass("ui2-list-row").length, 1);
    items = [item("ci_red", "red")];
    await new Promise((resolve) => setTimeout(resolve, 80));
    const kinds = host.root.byAttr("data-list", "needs")[0]?.byClass("ui2-list-row").map((r) => r.attributes["data-kind"]);
    assert.deepEqual(kinds, ["ci_red"]);
  } finally {
    handle.destroy();
  }
});
