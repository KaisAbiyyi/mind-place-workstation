import type { DomNode } from "../dom.ts";
import type { LaneName, LanePage, ProjectView, TaskItem } from "../types.ts";
import { type Env } from "./common.ts";
/** The state of one lane on the project page. */
export interface LaneState {
    page: LanePage;
    /** How many tasks the person has asked to see. */
    shown: number;
    loading: boolean;
    failed: string | null;
}
export declare const LANE_ORDER: readonly LaneName[];
export declare function taskCard(env: Env, task: TaskItem): DomNode;
export interface LaneHandlers {
    loadMore(lane: LaneName): void;
}
export declare function renderLane(env: Env, lane: LaneName, state: LaneState, handlers: LaneHandlers): DomNode;
export declare function projectIntro(env: Env, project: ProjectView): DomNode[];
export declare function renderBoard(env: Env, project: ProjectView, lanes: Readonly<Record<LaneName, LaneState>>, handlers: LaneHandlers): DomNode[];
