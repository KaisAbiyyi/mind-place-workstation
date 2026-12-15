// The first page of the desktop app: pick the project folder once, then open the Workstation.
// It talks only to the app's own commands. The owner credential never comes through here, and
// everything shown is set with textContent / value (no markup is built from any text).
"use strict";

(() => {
  const invoke = window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke;
  const byId = (id) => document.getElementById(id);
  const status = byId("status");
  const form = byId("setup");
  const project = byId("project");
  const evalRoot = byId("eval-root");
  const open = byId("open");

  function say(text, failed) {
    status.textContent = text;
    status.dataset.state = failed ? "error" : "info";
  }

  function showForm() {
    form.hidden = false;
    open.disabled = project.value === "";
    (project.value === "" ? byId("pick-project") : open).focus();
  }

  async function pick(kind, field) {
    try {
      const chosen = await invoke("choose_folder", { kind });
      if (typeof chosen === "string" && chosen !== "") {
        field.value = chosen;
        open.disabled = project.value === "";
      }
    } catch (error) {
      say(String(error), true);
    }
  }

  async function start() {
    form.hidden = true;
    say("Menyalakan daemon lokal…", false);
    try {
      const started = await invoke("start_workstation", {
        project: project.value,
        evalRoot: evalRoot.value === "" ? null : evalRoot.value,
      });
      say("Membuka Workstation…", false);
      window.location.replace(started.url);
    } catch (error) {
      say(String(error), true);
      showForm();
    }
  }

  async function main() {
    if (typeof invoke !== "function") {
      say("Halaman ini hanya berjalan di dalam aplikasi desktop Mind Place Workstation.", true);
      return;
    }
    byId("pick-project").addEventListener("click", () => pick("project", project));
    byId("pick-eval").addEventListener("click", () => pick("eval_root", evalRoot));
    byId("clear-eval").addEventListener("click", () => {
      evalRoot.value = "";
    });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      if (project.value !== "") void start();
    });

    let state;
    try {
      state = await invoke("app_state");
    } catch (error) {
      say(String(error), true);
      return;
    }
    project.value = state.project || "";
    evalRoot.value = state.eval_root || "";
    const wantsSetup = new URLSearchParams(window.location.search).has("setup");
    if (state.ready && !wantsSetup) {
      void start();
      return;
    }
    if (state.problem) {
      say(state.problem, true);
    } else {
      say(wantsSetup ? "Pilih folder proyek yang akan dilayani." : "Pilih folder proyek untuk memulai.", false);
    }
    showForm();
  }

  void main();
})();
