# MPW-WP08 · Daemon, headless/copy-prompt runners, worktrees, hooks and Stop-gate

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP06](MPW-WP06.md) (#6), [MPW-WP07](MPW-WP07.md) (#7) |
| Membuka | [MPW-WP09](MPW-WP09.md) (#9), [MPW-WP10](MPW-WP10.md) (#10), [MPW-WP12](MPW-WP12.md) (#12), [MPW-WP13](MPW-WP13.md) (#13), [MPW-WP16](MPW-WP16.md) (#16) |
| Resource lock | `mpw-daemon` |
| Environment | Local Windows |
| Jalur tim | Jalur B · daemon, runner, hooks, ledger |
| Issue | #8 |
| Rancangan terkait | [Runner dan sesi agent (§7)](../design/runners-and-sessions.md) |

## Scope

- Daemon lokal dengan API untuk UI/CLI.
- Satu task = satu worktree.
- Runner copy-prompt dan headless (`claude -p`, `codex exec --json`, `agy -p`).
- Endpoint hooks (Claude Code hooks, Codex notify) → status working/waiting/done; endpoint ditulis ke disk.
- Stop-gate memblokir selesai sebelum checklist acceptance terpenuhi.

## Acceptance

- [ ] Satu task end-to-end di Windows dengan Claude Code dan Codex; status muncul dari hooks.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
