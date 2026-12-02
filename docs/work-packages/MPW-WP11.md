# MPW-WP11 · UI v1 read: home, project page, rule chain and lanes

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP03](MPW-WP03.md) (#3) |
| Membuka | [MPW-WP21](MPW-WP21.md) (#31) |
| Resource lock | `mpw-ui` |
| Environment | Cloud |
| Jalur tim | Jalur C · UI, notifikasi, mobile |
| Issue | #11 |
| Rancangan terkait | [Rule chain (§5)](../design/rule-chain.md), [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

- Home: list project, inbox Needs You, task yang sedang dikerjakan (group by project), live tracker "kelamaan".
- Project page: rule chain (graph + list, created desc), tiga lane maks 5 + load more.
- Modul `mount(el, client)`; design token Monochrome Knowledge OS.

## Acceptance

- [ ] UI jalan terhadap daemon dan data uji; screenshot di PR.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
