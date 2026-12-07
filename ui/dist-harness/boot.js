// Mounts the UI against the daemon that served this page, as a page of its own (not embedded in
// a Mind Place shell), so it gets a small header of its own.
import { createHttpDaemonClient, mount } from "./index.js";

const target = document.getElementById("app");
if (target === null) {
  throw new Error("missing #app");
}
mount(target, createHttpDaemonClient(window.location.origin), { embedded: false });
