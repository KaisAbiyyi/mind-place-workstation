import type { DomNode } from "../dom.ts";
import type { TaskDetail, TaskStatus } from "../types.ts";
import { type Env } from "./common.ts";
/** The steps a task goes through; a status outside the flow (Blocked, a gate) is shown first. */
export declare function stepsOf(status: TaskStatus | null): readonly TaskStatus[];
/** The text of a task body without its checklist lines, as paragraphs. */
export declare function paragraphs(body: string | null): string[];
export declare function renderTask(env: Env, detail: TaskDetail): DomNode[];
export declare function notFound(env: Env): DomNode;
