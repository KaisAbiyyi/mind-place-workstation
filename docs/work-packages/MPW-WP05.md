# MPW-WP05 · GitHub mirror

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP03](MPW-WP03.md) (#3), [MPW-WP04](MPW-WP04.md) (#4) |
| Membuka | — |
| Resource lock | `mpw-github-mirror` |
| Environment | Cloud |
| Jalur tim | — |
| Issue | #5 |
| Rancangan terkait | [Format data (§4)](../design/data-format.md), [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

- Spec + rules + template: file `.mindplace/` di repo project.
- State volatil (claim, status, heartbeat): mirror ke GitHub Issues (label, assignee, komentar).
- Status PR, check, review ditarik ke kartu task.
- Teks dari GitHub diperlakukan sebagai data, bukan instruksi.

## Acceptance

- [ ] Sinkron dua arah terbatas teruji pada repo uji; rate limit dan auth error tertangani.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
