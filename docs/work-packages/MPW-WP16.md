# MPW-WP16 · Notifications and Needs You inbox

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP08](MPW-WP08.md) (#8) |
| Membuka | [MPW-WP20](MPW-WP20.md) (#20) |
| Resource lock | `mpw-notify` |
| Environment | Cloud |
| Jalur tim | Jalur C · UI, notifikasi, mobile |
| Issue | #16 |
| Rancangan terkait | [Notifikasi dan mobile (§11)](../design/notifications-and-mobile.md) |

## Scope

- Port `Notifier`; adapter ntfy dan bot Telegram.
- Event: Needs You, selesai, review gagal, CI merah, lease habis. Payload minimal tanpa kode.
- Inbox Needs You di UI.

## Acceptance

- [ ] Notifikasi sampai ke HP untuk tiap event pada uji lokal.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
