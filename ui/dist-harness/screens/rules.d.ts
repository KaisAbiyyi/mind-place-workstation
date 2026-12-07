import type { DomNode } from "../dom.ts";
import type { ChainEntry, ProjectView, RuleBudget } from "../types.ts";
import { type Env } from "./common.ts";
export type ChainMode = "list" | "graph";
export interface RulesState {
    mode: ChainMode;
    selected: string | null;
}
export declare function entryLabel(entry: ChainEntry): string;
/** The clause people know a rule version by, from its key, using the chain it is in. */
export declare function labelOf(chain: readonly ChainEntry[], key: string): string;
/** The newest rule in effect: what the project page says changed last. */
export declare function chainSummary(chain: readonly ChainEntry[]): {
    label: string;
    title: string;
} | null;
export interface RulesHandlers {
    setMode(mode: ChainMode): void;
    select(key: string): void;
}
interface Placed {
    readonly entry: ChainEntry;
    readonly column: number;
    readonly row: number;
}
/**
 * Columns are generations: a rule with nothing older sits in the first, a rule that
 * replaces others sits one column after the latest of them. Rows keep clauses together.
 */
export declare function layoutChain(chain: readonly ChainEntry[]): Placed[];
export declare function rulesIntro(env: Env, project: ProjectView): DomNode[];
export declare function renderRules(env: Env, project: ProjectView, state: RulesState, budget: {
    value: RuleBudget | null;
    failed: string | null;
}, handlers: RulesHandlers): DomNode[];
export {};
