# Task dan board

Plan §6. Kembali ke [indeks](../README.md).

## Status

`Ready → Claimed → In Progress → Review → Done`, plus `Blocked`.

- **Claimed** = assigned + lease diambil, sesi belum jalan.
- **In Progress** = hook melapor working.

## Lane

Lane dihitung dari DAG mengikuti aturan board Projects:

- **Now** = semua task eligible,
- **Up Next** = direct successor,
- **Last Done** ≤ 5.

Tampilan maksimal 5 per lane, urut importance dari planner lalu tanggal tertua, dengan tombol *load more*.

Aturan yang diterapkan lane engine (`mpw-core::lanes`, WP03):

- **Now:** task bukan `done`/`backlog` yang semua prasyaratnya `done`. Task `blocked` yang prasyaratnya sudah selesai dihitung siap.
- **Up Next:** hanya task `blocked` yang menjadi direct successor minimal satu task di Now, dan prasyarat lainnya sudah `done` atau di Now.
- **Last Done:** paling banyak 5 task paling baru selesai (`completed`).
- Prasyarat yang tidak ada (retired) tidak memblokir. Now dan Up Next memakai paging `offset` + `limit` (default 5).

## Claim

Claim atomik: lease + heartbeat + fencing token (dispatch id). Lease habis → task kembali Ready, reclaim tercatat.

### Mesin status dan claim (WP04)

Diterapkan `mpw-core::status` dan `mpw-core::claims::ClaimStore`.

Transisi yang sah; selain ini ditolak (`MPW_ILLEGAL_TRANSITION`):

| Transisi | Dari | Ke |
| --- | --- | --- |
| `claim` | Ready | Claimed |
| `start` | Claimed | In Progress |
| `submit_for_review` | In Progress | Review |
| `rework` | Review | In Progress |
| `complete` | Review | Done |
| `release`, `expire` | Claimed, In Progress | Ready |
| `block` | Ready, Claimed, In Progress, Review | Blocked |
| `unblock` | Blocked | Ready |

- **State volatil** ada di `.mindplace/runtime/claims.sqlite3` (diabaikan Git), tidak pernah ditulis ke op log. File ini terpisah dari index, jadi menghapus atau rebuild index tidak menghilangkan claim. Semua sesi satu project harus memakai root yang sama (checkout utama, bukan worktree task).
- **Atomik:** tiap tulis memakai transaksi `BEGIN IMMEDIATE`; satu task paling banyak punya satu dispatch terbuka.
- **Fencing:** tiap claim membuat dispatch dengan id acak dan nomor `fence` yang selalu naik. Laporan atas nama worker menyebut dispatch id; dispatch yang bukan dispatch terkini ditolak (`MPW_STALE_DISPATCH`), jadi dispatch lama tidak bisa menutup task.
- **Lease:** default 15 menit, boleh 1 detik sampai 24 jam, diperpanjang oleh `heartbeat`, `start` dan `rework`. Lease habis saat `now >= expires` dan ditolak walaupun `expire_leases` belum jalan. Event `expire` menyimpan catatan reclaim.
- **Review tidak punya lease:** task tidak di-reclaim hanya karena review berjalan. Dispatch tetap ada sampai `complete`, `block`, atau `rework` yang lease-nya lalu habis.
- **Eligibility claim:** status efektif Ready (atau `blocked` di log) dan semua prasyarat Done. Prasyarat yang masih hidup tetapi tanpa status valid dihitung belum selesai; prasyarat retired tidak memblokir. Task yang di-block lewat claim store tetap Blocked sampai `unblock`.
- **Status efektif** = status log yang ditimpa state lokal: `done` di log selalu menang; task yang sudah kembali Ready tetap mengikuti log bila planner memarkirnya (`backlog`, gate) atau menandainya `blocked` dengan prasyarat belum selesai. `ClaimStore::lanes` memakai status ini; `SqliteStore::lanes` hanya membaca log.
- **Rule pinning:** hash effective ruleset (project + task) disimpan di dispatch saat claim. Pemanggil rebuild index dulu supaya hash sesuai log terbaru.
- **Audit:** tiap transisi dicatat sebagai event. `complete` dan `rework` menerima identitas reviewer dan mencatatnya sebagai pelaku.
- **Belum ditegakkan di sini:** siapa yang boleh review/merge (penulis commit tidak boleh) dan resource lock. Mirror ke GitHub ada di [bagian berikut](#mirror-ke-github-wp05).

### Mirror ke GitHub (WP05)

Diterapkan crate `mpw-github` (`Mirror`, `HttpGithub`). File durable (spec, rules, template, op log) tetap di `.mindplace/` pada repo project. State volatil `ClaimStore` dicerminkan ke GitHub Issues, dan status PR ditarik balik ke kartu task. Sinkron dua arah, tetapi terbatas:

- **Tautan:** task punya `attrs.github_issue` (nomor issue, angka). Task tanpa attr ini tidak dicerminkan. PR ditautkan per task lewat `Mirror::link_pr`.
- **Keluar (lokal → GitHub),** per task: satu label `mpw-status:<status>`, assignee untuk pemilik claim (hanya bila `MirrorConfig::assignees` memetakan pemilik ke login GitHub), dan satu komentar hidup yang di-edit di tempat (status, pemilik, fence, lease, heartbeat terakhir, hash ruleset yang di-pin, PR, dan transisi terbaru). Hanya label berawalan `mpw-status:` dan assignee yang dipasang mirror sendiri yang disentuh; label dan assignee manusia dibiarkan.
- **Masuk (GitHub → lokal):** state PR, check run, dan review disimpan di `.mindplace/runtime/github-mirror.sqlite3` (diabaikan Git) dan ditampilkan di kartu (`Mirror::task_card`). Data ini tidak pernah mengubah state claim: `Mirror` hanya menerima `&ClaimStore`.
- **Lokal menang:** claim diputuskan lokal dan atomik. Bila GitHub berbeda dari yang terakhir didorong (label diubah, assignee dicopot, komentar di-edit), selisih dilaporkan sebagai `Drift` lalu ditimpa. Deteksi drift butuh `verify_remote`; tanpa itu, task yang tidak berubah tidak memakai API sama sekali.
- **Hemat panggilan:** perubahan yang hanya lease/heartbeat ditahan sampai `heartbeat_interval_ms` (default 5 menit); perubahan status tidak pernah ditahan.
- **Teks GitHub adalah data.** Judul PR, nama check, login, dan pesan error dibersihkan (satu baris, tanpa karakter kontrol atau pengubah arah, panjang dibatasi) dan hanya disimpan sebagai field; tidak ada kode yang mengurai teks itu sebagai perintah. Teks lokal yang ditulis ke komentar (pemilik, catatan) dibungkus code span supaya tidak bisa memformat, me-mention, atau menautkan issue. Komentar mirror dikenali dari marker `<!-- mpw-mirror:v1 task=... -->` **dan** penulisnya akun terautentikasi, jadi komentar sisipan orang lain tidak pernah di-edit.
- **Dispatch id tidak pernah dicerminkan**, hanya nomor fence.
- **Rate limit:** batas primer (`x-ratelimit-remaining: 0` dan `x-ratelimit-reset`), sekunder (`retry-after`), dan 429 dikenali. Pass berhenti, `blocked_until_ms` disimpan, dan panggilan berikutnya sebelum waktu itu tidak menyentuh API. Tunggu dibatasi 1 detik sampai 1 jam.
- **Auth error** (401, atau 403 yang bukan rate limit) dan **gangguan jaringan/5xx** mengakhiri pass saat itu juga dan tidak menandai apa pun sebagai tersinkron, jadi pass berikutnya mengulang dari awal. Kegagalan satu issue (404, 422, atau nomor yang ternyata PR) dilaporkan per task dan pass lanjut.
- **Kredensial:** token hanya dikirim sebagai header bearer, tidak pernah dicetak. `http://` ditolak kecuali host loopback, dan redirect tidak diikuti, jadi token tidak bisa keluar ke host lain.
- **Check dan review jujur:** run `skipped`/`neutral` tidak pernah dihitung lulus (`ChecksRollup::Skipped`, bukan `Success`), conclusion tak dikenal dihitung gagal, dan approval hanya dihitung pada SHA head saat ini (commit baru membuat approval lama `ApprovedStale`).
- **Belum ditegakkan di sini:** siapa yang boleh review/merge, dan task yang menjadi Done karena PR merged. Mirror hanya menampilkan status merged; keputusan tetap di engine (`complete` butuh reviewer).

## UI baca dan API baca daemon (WP11)

`ui/` menampilkan halaman utama dan halaman project; keduanya hanya bicara lewat `DaemonClient` (`mount(el, client)`). Sumber datanya API baca di `mpw-daemon` (`crates/mpw-daemon/src/{board,http}.rs`), yang membangun ulang index dari op log di memori pada tiap permintaan dan menimpakan state claim lokal, seperti CLI. Listener penuh daemon (hooks, sesi, aksi tulis) tetap WP08/WP12.

**Menjalankan.**

```text
npm --prefix ui run build
mpw-daemon serve --project <dir> --ui ui/dist [--bind 127.0.0.1:7474] [--allow-origin <origin>]
```

Lalu buka `http://127.0.0.1:7474/`. Halaman dan API satu origin, jadi tanpa CORS. `--allow-origin` hanya untuk origin lain yang dicocokkan persis (mis. shell Tauri); tidak ada wildcard.

**Batas keamanan server.** Hanya loopback; hanya `GET`; header `Host` harus nama loopback dengan port ini (melawan DNS rebinding); permintaan dengan `Origin` selain origin sendiri atau yang diizinkan ditolak; kepala request, ukuran file, jumlah koneksi dan waktu dibatasi; file statis dari satu folder, dengan ekstensi dikenal saja, tanpa path aneh dan tanpa symlink; dispatch id tidak pernah dikirim.

**Catatan.** Tiap `GET` menyapu lease yang sudah habis (`expire_leases`), jadi satu permintaan baca punya efek tulis kecil: hanya menerapkan kedaluwarsa yang sudah jatuh tempo. Itu tugas daemon (WP08 akan memindahkannya ke timer), tetapi artinya "baca saja" di sini tidak mutlak.

**Endpoint.** `/health`, `/v1/home`, `/v1/projects/<id>`, `/v1/projects/<id>/lanes/<now|up_next|last_done>?offset=&limit=`.

**Halaman utama.**

- **Needs you:** pertanyaan worker yang belum dijawab, task di Review, dan task yang di-block lewat claim store; yang menunggu paling lama di atas. Usulan rule belum masuk karena belum punya status selesai; inbox penuh (notifikasi) ada di WP16.
- **In progress:** task Claimed, In progress dan Review, dikelompokkan per project, dengan pemegang dan catatan checkpoint terakhir.
- **Running long ("kelamaan"):** `stale_heartbeat` (tanpa tanda hidup lebih dari 2 jam), `slow_in_status` (lebih lama dari baseline tetap: Claimed 1 jam, In progress 8 jam, Review dan Blocked 24 jam) dan `review_loop` (lebih dari 2 putaran perubahan diminta). Baseline sungguhan butuh ledger (WP10); CI merah beruntun butuh mirror GitHub di daemon dan belum ada.
- **Projects:** level project = umur task aktif tertua + jumlah task selesai 7 hari; Now, Up next, dan jumlah rule yang berlaku.
- Halaman me-refresh tiap 15 detik dan mempertahankan halaman lane yang sudah dibuka.

**Halaman project.** Tiga lane (maks 5, *Load more* menambah 5 per klik) dan rule chain urut created desc, sebagai list atau graf. Graf: kolom = generasi (versi baru satu kolom setelah versi yang digantikannya), bingkai penuh = berlaku, bingkai putus-putus = sudah digantikan; list adalah padanan yang bisa dibaca pembaca layar. Fork dan task tanpa status valid dilaporkan di kepala halaman.

**Rendering.** Teks dari log selalu masuk lewat `textContent`/`append(string)`, tidak pernah markup. Warna tidak pernah menjadi satu-satunya penanda; status dikatakan dengan kata, berat huruf, bingkai dan isi.

**Token visual.** `ui/src/mpw.css` memuat semua token (warna, tipe, spasi, bentuk) sebagai variabel CSS di bawah `.mpw-app`, terang dan gelap. Sumber: *Mind Place · UI/UX Ground Truth — Monochrome Knowledge OS*. Nilai yang diambil dari yang dikutip review PR #29 dari halaman itu, dan ditandai `[GT]` di CSS: latar app dan surface (`#F4F4F5` dan `#FFFFFF` terang; `#09090B` dan `#121215` gelap), teks utama (`#09090B` dan `#FAFAFA`), skala radius 5/7/10/14 px, font Inter dan JetBrains Mono (tidak dibundel; jatuh ke font sistem), dan breakpoint 1120 px dan 780 px. Token lain, yang ditandai `[own]`, masih rancangan UI ini: warna border, teks redup, hover dan fokus, skala spasi. Tidak ada shadow. File HTML prototipe pada halaman itu belum terbaca dari sesi ini, jadi token `[own]` belum diverifikasi terhadap sumbernya.

**Belum ada.** Pemasangan di shell Tauri (`app/shell`), aksi tulis (WP12), dan pembaruan real-time selain polling.

## Kartu task

Checkpoint terakhir, rules yang di-pin, PR + CI, agent/akun/model, siklus review, token/biaya.

## CTA

| Status | CTA |
| --- | --- |
| Ready | "Kerjakan": pilih runner, agent, model, effort; tampil peringatan pace |
| Claimed / In Progress | "Buka sesi" |
| Review | "Review": prompt berbeda; reviewer boleh merge sesuai aturan |

Engine menegakkan: sesi penulis commit tidak boleh review/merge; merge di-pin ke SHA; required check hijau.

General chat per project: prompt bebas, tetap lewat pemilihan agent/model/effort.

## Halaman utama

List project, inbox **Needs You**, task yang sedang dikerjakan (group by project), live tracker.

"Kelamaan" =

- waktu di status vs baseline,
- tanpa heartbeat N jam,
- review loop > 2,
- CI merah beruntun.

Level project = umur task aktif tertua + throughput 7 hari.
