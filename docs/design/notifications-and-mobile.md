# Notifikasi dan mobile

Plan §11. Kembali ke [indeks](../README.md).

## Fase 1: push

Push lewat ntfy (self-hostable) atau bot Telegram untuk event Needs You, selesai, review gagal, CI merah, lease habis. Isi minimal (id task + status), tanpa kode.

### Implementasi fase 1 (WP16)

Crate `mpw-notify`, port `Notifier` (`mpw-core::ports`), tipe `mpw-core::notify`, perintah `mpw notify`.

**Target** dibaca dari environment, tidak pernah dari file, supaya token tidak bisa masuk repo:

| Variabel | Isi |
| --- | --- |
| `MPW_NTFY_TOPIC` | topic ntfy. Di `ntfy.sh` publik, topic adalah satu-satunya rahasia: pakai nama yang panjang dan acak, atau server sendiri |
| `MPW_NTFY_SERVER` | default `https://ntfy.sh` |
| `MPW_NTFY_TOKEN` | token topic yang dilindungi, opsional |
| `MPW_TELEGRAM_TOKEN`, `MPW_TELEGRAM_CHAT` | bot dari @BotFather dan chat id atau `@channel`; harus berdua |
| `MPW_TELEGRAM_SERVER` | default `https://api.telegram.org` |

Alamat server harus `https://`; `http://` hanya untuk loopback (server lokal atau uji). Redirect tidak diikuti, jadi rahasia tidak pindah ke host lain. Pesan galat dibersihkan dari token dan topic.

**Event** (tiap event satu pesan per target):

| Event | Pemicu | Kata status |
| --- | --- | --- |
| `needs_you` | worker mengajukan pertanyaan; task masuk Review; task di-block | `question`, `review`, `blocked` |
| `review_failed` | review meminta perubahan (`rework`) | `changes_requested` |
| `done` | task selesai (`complete`) | `done` |
| `lease_expired` | lease habis dan task kembali Ready | `lease_ended` |
| `ci_red` | check PR terbuka dari task yang sedang jalan merah, menurut mirror GitHub (WP05) | `ci_failing` |

**Isi pesan** hanya judul, id task, dan satu frasa: `mpw/task/wp11 waits for review`. `Notification` hanya bisa dibangun dari jenis event, id task yang lolos pemeriksaan bentuk (`project/kind/slug`), dan satu kata status, jadi kode, judul task, isi pertanyaan, ringkasan, dan teks bebas lain tidak bisa ikut terkirim, apa pun yang dipanggil pemakai. Ada tes yang memeriksa itu pada pesan yang benar-benar terkirim.

**Pengiriman** (`mpw notify run`): at-least-once lewat outbox SQLite di `.mindplace/runtime/notify.sqlite3` (diabaikan Git).

- Satu baris per event dan per target, berkunci id event. Event yang dilihat dua kali (restart, check merah yang sama) hanya diantre sekali. Satu target yang gagal tidak menahan yang lain.
- Gagal karena jaringan, 429 atau 5xx: dicoba lagi dengan jeda 30 detik yang menggandakan hingga 1 jam, maksimal 8 percobaan. Penolakan yang tidak akan berubah (400, 401, 403, 404, target yang sudah tidak dikonfigurasi): langsung menyerah. Yang menyerah tetap tersimpan dan tampil di `mpw notify status`.
- **Run pertama mulai dari sekarang:** riwayat log dan check yang sudah merah saat notifier pertama jalan tidak dikirim. `--backfill` mengirim seluruh riwayat.
- Paling banyak 20 pesan terkirim per putaran, supaya badai event tidak membanjiri HP.
- Jika proses mati antara mengirim dan mencatat, pesan itu bisa terkirim dua kali (at-least-once).

**Perintah.** `mpw notify test [--kind <jenis>|all]` mengirim satu pesan uji per jenis ke tiap target; pakai ini untuk memeriksa HP. `mpw notify run [--once] [--backfill] [--interval <detik>]` menunggu dan mengirim. `mpw notify status` menampilkan target, jumlah terkirim, menunggu, menyerah, dan galat terakhir.

**Belum ada.** Notifier berjalan sebagai proses sendiri; belum dipasang di dalam daemon. `lease_expired` baru muncul bila ada yang menyapu lease (daemon, `mpw task list`). `ci_red` hanya untuk task dengan PR yang sudah ditarik mirror, dan belum menghitung "merah beruntun". Tidak ada aksi dari HP (itu fase 2). Inbox Needs You di UI: lihat bagian berikut.

### Inbox Needs You di UI (WP16 bagian 2)

Beranda (`s-home`) menampilkan inbox **Butuh kamu** dari `GET /v1/home` (`needs_you`, yang menunggu paling lama di atas, paling banyak 50). Satu baris per hal yang butuh seseorang, dengan tag, kata-kata, siapa, dan lama menunggu; mengklik baris membuka task-nya.

| `kind` | Tag (ID) | Sumber |
| --- | --- | --- |
| `question` | Pertanyaan | pertanyaan worker yang belum dijawab |
| `review` | Menunggu review | task berstatus Review |
| `blocked` | Blocked | task berstatus Blocked |
| `changes_requested` | Perlu perbaikan | transisi terakhir task adalah `rework` (review meminta perubahan) dan worker belum mengajukan lagi; teks = catatan reviewer |
| `ci_red` | CI merah | PR terbuka dari task yang sedang jalan punya check merah menurut mirror GitHub (tanpa mirror, tidak ada baris ini) |
| `lease_expired` | Lease habis | transisi terakhir task adalah `expire` dan task masih Ready; hilang begitu ada yang mengambilnya lagi |

Jenisnya sama dengan event notifikasi di atas, tetapi inbox adalah **keadaan sekarang** (satu baris hilang ketika sebabnya selesai), sedangkan notifikasi adalah **kejadian** (sekali per event). Pembacaan `ci_red` memakai fungsi yang sama dengan notifier (`mpw_notify::collect::red_ci`).

`/v1/home` juga memuat `notifications: {active, ntfy, telegram, misconfigured}` dari environment daemon, supaya UI bisa berkata apakah HP akan diberi tahu. Isinya hanya ya/tidak: topic, token, chat id, dan alamat server tidak pernah masuk ke respons (ada tes yang mencari rahasia di seluruh JSON). `misconfigured` berarti satu target setengah terisi (token Telegram tanpa chat); UI menampilkannya sebagai peringatan tanpa menyebut nilainya. Perhatikan bahwa yang dilihat adalah environment **daemon**, bukan environment proses `mpw notify run`: kalau keduanya dijalankan dengan environment berbeda, baris status bisa berbeda dari kenyataan pengiriman.

## Fase 2: app mobile

- App mobile sebagai klien daemon lewat hosted tunnel/remote gateway Mind Place setelah integrasi. Hanya jalan bila desktop aktif.
- Aksi dari HP dibatasi (approve/deny, jawab pertanyaan, CTA yang sudah ditentukan), pairing device, tanpa shell bebas.

## Self-host

Self-host ala Supabase (daemon headless di server): ditunda.
