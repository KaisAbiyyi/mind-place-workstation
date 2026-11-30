# MPW-WP10 · Ledger and pace warnings

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP08](MPW-WP08.md) (#8) |
| Membuka | [MPW-WP14](MPW-WP14.md) (#14), [MPW-WP17](MPW-WP17.md) (#17) |
| Resource lock | `mpw-ledger` |
| Environment | Cloud |
| Jalur tim | Jalur B · daemon, runner, hooks, ledger |
| Issue | #10 |
| Rancangan terkait | [Ledger, limit dan pace (§9)](../design/ledger-and-pace.md) |

## Scope

- Ledger per dispatch: token input/cached/output, biaya perkiraan, turn, durasi, rework, temuan review per clause, first-pass CI, hash konteks.
- Parser transkrip Claude Code, JSON `claude -p`, event `codex exec --json`; agy best-effort.
- Pace per sumber (sisa mingguan ÷ hari ke reset); peringatan saja, override dicatat. Pertimbangkan memakai limit tracker lokal owner.

## Acceptance

- [ ] Angka token ledger cocok dengan sumber untuk sampel sesi.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
