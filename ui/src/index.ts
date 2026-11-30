import type { DaemonClient, DaemonHealth, MountHandle } from "./types.ts";

export { createHttpDaemonClient } from "./client.ts";
export type { DaemonClient, DaemonHealth, MountHandle } from "./types.ts";

/**
 * Minimal DOM element surface needed by `mount(el, client)`.
 * Compatible with standard browser `HTMLElement` and lightweight test hosts.
 */
export interface MountTarget {
  textContent: string | null;
  replaceChildren(...nodes: unknown[]): void;
  ownerDocument: {
    createElement(tagName: string): {
      className: string;
      textContent: string | null;
      setAttribute(name: string, value: string): void;
      append(...nodes: unknown[]): void;
    };
  };
}

/**
 * Mounts the Mind Place Workstation UI shell into `el` bound to `client`.
 *
 * WP01 renders a minimal monochrome status placeholder while WP11/WP12
 * implement the full project, lane, rule-chain, and task views.
 */
export function mount(el: MountTarget, client: DaemonClient): MountHandle {
  let disposed = false;
  const doc = el.ownerDocument;

  const root = doc.createElement("section");
  root.className = "mpw-shell";
  root.setAttribute("data-mpw-shell", "bootstrap");

  const heading = doc.createElement("h1");
  heading.textContent = "Mind Place Workstation";

  const statusLine = doc.createElement("p");
  statusLine.setAttribute("data-mpw-status", "loading");
  statusLine.textContent = "Connecting to workstation daemon…";

  root.append(heading, statusLine);
  el.replaceChildren(root);

  void client.health().then(
    (health: DaemonHealth) => {
      if (disposed) {
        return;
      }
      statusLine.setAttribute("data-mpw-status", "ready");
      statusLine.textContent = `Workstation ready (${health.mode} · ${health.version})`;
    },
    (err: unknown) => {
      if (disposed) {
        return;
      }
      const message = err instanceof Error ? err.message : String(err);
      statusLine.setAttribute("data-mpw-status", "error");
      statusLine.textContent = `Daemon unavailable: ${message}`;
    },
  );

  return {
    unmount(): void {
      if (disposed) {
        return;
      }
      disposed = true;
      el.replaceChildren();
    },
  };
}
