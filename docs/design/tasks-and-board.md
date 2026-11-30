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

## Claim

Claim atomik: lease + heartbeat + fencing token (dispatch id). Lease habis → task kembali Ready, reclaim tercatat.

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
