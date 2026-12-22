/**
 * The small slice of the DOM the UI needs, and a builder over it.
 *
 * Text only ever reaches the page through `textContent` and `append(string)`, never as
 * markup, so text from the project log (titles, notes, questions) cannot inject elements.
 */

export interface DomEvent {
  preventDefault(): void;
  readonly defaultPrevented?: boolean;
  readonly target?: unknown;
  readonly ctrlKey?: boolean;
  readonly metaKey?: boolean;
  readonly shiftKey?: boolean;
  readonly altKey?: boolean;
  /** True while an input method is still composing the text. */
  readonly isComposing?: boolean;
  readonly clipboardData?: { getData(type: string): string } | null;
  readonly button?: number;
  readonly key?: string;
}

export interface DomNode {
  readonly tagName?: string;
  className: string;
  textContent: string | null;
  setAttribute(name: string, value: string): void;
  append(...nodes: unknown[]): void;
  replaceChildren(...nodes: unknown[]): void;
  addEventListener(type: string, listener: (event: DomEvent) => void): void;
  removeEventListener(type: string, listener: (event: DomEvent) => void): void;
  /** Moves keyboard focus here. */
  focus(): void;
  contains?(node: DomNode): boolean;
  querySelectorAll?(selector: string): ArrayLike<DomNode>;
  getClientRects?(): { readonly length: number };
  getBoundingClientRect?(): { readonly width: number; readonly height: number };
  readonly clientWidth?: number;
  scrollTop?: number;
  readonly scrollHeight?: number;
  readonly clientHeight?: number;
  click(): unknown;
  getAttribute(name: string): string | null;
  /** The first descendant matching `[name="value"]`, or `null`. */
  querySelector(selector: string): DomNode | null;
}

export interface DomDocument {
  createElement(tagName: string): DomNode;
  createElementNS(namespace: string, tagName: string): DomNode;
  /** The element that has keyboard focus, if it is one of ours. */
  readonly activeElement?: DomNode | null;
}

/**
 * Remembers where each `data-keep-scroll` element below `parent` is scrolled to, and returns
 * what puts it back after a redraw. Call it before the new content is built: a node that is
 * appended to a new wrapper has left the page, and its position, already. One that was at its
 * end stays at the end.
 */
export function keepScroll(parent: DomNode): () => void {
  const kept = Array.from(parent.querySelectorAll?.("[data-keep-scroll]") ?? [], (node) => ({
    node,
    top: node.scrollTop ?? 0,
    atEnd: (node.scrollHeight ?? 0) - (node.scrollTop ?? 0) - (node.clientHeight ?? 0) < 24,
  }));
  return () => {
    for (const { node, top, atEnd } of kept) {
      if (parent.contains?.(node) === true && node.scrollHeight !== undefined) {
        node.scrollTop = atEnd ? node.scrollHeight : top;
      }
    }
  };
}

/**
 * Minimal DOM element surface needed by `mount(el, client)`.
 * Compatible with standard browser `HTMLElement` and lightweight test hosts.
 */
export interface MountTarget extends DomNode {
  ownerDocument: DomDocument;
}

export type Child = DomNode | string | null | undefined | false;

export interface Props {
  readonly class?: string;
  readonly attrs?: Readonly<Record<string, string | number | undefined>>;
  readonly on?: Readonly<Record<string, (event: DomEvent) => void>>;
}

const SVG_NS = "http://www.w3.org/2000/svg";

export interface Dom {
  h(tag: string, props?: Props, ...children: Child[]): DomNode;
  svg(tag: string, props?: Props, ...children: Child[]): DomNode;
}

export function makeDom(doc: DomDocument): Dom {
  const fill = (node: DomNode, props: Props, children: Child[]): DomNode => {
    if (props.class !== undefined) {
      node.setAttribute("class", props.class);
    }
    for (const [name, value] of Object.entries(props.attrs ?? {})) {
      if (value !== undefined) {
        node.setAttribute(name, String(value));
      }
    }
    for (const [type, listener] of Object.entries(props.on ?? {})) {
      node.addEventListener(type, listener);
    }
    for (const child of children) {
      if (child !== null && child !== undefined && child !== false) {
        node.append(child);
      }
    }
    return node;
  };
  return {
    h: (tag, props = {}, ...children) => fill(doc.createElement(tag), props, children),
    svg: (tag, props = {}, ...children) => fill(doc.createElementNS(SVG_NS, tag), props, children),
  };
}
