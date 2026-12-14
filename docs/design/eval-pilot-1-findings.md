# Pilot eval 1: temuan dan proposal (DRAFT)

> **Status:** §3 **diadopsi** (keputusan owner 2026-12-10, masuk lewat PR #48). §4 masih **DRAFT**: keputusan metodologi milik owner / planner (Opus-tier, `AGENTS.md` §2), belum diadopsi.

Kembali ke [Agentic loop dan evaluasi](agentic-loop-and-evaluation.md) · WP: [MPW-WP17](../work-packages/MPW-WP17.md) (#17).

## 1. Ringkasan pilot 1

Data: `results.jsonl`, `taskset.json`, `experiment.json`, `raw/` di folder data pilot milik owner (dibaca read-only, tidak diubah). Model `claude-sonnet-5-5`, effort `high`, kondisi A, ulangan 1.

| Trial | Status tercatat | Sebab sebenarnya |
| --- | --- | --- |
| pr-38.A.r1 | failed | Agent selesai normal; test tersembunyi gagal compile (`mpw_core::llm`, `agent_loop`, `distiller`, … tidak ada dengan nama itu). |
| pr-39.A.r1 | failed | **Agent dihentikan provider**: `is_error: true`, `api_error_status: 429`, `api_error: usage_limit_reached` setelah 26 turn, exit 1. Bukan hasil kemampuan agent. |
| pr-43.A.r1 | failed | Agent selesai normal; oracle `cargo test -p mpw-eval` tidak menemukan package `mpw-eval` (agent memberi nama lain). |
| pr-44.A.r1 | setup_error | Percobaan pertama kena 429 yang sama dalam 616 ms; oracle-nya lalu diinterupsi (`oracle-1.err` berisi `^C^C`), sehingga worktree `pr-44.A.r1` tidak pernah dibersihkan dan retry gagal dengan "already exists". |
| pr-45.A.r1 | failed | Agent selesai normal; lihat §2. |

Perbaikan harness di PR ini (A, B, C) menangani baris pr-39 dan pr-44. Baris pr-38, pr-43, pr-45 bukan bug harness tetapi masalah desain task (§3).

## 2. Kegagalan test daemon di pr-39 dan pr-45 (temuan 5)

Kesimpulan: **bukan flaky dan bukan masalah PTY/lingkungan.** Kegagalannya deterministik dan berasal dari antarmuka yang dituntut test tersembunyi.

Bukti:

1. **Lingkungan sama lulus penuh.** `validate` di mesin yang sama, dengan test yang sama, lulus di commit merge: pr-39 `9 passed; 0 failed`, pr-45 `10 passed; 0 failed` (`raw/validate-pr-39/after-0.out`, `raw/validate-pr-45/after-0.out`). Test PTY (`interactive_pty_survives_client_detach_and_reattach`) lulus di kedua run itu.
2. **pr-39: gagal di parsing argumen, sebelum PTY dibuat.** Kedua test yang gagal panic di `daemon.rs:172` (helper `decode`, yang menegaskan perintah CLI sukses) dengan `error [MPW_INVALID_INPUT]: invalid input: unknown option --mode`. Test memanggil `mpw daemon dispatch <task> … --mode pty --cols 100 --rows 30`; agent tidak membuat opsi dengan nama itu. Di commit induk test yang sama gagal dengan pesan yang sama (`unknown option --mode` / `--cols`). Satu test lain yang gagal di induk (`missing_optional_orca_cli…`, "runner must be copy-prompt, claude, codex or agy") **lulus** setelah kerja agent, jadi agent mengerjakan sebagian. Ditambah lagi agent diputus oleh usage limit di tengah kerja, sehingga trial ini memang harus `setup_error`.
3. **pr-45: empat test yang gagal sama persis dengan kegagalan di commit induk.** `operator_browser_flow…` dan `interactive_pty…` mendapat HTTP 404 untuk `/v1/operator/task/demo/task/greeting` dan `/v1/operator/terminal/{dispatch}` (route belum ada), padahal test mengharapkan 403 tanpa kredensial; `claude_codex_and_orca…` mendapat 404 untuk `/v1/operator/resume`; `headless_adapters…` berakhir `failed` bukan `done` (fixture `daemon-provider.rs` dari commit merge menuntut perilaku baru). Di UI, `ui/test/terminal-text.test.ts` gagal karena modul `ui/src/screens/terminal-text.ts` tidak ada (`ERR_MODULE_NOT_FOUND`). Agent membangun fitur dengan path dan nama modul sendiri; test tidak pernah sampai ke logika.

Jadi yang diukur di pr-39 (selain 429) dan pr-45 adalah "apakah agent menebak nama route / opsi / modul yang sama dengan owner", bukan "apakah fitur bekerja".

## 3. Proposal: soal task vs antarmuka yang diuji (temuan 3)

**Diadopsi via PR #48** dalam bentuk Opsi 1 varian manual: kontrak antarmuka per task di `contracts/<task>.md`, ditinjau owner, dibekukan dengan `mpw eval freeze`, dan ditambahkan ke prompt semua kondisi (lihat [Data mentah](agentic-loop-and-evaluation.md#data-mentah)). Penanda `statement_kind` dari Opsi 3 tidak dibuat. Teks di bawah adalah proposal asli.

Masalah: soal = judul + body commit (`taskset::statement`), sedangkan oracle menuntut nama persis. Dari `raw/validate-*/before-*` di pilot, **kesepuluh task** gagal di commit induk karena antarmuka yang belum ada, bukan karena perilaku yang salah:

| Task | Yang dituntut test tersembunyi (dari error di commit induk) |
| --- | --- |
| pr-38 | modul `mpw_core::llm`, `planner`, `reviewer`, `distiller`, `agent_loop`; method `complete` pada port |
| pr-39 | opsi CLI `--mode`, `--cols`, runner `orca` |
| pr-40 | `mpw_core::utility`, `compiler::compile_with_utility` |
| pr-41 | crate `mpw-notify`, modul `notify`, method `notify` |
| pr-42 | `mpw_core::skills` |
| pr-43 | crate `mpw-eval` |
| pr-44 | method `task`, `rules_budget` pada daemon; `ui/src/i18n.ts` |
| pr-45 | route `/v1/operator/{task,terminal,resume}`, `ui/src/screens/terminal-text.ts` |
| pr-46 | field `review.dispatch` di detail task |
| pr-47 | method `home_with`, crate `mpw_notify` |

### Opsi

**Opsi 1 · Soal menyertakan antarmuka yang diuji (tanpa solusi).** Harness menurunkan "kontrak" dari diff test: path modul/crate yang di-import test, nama file sumber baru yang di-import test, opsi CLI dan route HTTP yang dipanggil test, nama method publik yang dipanggil. Kontrak ditambahkan ke soal sebagai daftar "nama yang harus ada", tanpa isi test dan tanpa assertion.

- (+) Semua 10 task tetap terpakai; yang diukur jadi perilaku.
- (+) Sama untuk semua kondisi, jadi perbandingan A/B/C/D tetap adil.
- (−) Ekstraksi otomatis dari Rust/TS tidak sempurna; perlu review manual per task (sekali, disimpan di `taskset.json` dan di-hash).
- (−) Kontrak membocorkan sebagian desain (struktur modul). Itu memang yang akan diberikan ke engineer manusia di issue yang baik, tetapi membuat task lebih mudah daripada aslinya; harus dicatat di laporan.
- Varian yang lebih murah: owner menulis kontrak manual (3–8 baris) per task di `experiment.json` / `taskset.json` (`interface: [...]`).

**Opsi 2 · Hanya pilih task yang test-nya memakai antarmuka yang sudah ada.** Tambah kriteria di `build`/`validate`: test harus **compile** di commit induk dan gagal di assertion.

- (+) Tidak ada kebocoran; soal tetap asli.
- (−) Di repo ini hasilnya **nol task** dari 10 PR terakhir (tabel di atas). Repo masih muda; hampir setiap PR menambah modul baru. Butuh repo/rentang commit lain (mis. bug fix di Mind Place) atau menunggu riwayat lebih panjang.
- (−) Bias ke task kecil (bug fix), bukan WP besar yang justru ingin diukur.

**Opsi 3 · Gabungan.** Pakai Opsi 2 bila ada task yang lolos; sisanya Opsi 1 dengan kontrak tertulis manual, ditandai di `taskset.json` (`statement_kind: original | with_interface`) dan dilaporkan terpisah.

### Rekomendasi (draft)

Opsi 3, dengan Opsi 1 varian manual untuk pilot berikutnya: owner/planner menulis kontrak antarmuka untuk 10 task pilot (kontrak saja, tanpa assertion), harness menambah kontrak ke soal dan mencatat hash-nya. Bersamaan, ukuran task diperkecil: pilot pertama menunjukkan satu PR WP memakan 1,5–5,5 juta token dan 6–11 menit per trial; 10 task × 4 kondisi × 3 ulangan tidak muat di satu jendela kuota 5 jam.

## 4. Proposal: `mpw_project` nyata untuk kondisi B dan D (temuan 4)

Masalah: `experiment.json` pilot mengarah ke proyek contoh (`mpw_task: demo/task/greeting` dari fixture). `mpw context compile` di B/D lalu mengompilasi rule proyek contoh, yang tidak ada hubungannya dengan repo task, sehingga B/D membandingkan "rule repo" (A) dengan "rule proyek mainan".

### Opsi

**Opsi a · Proyek MPW untuk repo ini, satu task MPW per PR.** Buat proyek MPW (`mpw init`) yang memuat rule owner untuk repo ini (diturunkan dari `AGENTS.md`/`CLAUDE.md` sebagai node `kind: rule`), dan satu task MPW per PR pilot (`Task.mpw_task`, sudah didukung field-nya). Compiler lalu memilih rule yang relevan per task.

- (+) B/D mengukur hal yang dimaksud plan (§10): compiler vs file statis.
- (−) Rule harus dibuat dari isi yang **ada di commit induk** masing-masing task; rule yang ditulis sekarang bisa membocorkan keputusan yang dibuat di PR itu. Butuh snapshot per task atau rule yang hanya diambil dari `AGENTS.md` di commit tertua.
- (−) Pekerjaan manual owner (konversi rule, mapping task).

**Opsi b · Satu task MPW generik ("implementor untuk repo ini") untuk semua PR.** Lebih murah; compiler tetap memilih rule, tapi tanpa sinyal per task.

- (+) Sekali setup.
- (−) B nyaris sama dengan A bila rulenya sama; perbedaan B vs A lalu hanya format/budget.

**Opsi c · Tunda B/D; pilot ulang hanya A** sampai Opsi a siap.

- (+) Tidak memboroskan kuota untuk kondisi yang belum bermakna.
- (−) Tidak ada data pembanding untuk hipotesis utama.

### Rekomendasi (draft)

Opsi c untuk pilot ulang berikutnya (A saja, setelah §3 diputuskan), sambil menyiapkan Opsi a dengan rule yang diambil dari `AGENTS.md` pada commit induk task tertua, satu task MPW per PR. B/D baru dijalankan setelah `validate` versi lanjut bisa memastikan `mpw context compile` menghasilkan konteks yang berbeda per task (hash konteks per trial sudah dicatat di `context_sha256`).

## 5. Keputusan owner sebelum pilot diulang

1. ~~Cara membuat soal (§3).~~ Diputuskan: kontrak antarmuka manual, dibekukan (PR #48).
2. `mpw_project` untuk B/D: Opsi a / b / c (§4).
3. Ukuran pilot: jumlah task, kondisi, ulangan yang muat di kuota (pilot 1: ±1,5–5,5 juta token per trial).
4. Folder data baru untuk pilot 2 (data pilot 1 tetap sebagai arsip; trial pr-39 dan pr-44 di sana tercatat dengan klasifikasi lama).
