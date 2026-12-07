import { type MountTarget } from "./dom.ts";
import type { DaemonClient, MountHandle, MountOptions } from "./types.ts";
/**
 * Mounts the Mind Place Workstation content into `el`, bound to `client`.
 *
 * It is content for a host shell: by default no sidebar, top bar, search, theme button or
 * destination title is drawn. Two tabs (Home and Projects) lead into a project (Tasks and
 * Rules) and into one task. Where the person is stays in memory; the address never changes.
 * Everything shown is built with text nodes, so text from the project log cannot become
 * markup. `destroy()` removes the listener, the refresh timer and all the DOM.
 */
export declare function mount(el: MountTarget, client: DaemonClient, options?: MountOptions): MountHandle;
