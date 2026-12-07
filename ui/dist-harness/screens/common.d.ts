import type { Dom, DomNode } from "../dom.ts";
import { codeOf } from "../format.ts";
import type { Translator } from "../i18n.ts";
import type { TaskItem, TaskStatus } from "../types.ts";
/** Where the person can go from a screen. Each call may name the element that asked, so focus
 * can come back to it. */
export interface Nav {
    openProject(id: string, from?: string): void;
    openTask(key: string, from?: string): void;
    openRules(project: string, from?: string): void;
    /** Goes back one step (the breadcrumb and the Back button both end here). */
    back(): void;
}
export interface Env {
    readonly dom: Dom;
    readonly i18n: Translator;
    readonly now: number;
    readonly nav: Nav;
    /** Names a project for display; falls back to its id. */
    projectName(id: string): string;
}
/** A page heading the app moves focus to after navigating. */
export declare function heading(env: Env, level: "h1" | "h2", id: string, text: string, className?: string): DomNode;
/** `data-fid` marks an element focus can be restored to after a redraw or a Back. */
export declare function fid(key: string): Readonly<Record<string, string>>;
export declare function warningTags(env: Env, task: Pick<TaskItem, "status" | "warnings">): DomNode[];
export declare function statusTag(env: Env, status: TaskStatus): DomNode;
/** The facts that matter for a task's status, as one quiet line. */
export declare function taskFacts(env: Env, task: TaskItem): string;
export { codeOf };
