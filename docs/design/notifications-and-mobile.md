# Notifikasi dan mobile

Plan §11. Kembali ke [indeks](../README.md).

## Fase 1: push

Push lewat ntfy (self-hostable) atau bot Telegram untuk event Needs You, selesai, review gagal, CI merah, lease habis. Isi minimal (id task + status), tanpa kode.

## Fase 2: app mobile

- App mobile sebagai klien daemon lewat hosted tunnel/remote gateway Mind Place setelah integrasi. Hanya jalan bila desktop aktif.
- Aksi dari HP dibatasi (approve/deny, jawab pertanyaan, CTA yang sudah ditentukan), pairing device, tanpa shell bebas.

## Self-host

Self-host ala Supabase (daemon headless di server): ditunda.
