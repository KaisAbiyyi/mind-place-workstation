# Mind Place Workstation (MPW) · Dokumentasi

> **Keputusan owner 2026-11-30:** Workstation (task management + agent harness, pengganti Notion) dikeluarkan dari Release 2 Mind Place dan menjadi **track independen MPW** yang mulai dikerjakan sekarang. Task ID: `MPW-WP01`, `MPW-WP02`, … Juga dipakai sebagai proyek akhir mata kuliah AI Agent (tim 3 orang).

Folder ini adalah plan MPW. Status live tiap task tetap di board task (Notion: *Mind Place · Execution Tasks*) dan di [GitHub Issues](https://github.com/KaisAbiyyi/mind-place-workstation/issues?q=label%3Awork-package) repo ini.

Sumber: halaman Notion *Mind Place Workstation (MPW) · Design & Plan* (2026-11-30).

## Isi

| Dokumen | Isi | Bagian plan |
| --- | --- | --- |
| [Ringkasan keputusan](#ringkasan-keputusan) | Nama, repo, arsitektur, stack, format, runner, limit, tujuan | §1 |
| [design/alignment-contract.md](design/alignment-contract.md) | Kontrak keselarasan Mind Place ↔ Workstation | §2 |
| [design/architecture.md](design/architecture.md) | Struktur repo, ports & adapters, pola daemon | §3 |
| [design/data-format.md](design/data-format.md) | Dialek CNF, op log, view, CI repo project | §4 |
| [design/rule-chain.md](design/rule-chain.md) | Rule chain append-only, clause, pinning | §5 |
| [design/tasks-and-board.md](design/tasks-and-board.md) | Status, lane, claim, kartu task, CTA, halaman utama | §6 |
| [design/runners-and-sessions.md](design/runners-and-sessions.md) | Worktree, runner, hooks, Stop-gate, worker contract | §7 |
| [design/context-compiler.md](design/context-compiler.md) | Context compiler anti-bengkak | §8 |
| [design/ledger-and-pace.md](design/ledger-and-pace.md) | Ledger per dispatch, limit dan pace | §9 |
| [design/agentic-loop-and-evaluation.md](design/agentic-loop-and-evaluation.md) | Agentic loop dan desain eksperimen | §10 |
| [design/notifications-and-mobile.md](design/notifications-and-mobile.md) | Notifikasi, mobile, self-host | §11 |
| [team.md](team.md) | Pembagian jalur kerja tim | §12 |
| [open-questions.md](open-questions.md) | Pertanyaan terbuka | §13 |
| [work-packages/README.md](work-packages/README.md) | Daftar WP, graf dependensi, issue | §14 |

## Ringkasan keputusan

| Topik | Keputusan |
| --- | --- |
| Nama | **Mind Place Workstation (MPW)**. Mind Place = memori/otak; Workstation = tempat kerja agent |
| Repo | Terpisah: `mind-place-workstation`. Alasan utama: CI Mind Place memicu kualifikasi 100K (~4,7 jam) untuk tiap PR Ready yang menyentuh kode di luar `docs/`; governance Mind Place terlalu berat untuk tim; kode vault/security tidak perlu dibuka |
| Arsitektur | Daemon-first + ports & adapters. UI desktop, CLI, mobile dan (nanti) self-host = klien daemon |
| Stack | Core Rust (crate), UI vanilla TypeScript, shell Tauri 2. Sama dengan Mind Place supaya integrasi native |
| Format data | **Dialek CNF** (Curated Node Format Mind Place): op log append-only record JSON kecil. Markdown hanya view hasil generate |
| Runner agent | Claude Code CLI, Codex CLI, Antigravity CLI (`agy`). Plus runner copy-prompt untuk desktop app/remote |
| Limit | Pace = sisa kuota mingguan ÷ hari sampai reset. Hanya peringatan, tidak pernah memblokir |
| Tujuan terukur | Dengan model yang sama, agent makin baik dan konteks makin hemat. Dibuktikan dengan eksperimen ([agentic-loop-and-evaluation.md](design/agentic-loop-and-evaluation.md)) |

## Cara kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim WP di board task sebelum mulai. Aturan governance ada di [design/alignment-contract.md](design/alignment-contract.md) butir 5.
