# Mind Place Workstation — Tauri 2 Desktop Shell (`app/`)

Thin standalone Tauri 2 shell hosting `ui/` (`mount(el, client)`) while delegating
agent sessions, hooks, PTY, and storage to `mpw-daemon` (`ADR-001`).

- `MPW-WP01`: empty Tauri 2 shell scaffold (`tauri.conf.json`, `capabilities/default.json`, minimal `src-tauri`).
- `MPW-WP11` / `MPW-WP12`: UI mounting and daemon client wiring.
