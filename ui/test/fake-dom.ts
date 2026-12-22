import type { DomDocument, DomEvent, DomNode, MountTarget } from "../src/dom.ts";

type Listener = (event: DomEvent) => void;

/** A small DOM for tests: enough to build, read back, click, type at and focus what the UI renders. */
export class FakeNode implements DomNode {
  readonly tagName: string;
  readonly attributes: Record<string, string> = {};
  children: (FakeNode | string)[] = [];
  scrollTop?: number;
  scrollHeight?: number;
  clientHeight?: number;
  private parent: FakeNode | null = null;
  private readonly listeners: Record<string, Listener[]> = {};
  private readonly doc: FakeDocument;

  constructor(tagName: string, doc: FakeDocument) {
    this.tagName = tagName;
    this.doc = doc;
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
    for (const child of [...this.children]) if (child instanceof FakeNode) child.remove_();
    this.children = value === null ? [] : [value];
  }

  setAttribute(name: string, value: string): void {
    this.attributes[name] = value;
  }

  getAttribute(name: string): string | null {
    return this.attributes[name] ?? null;
  }

  append(...nodes: unknown[]): void {
    for (const node of nodes) {
      // As in a browser, a node lives in one place: appending it takes it from the old one.
      if (node instanceof FakeNode) {
        node.remove_();
        node.parent = this;
      }
      this.children.push(node as FakeNode | string);
    }
  }

  /** Takes the node out of its parent. What leaves the page loses how far it was scrolled. */
  private remove_(): void {
    if (this.parent === null) return;
    this.parent.children = this.parent.children.filter((child) => child !== this);
    this.parent = null;
    for (const part of this.all()) if (part.scrollTop !== undefined) part.scrollTop = 0;
  }

  replaceChildren(...nodes: unknown[]): void {
    const active = this.doc.activeElement;
    if (active && active !== this && this.contains(active)) this.doc.activeElement = null;
    for (const child of [...this.children]) if (child instanceof FakeNode) child.remove_();
    this.children = [];
    this.append(...nodes);
  }

  addEventListener(type: string, listener: Listener): void {
    (this.listeners[type] ??= []).push(listener);
  }

  removeEventListener(type: string, listener: Listener): void {
    this.listeners[type] = (this.listeners[type] ?? []).filter((item) => item !== listener);
  }

  listenerCount(type: string): number {
    return this.listeners[type]?.length ?? 0;
  }

  focus(): void {
    this.doc.activeElement = this;
  }

  contains(node: DomNode): boolean {
    return this.all().some((candidate) => candidate === node);
  }

  /** Dispatches an event and reports whether the page's default action was prevented. */
  dispatch(type: string, init: Partial<DomEvent> = {}): boolean {
    let prevented = false;
    const event: DomEvent = {
      ...init,
      preventDefault(): void {
        prevented = true;
      },
    };
    for (const listener of this.listeners[type] ?? []) {
      listener(event);
    }
    return prevented;
  }

  click(init: Partial<DomEvent> = {}): boolean {
    return this.dispatch("click", init);
  }

  key(key: string): boolean {
    return this.dispatch("keydown", { key });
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

  querySelectorAll(selector: string): FakeNode[] {
    const name = /^\[([a-z-]+)\]$/.exec(selector)?.[1];
    return name === undefined ? [] : this.findAll((node) => node.attributes[name] !== undefined);
  }

  querySelector(selector: string): FakeNode | null {
    const match = /^\[([a-z-]+)="(.*)"\]$/.exec(selector);
    if (match !== null) {
      return this.find((node) => node.attributes[match[1] ?? ""] === match[2]) ?? null;
    }
    return this.find((node) => node.tagName === selector) ?? null;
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

  byFid(id: string): FakeNode {
    const node = this.find((candidate) => candidate.attributes["data-fid"] === id);
    if (node === undefined) {
      throw new Error(`no element with data-fid ${id}`);
    }
    return node;
  }

  text(): string {
    return this.textContent ?? "";
  }
}

export class FakeDocument implements DomDocument {
  activeElement: FakeNode | null = null;
  createElement(tag: string): FakeNode {
    return new FakeNode(tag, this);
  }
  createElementNS(_ns: string, tag: string): FakeNode {
    return new FakeNode(tag, this);
  }
}

export interface Host {
  readonly el: MountTarget;
  readonly root: FakeNode;
  readonly doc: FakeDocument;
}

export function createHost(): Host {
  const doc = new FakeDocument();
  const root = new FakeNode("div", doc);
  const el = Object.assign(root, { ownerDocument: doc }) as unknown as MountTarget;
  return { el, root, doc };
}

/** Lets pending promises settle. */
export async function settle(times = 6): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}
