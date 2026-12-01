import assert from "node:assert/strict";
import test from "node:test";
import { createHttpDaemonClient, mount, type DaemonClient, type MountTarget } from "../src/index.ts";

interface FakeNode {
  tagName: string;
  className: string;
  textContent: string | null;
  attributes: Record<string, string>;
  children: FakeNode[];
  setAttribute(name: string, value: string): void;
  append(...nodes: unknown[]): void;
}

function createFakeHost(): { host: MountTarget; nodes: FakeNode[] } {
  const nodes: FakeNode[] = [];
  const createNode = (tagName: string): FakeNode => ({
    tagName,
    className: "",
    textContent: null,
    attributes: {},
    children: [],
    setAttribute(name: string, value: string): void {
      this.attributes[name] = value;
    },
    append(...items: unknown[]): void {
      for (const item of items) {
        this.children.push(item as FakeNode);
      }
    },
  });

  const host: MountTarget = {
    textContent: null,
    replaceChildren(...items: unknown[]): void {
      nodes.length = 0;
      for (const item of items) {
        nodes.push(item as FakeNode);
      }
    },
    ownerDocument: {
      createElement: createNode,
    },
  };

  return { host, nodes };
}

test("mount renders daemon health and cleans up on unmount", async () => {
  const { host, nodes } = createFakeHost();
  const client: DaemonClient = {
    async health() {
      return {
        status: "bootstrap",
        mode: "daemon-first",
        version: "0.1.0",
        cnf_spec_version: "cnf-v1",
        cnf_dialect_version: "mpw-cnf-v1-draft",
      };
    },
  };

  const handle = mount(host, client);
  assert.equal(nodes.length, 1);
  assert.equal(nodes[0]?.attributes["data-mpw-shell"], "bootstrap");

  await new Promise((resolve) => setTimeout(resolve, 0));

  const statusNode = nodes[0]?.children[1];
  assert.equal(statusNode?.attributes["data-mpw-status"], "ready");
  assert.match(statusNode?.textContent ?? "", /daemon-first/);

  handle.unmount();
  assert.equal(nodes.length, 0);
});

test("unmount before health resolution prevents stale DOM mutation", async () => {
  const { host, nodes } = createFakeHost();
  let resolveHealth!: (value: Awaited<ReturnType<DaemonClient["health"]>>) => void;

  const client: DaemonClient = {
    health: () =>
      new Promise((resolve) => {
        resolveHealth = resolve;
      }),
  };

  const handle = mount(host, client);
  const statusNode = nodes[0]?.children[1];
  assert.equal(statusNode?.attributes["data-mpw-status"], "loading");

  handle.unmount();
  assert.equal(nodes.length, 0);

  resolveHealth({
    status: "bootstrap",
    mode: "daemon-first",
    version: "0.1.0",
    cnf_spec_version: "cnf-v1",
    cnf_dialect_version: "mpw-cnf-v1-draft",
  });
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(statusNode?.attributes["data-mpw-status"], "loading");
});

test("createHttpDaemonClient rejects non-loopback hosts, invalid protocols, and credentials", () => {
  assert.throws(
    () => createHttpDaemonClient("http://example.com:7474"),
    /non-loopback/i,
  );
  assert.throws(
    () => createHttpDaemonClient("ws://127.0.0.1:7474"),
    /unsupported daemon URL protocol/i,
  );
  assert.throws(
    () => createHttpDaemonClient("http://user:pass@127.0.0.1:7474"),
    /embedded credentials/i,
  );
  const local = createHttpDaemonClient("http://127.0.0.1:7474");
  assert.equal(typeof local.health, "function");
});
