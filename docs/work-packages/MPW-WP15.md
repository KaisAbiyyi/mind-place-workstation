# MPW-WP15 · Skills manager

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP07](MPW-WP07.md) (#7) |
| Membuka | — |
| Resource lock | `mpw-skills` |
| Environment | Cloud |
| Jalur tim | — |
| Issue | #15 |
| Rancangan terkait | [Context compiler (§8)](../design/context-compiler.md) |

## Scope

- Fetch dari registry gratis; pin commit di `skills.lock`; tampilkan diff sebelum install/update; label trusted.
- Install per project, aktif per task; tulis ke lokasi skill tiap agent.
- Agent rekomendasi skill dengan alasan.

## Acceptance

- [ ] Skill terpasang hanya aktif di worktree task yang memilihnya.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
