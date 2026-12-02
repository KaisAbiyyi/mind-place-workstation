# ADR-001: Arsitektur Daemon-First, Ports & Adapters, dan Kontrak Keselarasan dengan Mind Place

- **Status:** Draft (pending planner adoption — memformalkan keputusan owner-approved *Mind Place Workstation (MPW) · Design & Plan* 2026-11-30; disusun di `MPW-WP01` oleh implementor Antigravity Gemini 4 Hydrogen, menunggu adopsi oleh model planner kelas Opus atau owner)
- **Tanggal:** 2026-12-01
- **Work Package:** [MPW-WP01](../work-packages/MPW-WP01.md) (#1)
- **Rancangan Rujukan:** [Arsitektur (§3)](../design/architecture.md), [Kontrak keselarasan (§2)](../design/alignment-contract.md)

## Konteks

Owner memutuskan pada 2026-11-30 untuk memisahkan task management dan agent harness (**Mind Place Workstation / MPW**) dari Release 2 Mind Place menjadi repositori independen `KaisAbiyyi/mind-place-workstation`, dengan pertimbangan:

1. **Isolasi biaya CI & security boundary:** PR Ready yang menyentuh kode di luar `docs/` pada repo `mind-place` memicu kualifikasi 100K (~4,7 jam) dan governance vault/SQLCipher yang ketat; kode vault/security Mind Place tidak perlu dibuka untuk iterasi harness maupun tim 3 orang.
2. **Ketahanan sesi agent:** Sesi agent (Claude Code, Codex, Antigravity `agy`, PTY, hook lifecycle) harus tetap hidup dan dapat diakses ulang walaupun UI desktop ditutup atau di-restart.
3. **Kesiapan integrasi native:** MPW dimulai secara standalone, tetapi pada `MPW-WP19` harus terintegrasi native ke Mind Place tanpa memindahkan orkestrasi agent ke dalam Mind Place (owner decision 10 November 2026).

## Keputusan

### 1. Struktur Repositori (§3)

Repositori menggunakan Cargo workspace Rust untuk core, daemon, CLI, dan conformance, ditambah modul UI TypeScript vanilla dan shell Tauri 2 tipis:

```text
mind-place-workstation/
  crates/mpw-core     # format, op log, ingest gate, lane dari DAG, compiler, ledger, ports
  crates/mpw-daemon   # API lokal (loopback), runner/PTY, endpoint hooks, notifikasi
  crates/mpw-cli      # CLI `mpw` untuk agent dan manusia
  ui/                 # modul vanilla TypeScript: mount(el, client)
  app/                # shell desktop Tauri 2 tipis (standalone)
  conformance/        # crate `mpw-conformance` untuk contract test adapter
```

`app/src-tauri` dikecualikan dari `default`/`--workspace` check di `Cargo.toml` akar agar Cloud CI Linux tetap ringan tanpa dependensi WebView/GTK sistem sebelum packaging desktop.

### 2. Arsitektur Daemon-First

Mengikuti pola Orca, `crates/mpw-daemon` memegang siklus hidup sesi agent, listener hook lokal, PTY, dan status dispatch aktif (mengikat alamat loopback saja: `127.0.0.1` / `localhost` / `[::1]` secara default). Seluruh antarmuka (`ui/`, `app/`, `crates/mpw-cli`, dan mobile companion pada fase lanjut) berperan sebagai klien daemon. Menutup jendela UI tidak menghentikan proses agent yang berjalan.

### 3. Ports & Adapters + Conformance Suite

`crates/mpw-core` mendefinisikan enam port arsitektural kanonis:

1. `Store` — persistensi op log, proyeksi state, claim/lease, dan ledger (`WP03`/`WP04`).
2. `MemoryPort` — baca/tulis layer curated (`WP19`).
3. `ArchivePort` — penyimpanan transkrip sesi agent sebagai evidence dengan stable source identity (`WP19`).
4. `Notifier` — pengiriman notifikasi dan inbox *Needs You* (`WP16`).
5. `Runner` — eksekutor `copy-prompt`, `headless`, `pty`, dan adapter Orca opsional (`WP06`/`WP08`/`WP09`).
6. `LlmClient` — klien LLM langsung untuk planner, reviewer, distiller, dan fallback executor (`WP13`).

Dua mode adapter didukung oleh kontrak yang sama:

- **Mode Standalone:** adapter file + SQLite lokal di workstation.
- **Mode Terintegrasi Mind Place (`MPW-WP19`):** adapter ke `state.sqlite3`, pipeline curation, dan hosted tunnel Mind Place.

Suite `conformance/` (`mpw-conformance`) memverifikasi kepatuhan adapter pada kedua mode (mengikuti pola `MP-PAR-01`).

### 4. Kontrak Keselarasan Mind Place ↔ Workstation (§2)

Tujuh butir keselarasan bersifat mengikat:

1. **Pembagian peran:** Mind Place tetap "brain and data" tanpa eksekusi model atau orkestrasi agent; seluruh orkestrasi berada di MPW dan terintegrasi lewat port/MCP.
2. **Satu format:** Spesifikasi CNF tetap dimiliki repo `mind-place`; ekstensi yang dibutuhkan MPW (seperti `kind: rule`) diajukan sebagai proposal CNF v1.1 ke `mind-place` (`ADR-002`, `MPW-WP19`), tidak diubah sepihak.
3. **Satu identitas sumber:** Transkrip sesi agent memakai algoritma stable source identity Mind Place (`mind-place:source-identity:v1\0` -> `src:v1:<sha256>`) agar evidence ref `{src, msg, span, sha}` tetap valid lintas repo.
4. **Satu bahasa visual:** UI mengikuti *Mind Place · UI/UX Ground Truth — Monochrome Knowledge OS*. *Diperbarui 2026-12-02 (keputusan owner):* UI MPW adalah konten untuk shell Mind Place UI2; layout dari `docs/ui/workstation-mockup/`, gaya dari Mind Place UI2 (`MPW-WP21`).
5. **Satu governance:** Aturan di halaman Notion *Projects* dan *Mind Place — Agent Operating Rules* berlaku penuh (claim wajib, peran model planner/reviewer, implementor tidak pernah merge, reviewer merge di-pin ke SHA yang direview).
6. **Satu board:** Task `MPW-WP01..WP20` berada di database *Mind Place · Execution Tasks* hingga digantikan oleh MPW; ketergantungan lintas track dicatat eksplisit.
7. **Integrasi lewat jalur rilis:** Perubahan di repo `mind-place` (`MPW-WP19`) masuk melalui integration branch rilis agar hanya memicu satu run kualifikasi 100K.

## Konsekuensi

- **Positif:** UI dan daemon terpisah jelas sehingga migrasi ke Mind Place di `WP19` cukup menukar implementasi adapter dan me-mount `ui/` tanpa menulis ulang engine board, compiler, maupun UI.
- **Biaya/Trade-off:** Setiap port baru atau perubahan kontrak port harus mempertahankan kompatibilitas `conformance/` dan kontrak JSON daemon.
- **Batasan non-tujuan (WP01):** Belum mengimplementasikan server HTTP/PTY daemon (`WP08`/`WP09`), SQLite store (`WP03`), atau integrasi `state.sqlite3` (`WP19`).
