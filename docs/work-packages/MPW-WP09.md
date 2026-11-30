# MPW-WP09 · Interactive PTY sessions, persistence, resume and Orca adapter

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP08](MPW-WP08.md) (#8) |
| Membuka | — |
| Resource lock | `mpw-pty` |
| Environment | Local Windows |
| Jalur tim | Jalur B · daemon, runner, hooks, ledger |
| Issue | #9 |
| Rancangan terkait | [Runner dan sesi agent (§7)](../design/runners-and-sessions.md) |

## Scope

- PTY interaktif (ConPTY), sesi dipegang daemon sehingga bertahan saat UI ditutup.
- Resume (`claude --resume`, `codex resume`).
- Adapter Orca opsional lewat CLI Orca.

## Acceptance

- [ ] Tutup/buka UI tanpa membunuh agent; resume teruji.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
