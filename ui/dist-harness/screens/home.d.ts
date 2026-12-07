import type { DomNode } from "../dom.ts";
import type { HomeView, ProjectSummary } from "../types.ts";
import { type Env } from "./common.ts";
export declare function projectMeta(env: Env, project: ProjectSummary): string;
export declare function projectRows(env: Env, home: HomeView, prefix: string): DomNode[];
export declare function renderHome(env: Env, home: HomeView): DomNode[];
