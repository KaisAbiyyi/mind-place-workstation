/**
 * The small slice of the DOM the UI needs, and a builder over it.
 *
 * Text only ever reaches the page through `textContent` and `append(string)`, never as
 * markup, so text from the project log (titles, notes, questions) cannot inject elements.
 */
export interface DomEvent {
    preventDefault(): void;
    readonly ctrlKey?: boolean;
    readonly metaKey?: boolean;
    readonly shiftKey?: boolean;
    readonly button?: number;
    readonly key?: string;
}
export interface DomNode {
    className: string;
    textContent: string | null;
    setAttribute(name: string, value: string): void;
    append(...nodes: unknown[]): void;
    replaceChildren(...nodes: unknown[]): void;
    addEventListener(type: string, listener: (event: DomEvent) => void): void;
    removeEventListener(type: string, listener: (event: DomEvent) => void): void;
    /** Moves keyboard focus here. */
    focus(): void;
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
export interface Dom {
    h(tag: string, props?: Props, ...children: Child[]): DomNode;
    svg(tag: string, props?: Props, ...children: Child[]): DomNode;
}
export declare function makeDom(doc: DomDocument): Dom;
