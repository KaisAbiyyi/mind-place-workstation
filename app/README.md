# Mind Place Workstation — Tauri 2 Desktop Shell (`app/`)

A thin Tauri 2 shell: one native Windows app that opens the whole Workstation (Beranda, Proyek,
Aturan, Chat, Terminal and Evaluasi) with no command line (`ADR-001`, `MPW-WP24`). Agent sessions,
hooks, PTY and storage stay in `mpw-daemon`; `ui/` is the content.

## Open it in one step

```powershell
npm --prefix app run launch
```

This builds `ui/`, `mpw-daemon` + `mpw` (release) and the app, then opens the window. Needs Rust 1.90+,
Node 24 and the WebView2 runtime (part of Windows 11). Use `npm --prefix app run dev` for quicker
debug builds, or `node app/scripts/launch.mjs --no-build` to open what is already built.

On first start the app asks for the project folder (the git repository the daemon serves) and,
optionally, the evaluation data folder, with the native folder dialog. The choice is saved in the
app's config folder (`%APPDATA%\com.kaisabiyyi.mindplace.workstation\config.json`; no secrets) and the
next start goes straight in. **Berkas → Ganti folder proyek…** goes back to the picker; **Mulai ulang
daemon** restarts it.

## How it works

1. `app/shell/` (the picker) is the only page the app serves itself. It can call only the app's own
   commands (`capabilities/default.json`).
2. `start_workstation` attaches to the project's running `mpw-daemon` if there is one, otherwise starts
   `mpw-daemon serve --project <dir> --bind 127.0.0.1:0 --ui <ui/dist> [--eval-root <dir>]`. The OS picks
   the port; the daemon refuses anything but loopback. The recorded endpoint (`.mindplace/daemon/endpoint.json`)
   outlives a daemon and its port can later belong to another program, so the app attaches only when
   the project's `daemon.lock` is held by a live process **and** `GET /health` answers `running` with this
   project's own state folder (and `GET /` is an HTML page). Anything else is ignored (stale) or refused
   with a message; the credential is never handed to an unverified listener. An attached daemon keeps the
   `--eval-root` it was started with; the app's evaluation folder choice only applies to a daemon the app
   starts. IPv4 and IPv6 loopback (`127.0.0.1`, `[::1]`) both work.
3. The window then navigates to the daemon's own origin (`http://127.0.0.1:<port>/`), so the UI is
   same-origin with `/v1/operator/*` as the daemon requires (loopback + same origin + owner token). Any
   other navigation is refused by the window (`on_navigation`).
4. The UI (`ui/host/boot.js`) asks the app for the owner credential through `operator_credential`
   (`MountOptions.credential`) and keeps it in the memory of the screen that connects. The command
   answers only the page of the daemon this window is showing (`capabilities/operator-ui.json` plus an
   origin check in the command). The credential is read from the project's own
   `.git/mpw-daemon-owner-token`; it is never in a URL, a log, stdout/stderr or a command line.
5. When the window closes, a daemon the app started is stopped. A Windows **job object**
   (`KILL_ON_JOB_CLOSE`) also ends it and everything it started if the app is killed, so no
   `mpw-daemon` is left behind. A daemon that was already running is only attached to and is never
   stopped.

The project folder must be a git repository root: the daemon writes the owner credential only into a
real `.git` folder.

## Content security

* Picker page and app config: `default-src 'self'`, scripts and styles from `'self'` only, no inline code
  or styles, `connect-src` limited to Tauri IPC (`ipc:`, `http://ipc.localhost`) and loopback.
* The Workstation page is served by the daemon with its own strict policy (`default-src 'self'`,
  `connect-src 'self'`, no external assets). Because `connect-src 'self'` does not allow Tauri's IPC
  fast path, the IPC call falls back to `postMessage`, which that policy does not restrict; nothing is
  loosened for it.
* `#![forbid(unsafe_code)]` in this crate; no `innerHTML` anywhere (the picker uses `textContent` and
  `value`).

## Settings for automation

| Variable | Meaning |
| --- | --- |
| `MPW_APP_PROJECT`, `MPW_APP_EVAL_ROOT` | Folder choices for one run (not saved) |
| `MPW_APP_CONFIG_DIR` | Where `config.json` lives |
| `MPW_DAEMON`, `MPW_UI_DIR` | Explicit `mpw-daemon` program and built `ui/dist` |

Without them the app looks beside itself and in the workspace's `target/` and `ui/dist/`.

## Tests

```powershell
npm --prefix app test            # cargo test --manifest-path app/src-tauri/Cargo.toml
cargo clippy --manifest-path app/src-tauri/Cargo.toml --all-targets -- -D warnings
```

The unit tests cover the config, path and loopback logic and the credential handling. One test starts
the real daemon (when `mpw-daemon` and `ui/dist` are built), checks it answers on loopback, attaches a
second time, and checks the daemon is gone after stop. Cloud CI does not build this crate (it needs
desktop WebView libraries); the Windows verification is a local gate (`Environment: Local Windows`).
