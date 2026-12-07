import type { Translator } from "./i18n.ts";
import type { TaskStatus, Warning } from "./types.ts";
/** A length of time as people say it: `5 mnt`, `3 jam`, `2 hr 4 jam`. */
export declare function formatDuration(i18n: Translator, ms: number): string;
/** How long ago something happened. */
export declare function formatAge(i18n: Translator, since: number, now: number): string;
export declare function statusLabel(i18n: Translator, status: TaskStatus): string;
/** The sentence for a running-long signal, and a short word for the tag. */
export declare function describeWarning(i18n: Translator, warning: Warning, status: TaskStatus): {
    readonly tag: string;
    readonly detail: string;
};
/** The project part of a CNF key (`project/kind/slug`). */
export declare function projectOf(key: string): string;
/** The short code people know a task by: the last part of its key. */
export declare function codeOf(key: string): string;
