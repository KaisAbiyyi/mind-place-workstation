# MPW-WP03 · Store, projection and lane engine

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP02](MPW-WP02.md) (#2) |
| Membuka | [MPW-WP04](MPW-WP04.md) (#4), [MPW-WP05](MPW-WP05.md) (#5), [MPW-WP07](MPW-WP07.md) (#7), [MPW-WP11](MPW-WP11.md) (#11), [MPW-WP18](MPW-WP18.md) (#18) |
| Resource lock | `mpw-store` |
| Environment | Cloud |
| Jalur tim | Jalur A · core, format, compiler |
| Issue | #3 |
| Rancangan terkait | [Rule chain (§5)](../design/rule-chain.md), [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

- Index SQLite yang bisa di-rebuild dari op log; project, task, rule, edge.
- Projeksi effective ruleset (project + task) dengan hash; chain view (DAG supersedes) urut created desc.
- Lane engine dari DAG `depends_on` sesuai aturan board Projects (Now = semua eligible, Up Next = direct successor, Last Done ≤ 5); sort importance lalu tanggal tertua; paging load more.

## Acceptance

- [ ] Rebuild dari log menghasilkan state identik; test lane terhadap contoh board Mind Place.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
