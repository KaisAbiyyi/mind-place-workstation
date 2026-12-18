// A trusted host (the desktop app) can hand the operator credential to the UI (`credential`
// option), so nobody types it. Without the option nothing changes (the other test files cover
// that); these tests cover what is new.
import assert from "node:assert/strict";
import test from "node:test";
import {
  createHttpDaemonClient,
  mount,
  type DaemonClient,
  type EvalClient,
  type MountOptions,
  type OperatorClient,
} from "../src/index.ts";
import { createHost, settle, type FakeNode } from "./fake-dom.ts";
import { fakeClient, NOW, taskDetail } from "./fixtures.ts";

const base: MountOptions = { now: () => NOW, refreshMs: 0 };
const TOKEN = "0123456789abcdef".repeat(4);

const labelled = (root: FakeNode, label: string): FakeNode | undefined =>
  root.byTag("button").find((node) => node.text() === label);
const passwordFields = (root: FakeNode): number => root.byAttr("type", "password").length;

test("the Evaluasi tab connects at once with the host credential and shows no token field", async (context) => {
  const seen: string[] = [];
  let asked = 0;
  const evalApi = {
    experiments: async (token: string) => {
      seen.push(token);
      return [];
    },
  } as unknown as EvalClient;
  const client: DaemonClient = { ...fakeClient().client, operator: { eval: evalApi } as unknown as OperatorClient };
  const host = createHost();
  const handle = mount(host.el, client, {
    ...base,
    credential: async () => {
      asked += 1;
      return `${TOKEN}\n`;
    },
  });
  context.after(() => handle.destroy());
  await settle();
  host.root.byFid("tab:settings").click();
  host.root.byFid("subtab:eval").click();
  await settle();
  assert.equal(asked, 1);
  assert.deepEqual(seen, [TOKEN], "the credential is trimmed and sent as the token");
  assert.equal(passwordFields(host.root), 0);
  assert.match(host.root.text(), /Hubungkan ulang/);
  assert.doesNotMatch(host.root.text(), /Ganti token/);
  assert.equal(host.root.text().includes(TOKEN), false, "the credential is never drawn");
});

test("a host credential that fails leaves the message and a button to try again", async (context) => {
  let attempts = 0;
  const evalApi = { experiments: async () => [] } as unknown as EvalClient;
  const client: DaemonClient = { ...fakeClient().client, operator: { eval: evalApi } as unknown as OperatorClient };
  const host = createHost();
  const handle = mount(host.el, client, {
    ...base,
    credential: async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("the operator credential is not available here");
      return TOKEN;
    },
  });
  context.after(() => handle.destroy());
  await settle();
  host.root.byFid("tab:settings").click();
  host.root.byFid("subtab:eval").click();
  await settle();
  assert.match(host.root.text(), /not available here/);
  assert.equal(passwordFields(host.root), 0);
  const retry = labelled(host.root, "Hubungkan");
  assert.ok(retry, "the connect button stays");
  retry.click();
  await settle();
  assert.equal(attempts, 2);
  assert.doesNotMatch(host.root.text(), /not available here/);
  assert.match(host.root.text(), /Hubungkan ulang/);
});

test("without the option the Evaluasi tab still asks for the token", async (context) => {
  const evalApi = { experiments: async () => [] } as unknown as EvalClient;
  const client: DaemonClient = { ...fakeClient().client, operator: { eval: evalApi } as unknown as OperatorClient };
  const host = createHost();
  const handle = mount(host.el, client, base);
  context.after(() => handle.destroy());
  await settle();
  host.root.byFid("tab:settings").click();
  host.root.byFid("subtab:eval").click();
  await settle();
  assert.equal(passwordFields(host.root), 1);
});

test("task actions unlock with the host credential: no field, one click to open", async (context) => {
  const { client } = fakeClient();
  const tokens: string[] = [];
  const host = createHost();
  const handle = mount(host.el, {
    ...client,
    task: async () => taskDetail({ status: "ready" }),
    operator: {
      task: async (token: string) => {
        tokens.push(token);
        return { session: null, status: "ready", copy_prompt: null, checkpoint: null, pinned_ruleset: null,
          reworks: 0, ledger: null, pr: null };
      },
      pace: async (token: string) => {
        tokens.push(token);
        return [];
      },
      templates: async (token: string) => {
        tokens.push(token);
        return [];
      },
    } as unknown as OperatorClient,
  }, { ...base, credential: async () => TOKEN });
  context.after(() => handle.destroy());
  await settle();
  host.root.byAttr("data-task", "demo/task/running")[0]!.click();
  await settle();
  labelled(host.root, "Kerjakan")!.click();
  await settle();
  assert.equal(passwordFields(host.root), 0);
  assert.ok(tokens.length >= 2 && tokens.every((token) => token === TOKEN), `tokens: ${tokens.length}`);
  assert.equal(host.root.text().includes(TOKEN), false);
});

test("project chat connects with the host credential without a password field", async (context) => {
  const authorizations: (string | null)[] = [];
  const transport = createHttpDaemonClient("http://127.0.0.1:7474", async (_url, init) => {
    authorizations.push(new Headers(init?.headers).get("authorization"));
    return Response.json(["open_ai"]);
  });
  const host = createHost();
  const handle = mount(host.el, { ...fakeClient().client, operator: { chat: transport.operator!.chat } as unknown as OperatorClient }, {
    ...base,
    credential: async () => TOKEN,
  });
  context.after(() => handle.destroy());
  await settle();
  host.root.byFid("home-project:demo").click();
  await settle();
  assert.equal(passwordFields(host.root), 0);
  labelled(host.root, "Hubungkan")!.click();
  await settle();
  assert.deepEqual(authorizations, [`Bearer ${TOKEN}`]);
});
