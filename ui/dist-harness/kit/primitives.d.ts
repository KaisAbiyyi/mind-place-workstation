/**
 * The Mind Place UI2 primitives MPW uses, ported onto the small `Dom` builder so they work in
 * the browser and in the tests' fake DOM alike. The class names are UI2's own (`ui2-*`):
 * inside Mind Place the host stylesheet is the one that applies, and `./primitives.css`
 * (vendored) is what the dev harness uses. Source: `src/ui2/ui-kit/primitives.ts` at the
 * commit named in the CSS headers. Text only ever goes in with `textContent`.
 */
import type { Child, Dom, DomEvent, DomNode } from "../dom.ts";
export type Tone = "default" | "ok" | "warn";
export interface ButtonOptions {
    readonly label: string;
    readonly variant?: "primary" | "secondary" | "ghost";
    readonly size?: "md" | "sm";
    readonly disabled?: boolean;
    readonly busy?: boolean;
    readonly attrs?: Readonly<Record<string, string | number | undefined>>;
    readonly onClick?: (event: DomEvent) => void;
}
export declare function button(dom: Dom, options: ButtonOptions): DomNode;
export declare function tag(dom: Dom, label: string, tone?: Tone, attrs?: Readonly<Record<string, string>>): DomNode;
export interface ListRowOptions {
    readonly title: string;
    readonly meta?: string | undefined;
    readonly tags?: readonly DomNode[];
    /** Makes the row a button that opens something. */
    readonly onClick?: () => void;
    readonly attrs?: Readonly<Record<string, string | number | undefined>>;
}
export declare function listRow(dom: Dom, options: ListRowOptions): DomNode;
export declare function listCard(dom: Dom, rows: readonly DomNode[], attrs?: Readonly<Record<string, string>>): DomNode;
export interface CardOptions {
    readonly title?: string;
    readonly titleId?: string;
    readonly subtitle?: string;
    readonly headerAction?: DomNode;
    readonly level?: "h2" | "h3";
}
export declare function card(dom: Dom, options: CardOptions, ...body: Child[]): DomNode;
export interface SegmentedOptions<T extends string> {
    readonly ariaLabel: string;
    readonly options: readonly {
        readonly value: T;
        readonly label: string;
    }[];
    readonly value: T;
    readonly onChange: (value: T) => void;
}
/** A radio group; arrow keys move and select, as in UI2. */
export declare function segmented<T extends string>(dom: Dom, config: SegmentedOptions<T>): DomNode;
export interface BannerOptions {
    readonly tone?: "neutral" | "warn" | "danger";
    readonly title: string;
    readonly message: string;
    readonly actionLabel?: string;
    readonly onAction?: () => void;
}
export declare function banner(dom: Dom, options: BannerOptions): DomNode;
export interface EmptyStateOptions {
    readonly title: string;
    readonly body: string;
    readonly actionLabel?: string;
    readonly onAction?: () => void;
}
export declare function emptyState(dom: Dom, options: EmptyStateOptions): DomNode;
/** Identifiers live only in here, closed until asked for (UI-PRINCIPLES §4 step 6). */
export declare function technicalDetails(dom: Dom, summary: string, entries: readonly {
    readonly label: string;
    readonly value: string;
}[]): DomNode;
