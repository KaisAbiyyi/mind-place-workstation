# MPW-WP20 · Mobile companion

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Backlog |
| Prasyarat | [MPW-WP16](MPW-WP16.md) (#16), [MPW-WP19](MPW-WP19.md) (#19), MP-R1-WP08 (repo Mind Place) |
| Membuka | — |
| Resource lock | `mpw-mobile` |
| Environment | Optional |
| Jalur tim | — |
| Issue | #20 |
| Rancangan terkait | [Notifikasi dan mobile (§11)](../design/notifications-and-mobile.md) |

## Scope

- App mobile sebagai klien daemon lewat remote gateway Mind Place; hanya aktif bila desktop menyala.
- Pairing device; aksi terbatas (approve/deny, jawab pertanyaan, CTA yang ditentukan); tanpa shell bebas.

## Acceptance

- [ ] Ditentukan saat WP dibuka.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
