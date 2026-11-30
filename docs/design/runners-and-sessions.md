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
