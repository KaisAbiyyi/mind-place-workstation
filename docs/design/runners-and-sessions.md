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
- **Lease:** default CLI 60 menit (`--lease-minutes`, maks 1440). `checkpoint`, `ask` dan `rule propose` memperpanjangnya.
- **Index selalu segar:** tiap perintah membangun ulang index dari op log di memori, jadi claim tidak diputuskan dari index basi.
- **Satu root:** `--project`, `MPW_PROJECT`, atau folder saat ini. Dari worktree task, CLI selalu memakai checkout utama untuk claim **dan** untuk membaca task/rule. Rule yang baru ada di branch task belum berlaku sebelum di-merge.
- **Usulan rule bukan rule:** disimpan di `.mindplace/runtime/`, tidak masuk op log dan tidak mengubah effective ruleset. Record CNF butuh evidence yang CLI belum punya (identitas sumber mengikuti WP19), dan rule hanya berlaku setelah ditulis serta di-merge maintainer. Usulan, pertanyaan dan checkpoint bersifat volatil.
- **Teks dari log adalah data:** karakter kontrol dibuang dan teks multi-baris diindentasi, supaya tidak bisa memalsukan baris output CLI.
- `answer` belum mengautentikasi penjawab. `review → done` dan `rework` belum punya perintah CLI.

## Daemon, dispatch dan Stop-gate (WP08)

Jalankan `mpw daemon serve --project <checkout-utama>` atau
`mpw-daemon serve --project <checkout-utama>`. Keduanya dapat menyajikan UI
dengan `--ui <folder>`. Alamat bind dibatasi ke loopback. Endpoint aktual ada di
`.mindplace/daemon/endpoint.json`, termasuk ketika port dipilih dengan
`--bind 127.0.0.1:0`. Daemon hanya menerima satu proses per project. Restart
mempertahankan rekaman sesi dan memperbarui endpoint yang dibaca hook.

Tulis checklist yang bisa diverifikasi, misalnya `checks.json`.

```json
[
  {"path": "greeting.txt", "text": "hello from mpw\n"}
]
```

```text
mpw daemon dispatch demo/task/greeting --runner copy-prompt --owner "Alvin" --checks checks.json
mpw daemon status
```

Runner `copy-prompt` mengembalikan prompt, path worktree, dan ID dispatch untuk
ditempel ke sesi agent. Gunakan `mpw daemon stop <dispatch>` setelah agent
melapor selesai. Runner headless menerima `claude`, `codex`, atau `agy`. Daemon
mencari executable pada PATH, atau operator bisa memakai path executable absolut
di `MPW_CLAUDE`, `MPW_CODEX`, atau `MPW_AGY`. Untuk `mpw-daemon` terpisah,
letakkan executable `mpw` di sebelahnya atau di PATH.

Dispatch mem-pin checklist dan aturan, lalu menyiapkan satu branch/worktree per
task di `.mindplace/worktrees/`. MPW merender konteks WP07 di worktree dan
mempertahankan file yang sudah dimiliki operator. Checklist mendukung keberadaan
file reguler di worktree dan perbandingan seluruh isi byte UTF-8 jika `text`
disediakan. Path absolut, traversal, symlink, dan direktori gagal. Gate diperiksa
di transaksi perpindahan ke `review`, termasuk dari `mpw task done`. Worker
menerima `MPW_ACCEPTANCE_PENDING` sampai checklist terpenuhi.

Claude Code mengirim `SessionStart`, `Notification`, dan `Stop`. Stop
mengembalikan exit code 2 untuk `MPW_ACCEPTANCE_PENDING`. Daemon yang tidak
terjangkau dan dispatch kedaluwarsa menghasilkan exit code 0.
Codex mengirim notifikasi pada akhir turn. Notifikasi ini melaporkan hasil gate
ke daemon. Gate transaksi menentukan apakah task dapat pindah ke `review`.
Runner mencatat status exit secara terpisah jika hook belum menyatakan selesai.
Rekaman dan output terbatas per proses tersimpan di `.mindplace/daemon/`.
Daemon menyimpan 256 sesi terminal terbaru serta sesi yang masih aktif atau
dikarantina. Selama runner headless hidup, daemon memperbarui lease secara
berkala. Saat startup, daemon mencocokkan PID dan waktu mulai proses. Runner
yang masih hidup mempertahankan reservasi worktree sampai keluar, bahkan jika
lease dispatch sudah habis. Untuk sesi yang dikarantina karena identitas
runner belum tersimpan, hentikan daemon dan pastikan proses lama sudah keluar
sebelum menghapus entri dispatch tersebut dari `daemon-sessions.json`.

Ledger menerima telemetri dari stdout runner saat proses keluar. Gunakan
`--source <id>` untuk memilih akun atau kuota pada dispatch. Lihat
[Ledger, limit dan pace](ledger-and-pace.md).

`GET /v1/sessions` menyajikan status sesi untuk UI/CLI. `POST /v1/dispatch`
membutuhkan token operator lokal dan `POST /v1/hooks` membutuhkan kredensial
dispatch yang masih berlaku. Token operator disimpan di metadata Git checkout
utama. Koneksi HTTP memiliki tenggat I/O tetap lima detik.
Mutasi HTTP dari browser ditolak. Worker Codex
memakai sandbox workspace-write dengan akses tulis tambahan ke
`.mindplace/runtime/` untuk database worker WP06. Berkas kontrol daemon
berada di direktori lain. Token lokal membatasi klien HTTP dan tidak mengisolasi
proses yang sudah berjalan dengan akses berkas akun OS yang sama.

## Sesi PTY interaktif, resume dan adapter Orca (WP09)

Runner proses (`claude`, `codex`, `agy`, `orca`) dapat dijalankan dalam mode
interaktif `--mode pty` (ConPTY di Windows, POSIX PTY di Unix melalui
`portable-pty`). Daemon memegang master PTY, ring buffer scrollback (512 KiB)
dan log `.mindplace/daemon/<dispatch>.pty.log` (maks 1 MiB) di thread latar,
sehingga klien UI/CLI dapat membaca, memutus koneksi (menutup UI), lalu
menyambung kembali tanpa membunuh proses agent.

| Endpoint / Perintah | Fungsi |
| --- | --- |
| `mpw daemon dispatch ... --mode pty [--cols N] [--rows N]` | Menjalankan sesi interaktif di PTY milik daemon |
| `GET /v1/pty/<dispatch>?offset=<n>&wait_ms=<ms>` (`mpw daemon pty read`) | Membaca output PTY (live atau log tersimpan setelah keluar) |
| `POST /v1/pty/input` (`mpw daemon pty input <dispatch> <teks>`) | Mengirim input interaktif ke PTY aktif |
| `POST /v1/pty/resize` (`mpw daemon pty resize <dispatch> --cols N --rows N`) | Mengubah ukuran terminal PTY |
| `POST /v1/pty/close` (`mpw daemon pty close <dispatch>`) | Menghentikan proses PTY secara eksplisit |
| `POST /v1/resume` (`mpw daemon resume <dispatch> [--session <id>] [--mode <headless\|pty>]`) | Melanjutkan sesi `claude --resume`, `codex resume`, atau `orca resume` |

ID sesi provider (`session_id` Claude atau `thread_id` Codex) ditangkap
otomatis dari payload hook maupun output runner lalu disimpan di
`daemon-sessions.json` sehingga bertahan saat UI ditutup maupun daemon restart.
Adapter Orca (`--runner orca`, override `MPW_ORCA`) bersifat opsional: jika CLI
`orca` tidak terpasang, `OrcaAdapter::health()` melaporkan `ready: false` dan
dispatch Orca mengembalikan `MPW_UNAVAILABLE` tanpa mengganggu runner lain.
