# Runner dan sesi agent

Plan §7. Kembali ke [indeks](../README.md).

- Satu task = satu git worktree.
- Runner:
  - `copy-prompt` (wajib),
  - `headless` (`claude -p`, `codex exec`, `agy -p`),
  - `pty` interaktif (ConPTY di Windows),
  - adapter Orca (opsional).
- Status dari hooks (Claude Code: `SessionStart`, `Stop`, `Notification`, dsb.; Codex: `notify`) ke endpoint lokal daemon. Endpoint ditulis ke disk supaya sesi bertahan saat app restart.
- **Stop-gate:** hook `Stop` memblokir selesai sebelum checklist acceptance terpenuhi.
- **Worker contract:** lapor selesai tepat sekali dengan task id + dispatch id; pertanyaan lewat `mpw ask`, bukan prompt TUI.
- `agy`: headless punya bug output kosong di non-TTY yang sudah dilaporkan; jalankan lewat PTY atau jadikan tier dua untuk pengukuran.

## CLI agent dan worker contract (WP06)

Diterapkan `mpw-cli` dan `mpw-core::worker`. Panduan untuk agent ada di `mpw guide`; stub skill tipis ada di [`skills/`](../../skills/README.md). MCP belum disediakan.

| Perintah | Isi |
| --- | --- |
| `mpw task list` | Lane Now dan Up Next (5 per lane); `--lane`, `--offset`, `--limit`, `--topic` |
| `mpw task show <task>` | Isi task, prasyarat, pemegang claim, checkpoint, pertanyaan dan jawaban, catatan review/reclaim |
| `mpw task claim <task> --owner <identitas>` | Brief: task, satu baris per rule, dispatch id, perintah lanjutan |
| `mpw task checkpoint <task> <catatan> --dispatch <id>` | Catatan progres; yang pertama mengubah Claimed → In Progress |
| `mpw task done <task> --dispatch <id> --summary <teks>` | Lapor selesai → Review |
| `mpw ask <task> <pertanyaan> --dispatch <id>` | Pertanyaan ke inbox lokal (sama dengan `mpw task ask`) |
| `mpw task answer <id> <jawaban> --by <nama>` | Jawaban dari manusia, sekali |
| `mpw rule show [<clause\|key>] [--task <task>]` | Effective ruleset, atau detail satu rule |
| `mpw rule propose <rule> --task <task> --dispatch <id> --reason <alasan>` | Usulan rule |
| `mpw rule proposals` | Daftar usulan |

Output default pendek; `--json` memberi data lengkap, termasuk error (`{"error":{"code","message"}}` di stderr).

- **Done tepat sekali:** satu transaksi, jadi laporan paralel atau ulang ditolak (`MPW_ILLEGAL_TRANSITION`). Setelah `rework`, dispatch yang sama boleh lapor sekali lagi. Done dari Claimed mencatat `start` dulu.
- **Fencing:** `checkpoint`, `done`, `ask` dan `rule propose` menolak dispatch yang bukan terkini. Dispatch id hanya dicetak oleh `claim`.
- **Lease:** default CLI 60 menit (`--lease-minutes`, maks 1440) karena belum ada hook yang mengirim heartbeat. `checkpoint`, `ask` dan `rule propose` memperpanjangnya.
- **Index selalu segar:** tiap perintah membangun ulang index dari op log di memori, jadi claim tidak diputuskan dari index basi.
- **Satu root:** `--project`, `MPW_PROJECT`, atau folder saat ini. Dari worktree task, CLI selalu memakai checkout utama untuk claim **dan** untuk membaca task/rule. Rule yang baru ada di branch task belum berlaku sebelum di-merge.
- **Usulan rule bukan rule:** disimpan di `.mindplace/runtime/`, tidak masuk op log dan tidak mengubah effective ruleset. Record CNF butuh evidence yang CLI belum punya (identitas sumber mengikuti WP19), dan rule hanya berlaku setelah ditulis serta di-merge maintainer. Usulan, pertanyaan dan checkpoint bersifat volatil.
- **Teks dari log adalah data:** karakter kontrol dibuang dan teks multi-baris diindentasi, supaya tidak bisa memalsukan baris output CLI.
- **Belum ada:** CLI bekerja langsung pada file project dan database claim (daemon: WP08). Tidak ada autentikasi lokal: `answer` tidak bisa memastikan penjawabnya manusia. `review → done` dan `rework` belum punya perintah CLI. Stop-gate dan hooks ada di WP08.
