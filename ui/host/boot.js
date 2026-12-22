// Mounts the UI against the daemon that served this page, as a page of its own (not embedded in
// a Mind Place shell), so it gets a small header of its own.
import { createHttpDaemonClient, mount } from "./index.js";

const target = document.getElementById("app");
if (target === null) {
  throw new Error("missing #app");
}

// Inside the Mind Place Workstation desktop app the app hands over the operator credential, so
// it is never typed and never in the address. In a plain browser there is no such host and the
// operator screens ask for the token as before.
const invoke = window.__TAURI__?.core?.invoke;
const credential = typeof invoke === "function" ? async () => String(await invoke("operator_credential")) : undefined;

// A folder is chosen with the system's own dialog, and only the app can move its data.
const desktop = typeof invoke === "function"
  ? { pickFolder: () => invoke("pick_project_folder"), changeHome: () => invoke("change_home") }
  : undefined;

mount(target, createHttpDaemonClient(window.location.origin), {
  embedded: false,
  ...(credential === undefined ? {} : { credential }),
  ...(desktop === undefined ? {} : { desktop }),
});
