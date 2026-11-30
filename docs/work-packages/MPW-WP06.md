# MPW-WP06 · Agent CLI and worker contract

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP04](MPW-WP04.md) (#4) |
| Membuka | [MPW-WP08](MPW-WP08.md) (#8) |
| Resource lock | `mpw-agent-cli` |
| Environment | Cloud |
| Jalur tim | Jalur B · daemon, runner, hooks, ledger |
| Issue | #6 |
| Rancangan terkait | [Runner dan sesi agent (§7)](../design/runners-and-sessions.md), [Context compiler (§8)](../design/context-compiler.md) |

## Scope

- `mpw task list|claim|checkpoint|done|ask`, `mpw rule show|propose`; output pendek default, `--json` lengkap.
- Worker contract: done tepat sekali dengan task id + dispatch id; pertanyaan lewat `mpw ask`.
- Skill stub tipis (pola Orca) yang mengarahkan agent ke CLI; MCP opsional.

## Acceptance

- [ ] Claude Code dan Codex bisa menyelesaikan task contoh hanya lewat CLI.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
