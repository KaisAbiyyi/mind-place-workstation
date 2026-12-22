// The first page of the desktop app: start the daemon and open the Workstation. The folder
// choices show only when something is wrong or the owner asks for them in the menu.
// It talks only to the app's own commands. The owner credential never comes through here, and
// everything shown is set with textContent / value (no markup is built from any text).
"use strict";

(() => {
  const invoke = window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke;
  const byId = (id) => document.getElementById(id);
  const status = byId("status");
  const form = byId("setup");
  const home = byId("home");
  const evalRoot = byId("eval-root");
  const open = byId("open");

  function say(text, failed) {
    status.textContent = text;
    status.dataset.state = failed ? "error" : "info";
  }

  function showForm() {
    form.hidden = false;
    open.focus();
  }

  async function pick(kind, field) {
    try {
      const chosen = await invoke("choose_folder", { kind });
      if (typeof chosen === "string" && chosen !== "") {
        field.value = chosen;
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
        home: home.value === "" ? null : home.value,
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
    byId("pick-home").addEventListener("click", () => pick("home", home));
    byId("clear-home").addEventListener("click", () => {
      home.value = "";
    });
    byId("pick-eval").addEventListener("click", () => pick("eval_root", evalRoot));
    byId("clear-eval").addEventListener("click", () => {
      evalRoot.value = "";
    });
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void start();
    });

    let state;
    try {
      state = await invoke("app_state");
    } catch (error) {
      say(String(error), true);
      return;
    }
    home.value = state.home || "";
    home.placeholder = state.default_home ? `Bawaan: ${state.default_home}` : "Bawaan";
    evalRoot.value = state.eval_root || "";
    const wantsSetup = new URLSearchParams(window.location.search).has("setup");
    if (state.ready && !wantsSetup) {
      void start();
      return;
    }
    if (state.problem) {
      say(state.problem, true);
    } else {
      say("Pilih lokasi data yang dipakai aplikasi.", false);
    }
    showForm();
  }

  void main();
})();
