// Mounts the UI against the daemon that served this page.
import { createHttpDaemonClient, mount } from "./index.js";

const target = document.getElementById("app");
if (target === null) {
  throw new Error("missing #app");
}
mount(target, createHttpDaemonClient(window.location.origin));
