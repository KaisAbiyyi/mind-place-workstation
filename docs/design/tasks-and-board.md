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

`ui/` adalah **konten** yang dipasang di dalam shell Mind Place (keputusan owner 2026-12-02, WP21): shell memegang sidebar, top bar, judul destination, pencarian global, dan tema; `ui/` hanya memegang isi di bawah judul. Layout mengikuti `docs/ui/workstation-mockup/` (lihat `MANIFEST.md`); gaya visual dari Mind Place UI2. UI hanya bicara lewat `DaemonClient`. Sumber datanya API baca di `mpw-daemon` (`crates/mpw-daemon/src/{board,http}.rs`), yang membangun ulang index dari op log di memori pada tiap permintaan dan menimpakan state claim lokal, seperti CLI. Listener penuh daemon (hooks, sesi, aksi tulis) tetap WP08/WP12.

**Menjalankan.**

```text
npm --prefix ui run build
mpw-daemon serve --project <dir> --ui ui/dist [--bind 127.0.0.1:7474] [--allow-origin <origin>]
```

Lalu buka `http://127.0.0.1:7474/`. Halaman dan API satu origin, jadi tanpa CORS. `--allow-origin` hanya untuk origin lain yang dicocokkan persis (mis. shell Tauri); tidak ada wildcard. Halaman itu memasang konten sebagai halaman sendiri (`embedded: false`, dengan header kecil).

**Harness dev (WP21).** Untuk melihat konten utuh di dalam tiruan shell Mind Place (sidebar 232 px, top bar 56 px, token UI2) dan untuk memotretnya:

```text
npm --prefix ui run harness
mpw-daemon serve --project <dir> --ui ui/dist-harness
```

Buka `http://127.0.0.1:7474/?lang=en&theme=dark`. Harness ada di `ui/host/dev/`, tidak diekspor dari paket, dan bukan bagian dari konten.

**Kontrak `mount(el, client, options?)`** (ADR-001, satu-satunya pintu masuk):

| Opsi | Arti |
| --- | --- |
| `embedded` (default `true`) | Tanpa sidebar, top bar, pencarian, tombol tema, dan judul destination. `false` menambah header kecil. |
| `locale` (`"id"` default, `"en"`) | Bahasa semua teks, dari tabel pesan berkunci `ui/src/i18n.ts`. |
| `messages` | Mengganti pesan per kunci dan per bahasa, supaya controller i18n Mind Place bisa memasok kata sendiri. |
| `now`, `refreshMs` | Jam dan interval refresh (default 15 detik; `0` mematikan). |

`mount` mengembalikan `{ destroy(), unmount(), setLocale(locale) }`. `destroy()` melepas listener, timer refresh, dan seluruh DOM (aman dipanggil dua kali; jawaban daemon yang datang sesudahnya tidak digambar), jadi cukup dibungkus jadi page factory UI2 `{ element, destroy }` tanpa adaptor lain.

**Navigasi.** Dua tab, **Beranda** dan **Proyek** (Sesi muncul di WP12; Skills, Ledger, Pengaturan di WP yang membawa datanya; tidak ada tab placeholder). Di halaman proyek ada sub-tab **Task** dan **Rules**, lalu drill-down ke satu task. Posisi disimpan **di memori, bukan di URL**: alamat tidak pernah berubah dan tidak pernah memuat ID. Jejak di dalam konten (Proyek › nama proyek › kode task) bisa diklik, dan Escape naik satu tingkat. Fokus pindah ke judul tampilan baru saat masuk, dan kembali ke elemen yang membukanya saat naik.

**Batas keamanan server.** Hanya loopback; hanya `GET`; header `Host` harus nama loopback dengan port ini (melawan DNS rebinding); permintaan dengan `Origin` selain origin sendiri atau yang diizinkan ditolak; kepala request, ukuran file, jumlah koneksi dan waktu dibatasi; file statis dari satu folder, dengan ekstensi dikenal saja, tanpa path aneh dan tanpa symlink; dispatch id tidak pernah dikirim.

**Catatan.** Tiap `GET` menyapu lease yang sudah habis (`expire_leases`), jadi satu permintaan baca punya efek tulis kecil: hanya menerapkan kedaluwarsa yang sudah jatuh tempo. Itu tugas daemon (WP08 akan memindahkannya ke timer), tetapi artinya "baca saja" di sini tidak mutlak.

**Endpoint.** `/health`, `/v1/home`, `/v1/projects/<id>`, `/v1/projects/<id>/lanes/<now|up_next|last_done>?offset=&limit=`, dan (WP21) `/v1/projects/<id>/tasks/<kind>/<name>` (detail task: ringkasan, checklist dari baris `- [ ]`/`- [x]` pada body, prasyarat dan yang dibukanya beserta statusnya, lock, lingkungan, rules yang berlaku) serta `/v1/projects/<id>/rules/budget` (token per peran terhadap budget compiler WP07, target Claude, tanpa task tertentu). Semua batas di atas tetap berlaku: `GET` saja, loopback, `Host`/`Origin`, slug check, tanpa dispatch id.

**Halaman utama.**

- **Needs you:** pertanyaan worker yang belum dijawab, task di Review, dan task yang di-block lewat claim store; yang menunggu paling lama di atas. Usulan rule belum masuk karena belum punya status selesai; inbox penuh (notifikasi) ada di WP16.
- **In progress:** task Claimed, In progress dan Review, dikelompokkan per project, dengan pemegang dan catatan checkpoint terakhir.
- **Running long ("kelamaan"):** (sejak WP21 bukan seksi sendiri, mengikuti mockup: tag di baris task dan tag "Kelamaan" di baris proyek) `stale_heartbeat` (tanpa tanda hidup lebih dari 2 jam), `slow_in_status` (lebih lama dari baseline tetap: Claimed 1 jam, In progress 8 jam, Review dan Blocked 24 jam) dan `review_loop` (lebih dari 2 putaran perubahan diminta). Baseline sungguhan butuh ledger (WP10); CI merah beruntun butuh mirror GitHub di daemon dan belum ada.
- **Projects:** level project = umur task aktif tertua + jumlah task selesai 7 hari; Now, Up next, dan jumlah rule yang berlaku.
- Halaman me-refresh tiap 15 detik dan mempertahankan halaman lane yang sudah dibuka.

**Halaman proyek.** Kepala (nama proyek, satu kalimat ringkasan), sub-tab Task dan Rules, tiga lane berurutan Last Done, Now, Up Next (maks 5 per lane, *Muat lagi* menambah 5 per klik) sebagai kartu task, dan satu kartu ringkasan rules. Fork dan task tanpa status valid dilaporkan sebagai banner. Tombol "Chat dengan agent" dan "Rencanakan dengan planner" dari mockup tidak dirender (WP12 dan WP13).

**Rules.** Riwayat versi (urut created desc) sebagai daftar atau graf (toggle radio-group; graf: kolom = generasi, bingkai penuh = berlaku, putus-putus = digantikan; daftar adalah padanan untuk pembaca layar), detail versi (sebelum/sesudah, kapan ditulis; kunci rule hanya di Detail teknis), dan "Yang dibaca agent sekarang": token per peran terhadap budget compiler, sebagai `<meter>` (bukan style inline, karena CSP `style-src 'self'`).

**Detail task.** Judul, langkah status (status di luar alur, mis. Blocked, ditampilkan paling depan), "Yang harus selesai" (checklist yang sama dipakai Stop-gate), rules untuk task, dan panel Info (kepentingan, lama di status, lingkungan, prasyarat dan yang dibukanya yang bisa dibuka, resource lock, lalu Detail teknis yang tertutup berisi kunci task dan hash rules). Tombol "Kerjakan task ini" dan "Salin prompt" tidak dirender (WP12).

**Rendering.** Teks dari log selalu masuk lewat `textContent`/`append(string)`, tidak pernah markup; tidak ada `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write` atau `eval` (dijaga `test/source.test.ts`). Warna tidak pernah menjadi satu-satunya penanda; status dikatakan dengan kata dan isi. Identitas teknis (kunci task, hash, kunci rule) hanya tampil di dalam "Detail teknis".

**Gaya.** Bersumber dari Mind Place UI2 (keputusan 2026-12-02), pin `KaisAbiyyi/mind-place@f390e7a29ece70528fc455a4ef6f28d1248bb43b`. `ui/src/kit/tokens.css` dan `primitives.css` disalin apa adanya dengan header yang mencatat repo, path, commit, dan SHA-256 sumber (`test/css.test.ts` memeriksa isinya masih sama dengan SHA itu). Primitives yang dipakai (button, tag, list row dan card, card, segmented, banner, empty state, aside, technical details) dipindah ke `ui/src/kit/primitives.ts` di atas builder `Dom` yang sama, dengan nama class UI2 (`ui2-*`), sehingga di dalam Mind Place stylesheet host yang berlaku. Layout khusus MPW memakai prefix `mpw-` dan hanya variabel token UI2; tes CSS menolak hex, ukuran huruf di luar token, panjang mentah untuk spasi/radius, variabel yang bukan token UI2, dan aset jaringan. Tata letak menyesuaikan lebar kontainernya sendiri (container query), bukan lebar jendela, karena kontennya ditempatkan di dalam shell. Tema mengikuti `data-theme` di root atau `prefers-color-scheme`; font memakai stack token tanpa memuat dari jaringan.

**Kata.** Semua teks lewat tabel pesan berkunci Indonesia (default) dan Inggris di `ui/src/i18n.ts`; plural dengan `Intl.PluralRules`, angka dan jam dengan `Intl`. Tes memastikan kedua bahasa punya kunci dan placeholder yang sama.

**Belum ada.** Pemasangan di shell Mind Place (destination `workstation` dan page factory ada di repo Mind Place, bagian integrasi WP19), aksi tulis dan sesi (WP12), kuota agent (WP10), skills (WP15), dan pembaruan real-time selain polling. Alasan, penulis, dan bukti sebuah versi rule belum ada di API baca, jadi detail versi hanya menampilkan sebelum/sesudah dan waktu.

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

### Aksi task di Workstation (WP12)

Buka halaman yang disajikan oleh daemon dengan `--ui ui/dist`, lalu buka detail
task. Browser meminta token operator lokal dari `.git/mpw-daemon-owner-token`
dan memegangnya di memori selama panel terbuka. Jalur `/v1/operator/` menerima
aksi browser asal sama dengan token itu. Jalur CLI dan hook tetap terpisah.

- **Kerjakan** membuka dialog pilihan runner, mode sesi, model dan effort
  untuk Claude atau Codex, akun kuota, dan pemeriksaan file. Isi path relatif
  untuk memeriksa keberadaan. Opsi pencocokan isi memeriksa seluruh file.
  Peringatan pace tampil tanpa menghentikan dispatch.
- **Buka sesi** menampilkan layar sesi dengan konteks task, terminal, dan panel
  review. Sesi PTY aktif menerima input per baris, tombol panah, dan Escape.
  Prompt salinan untuk dispatch aktif bisa dibuka kembali memakai token
  operator, termasuk setelah daemon restart. Runner yang sudah berhenti dapat dilanjutkan apabila daemon
  menandainya resumable. **Ajukan review** menerapkan fencing dan checklist
  yang sama dengan perintah worker.
- **Review** menampilkan checkpoint, ruleset yang dipin, rework, ledger, dan
  PR/CI yang tersedia pada mirror. Jika mirror memiliki PR, prompt reviewer
  menggunakan SHA head yang dilaporkan mirror.
- **Keputusan review (WP12 bagian 2).** Saat task berstatus Review, panel review
  memuat formulir keputusan: nama reviewer, catatan, lalu **Setujui, tandai
  selesai** (`Review → Done`) atau **Minta perbaikan** (`Review → In Progress`,
  catatan wajib). Keduanya memanggil `POST /v1/operator/complete` dan
  `POST /v1/operator/rework` dengan `{task, dispatch, reviewer, note?}`
  (`deny_unknown_fields`; token operator dan origin yang sama, seperti jalur
  operator lainnya). `dispatch` adalah yang sedang direview (`review.dispatch`
  pada `GET /v1/operator/task/...`), jadi keputusan atas dispatch lama ditolak
  409 oleh fencing. Daemon menolak (403) reviewer yang sama dengan pemegang
  dispatch (`review.implementor`, dibandingkan tanpa memperhatikan huruf besar
  dan spasi tepi): engine hanya mencatat reviewer, jadi aturan independensi
  ditegakkan di sini. Daemon tidak bisa membuktikan siapa reviewer sebenarnya;
  pemeriksaan ini mencegah salah langkah, bukan penyamaran. Task yang tidak
  sedang Review menjawab 409, begitu pula keputusan kedua atas task yang sudah
  Done. Draf nama dan catatan bertahan saat polling, dan setelah Done detail task
  serta board proyek diperbarui tanpa reload: task yang menunggunya terbuka.
  Merge PR dan review kode tetap memakai alur reviewer independen di GitHub.
- **Template prompt proyek** menyimpan setiap versi sebagai node CNF
  `kind: artifact` dengan relasi `supersedes` di `.mindplace/log/`. Dispatch
  memilih satu versi tertentu sebagai instruksi tambahan. Pemeriksaan
  acceptance berasal dari dispatch.
- **Chat proyek** mengirim percakapan yang diketik operator ke API Anthropic
  atau OpenAI. Daemon memakai `MPW_CHAT_ANTHROPIC_API_KEY` atau
  `MPW_CHAT_OPENAI_API_KEY` dari environment dan menampilkan provider yang
  tersedia. Kredensial chat hanya dibaca oleh klien HTTP daemon. Runner dapat
  memakai `ANTHROPIC_API_KEY` atau `OPENAI_API_KEY` sendiri. Operator memilih
  model dan effort. Input chat dan jawaban berada di memori selama tampilan
  dibuka. Dispatch dan alur review dapat dijalankan secara terpisah dari chat.

## Halaman utama

List project, inbox **Needs You**, task yang sedang dikerjakan (group by project), live tracker.

"Kelamaan" =

- waktu di status vs baseline,
- tanpa heartbeat N jam,
- review loop > 2,
- CI merah beruntun.

Level project = umur task aktif tertua + throughput 7 hari.
