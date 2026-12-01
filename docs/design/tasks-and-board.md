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
- **Belum ditegakkan di sini:** siapa yang boleh review/merge (penulis commit tidak boleh), resource lock, dan mirror ke GitHub (WP05).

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
