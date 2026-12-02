import type { DomDocument, DomEvent, DomNode, DomWindow, MountTarget } from "../src/dom.ts";

type Listener = (event: DomEvent) => void;

/** A small DOM for tests: enough to build, read back and click what the UI renders. */
export class FakeNode implements DomNode {
  readonly tagName: string;
  readonly attributes: Record<string, string> = {};
  children: (FakeNode | string)[] = [];
  private readonly listeners: Record<string, Listener[]> = {};

  constructor(tagName: string) {
    this.tagName = tagName;
  }

  get className(): string {
    return this.attributes["class"] ?? "";
  }

  set className(value: string) {
    this.attributes["class"] = value;
  }

  get textContent(): string | null {
    return this.children.map((child) => (typeof child === "string" ? child : child.textContent ?? "")).join("");
  }

  set textContent(value: string | null) {
    this.children = value === null ? [] : [value];
  }

  setAttribute(name: string, value: string): void {
    this.attributes[name] = value;
  }

  append(...nodes: unknown[]): void {
    for (const node of nodes) {
      this.children.push(node as FakeNode | string);
    }
  }

  replaceChildren(...nodes: unknown[]): void {
    this.children = [];
    this.append(...nodes);
  }

  addEventListener(type: string, listener: Listener): void {
    (this.listeners[type] ??= []).push(listener);
  }

  /** Dispatches a click and reports whether the page's default action was prevented. */
  click(init: Partial<DomEvent> = {}): boolean {
    let prevented = false;
    const event: DomEvent = {
      ...init,
      preventDefault(): void {
        prevented = true;
      },
    };
    for (const listener of this.listeners["click"] ?? []) {
      listener(event);
    }
    return prevented;
  }

  hasListener(type: string): boolean {
    return (this.listeners[type]?.length ?? 0) > 0;
  }

  /** Every descendant element, depth first, this node included. */
  all(): FakeNode[] {
    return [this, ...this.children.flatMap((child) => (typeof child === "string" ? [] : child.all()))];
  }

  find(test: (node: FakeNode) => boolean): FakeNode | undefined {
    return this.all().find(test);
  }

  findAll(test: (node: FakeNode) => boolean): FakeNode[] {
    return this.all().filter(test);
  }

  byAttr(name: string, value: string): FakeNode[] {
    return this.findAll((node) => node.attributes[name] === value);
  }

  byTag(tag: string): FakeNode[] {
    return this.findAll((node) => node.tagName === tag);
  }

  byClass(name: string): FakeNode[] {
    return this.findAll((node) => node.className.split(" ").includes(name));
  }

  text(): string {
    return this.textContent ?? "";
  }
}

export class FakeWindow implements DomWindow {
  readonly location = { hash: "" };
  private readonly listeners: Record<string, (() => void)[]> = {};

  addEventListener(type: string, listener: () => void): void {
    (this.listeners[type] ??= []).push(listener);
  }

  removeEventListener(type: string, listener: () => void): void {
    this.listeners[type] = (this.listeners[type] ?? []).filter((item) => item !== listener);
  }

  /** Changes the hash from outside, as the back button does. */
  navigate(hash: string): void {
    this.location.hash = hash;
    for (const listener of this.listeners["hashchange"] ?? []) {
      listener();
    }
  }

  listenerCount(type: string): number {
    return this.listeners[type]?.length ?? 0;
  }
}

export interface Host {
  readonly el: MountTarget;
  readonly root: FakeNode;
  readonly win: FakeWindow;
}

export function createHost(hash = ""): Host {
  const win = new FakeWindow();
  win.location.hash = hash;
  const doc: DomDocument = {
    createElement: (tag) => new FakeNode(tag),
    createElementNS: (_ns, tag) => new FakeNode(tag),
    defaultView: win,
  };
  const root = new FakeNode("div");
  const el: MountTarget = Object.assign(root, { ownerDocument: doc });
  return { el, root, win };
}

/** Lets pending promises settle. */
export async function settle(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}
