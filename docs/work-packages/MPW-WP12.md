# MPW-WP12 · UI v1 actions: task card, CTA dialog, terminal panel, template editor

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP08](MPW-WP08.md) (#8), [MPW-WP21](MPW-WP21.md) (#31) |
| Membuka | — |
| Resource lock | `mpw-ui` |
| Environment | Cloud |
| Jalur tim | Jalur C · UI, notifikasi, mobile |
| Issue | #12 |
| Rancangan terkait | [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

Layout mengikuti layout guide owner ([MANIFEST](../ui/workstation-mockup/MANIFEST.md)): layar Detail task (tombol Kerjakan dan Salin prompt), dialog Kerjakan (`#dispatch`), dan Sesi agent (`#s-session`: thread, percakapan, izin, terminal, panel review). Gaya, primitives, modul konten embedded, dan i18n memakai yang dibangun WP21 (Mind Place UI2). Kemampuan yang backend-nya belum ada tidak dirender.


- Kartu task: checkpoint, rules ter-pin, PR/CI, agent/model, siklus review, token.
- Dialog CTA: runner, agent, model, effort, peringatan pace. Ready → Kerjakan; Claimed/In Progress → Buka sesi; Review → Review.
- Panel terminal ringan; general chat per project.
- Editor template prompt (versi via chain).

## Acceptance

- [ ] Alur Ready → Done untuk satu task lewat UI saja.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
