# Agentic loop dan evaluasi

Plan §10. Kembali ke [indeks](../README.md).

## Loop

Kode MPW sendiri; CLI agent = aktuator.

```mermaid
flowchart LR
  O[Observe<br/>board, hooks, CI, review] --> P[Plan<br/>decompose, DAG, importance]
  P --> A[Assemble<br/>compiler + budget]
  A --> X[Act<br/>dispatch]
  X --> M[Monitor<br/>hooks, checkpoint, Stop-gate]
  M --> E[Evaluate<br/>test + reviewer]
  E --> R[Reflect<br/>distilasi → lesson → rule chain]
  R --> P
```

## Prioritas implementasi

1. **P0:** outer loop; peran LLM via CLI headless (langganan). Catatan: `claude --bare` butuh API key, bukan langganan.
2. **P1:** abstraksi `LlmClient` supaya peran yang sama bisa via API bila dosen mewajibkan.
3. **P2:** executor minimal buatan sendiri (tool-use loop via API) sebagai runner cadangan dan bukti inner loop.
4. **P3:** runner PTY interaktif + adapter Orca.

## Eksperimen

Model + effort dikunci, versi CLI dicatat.

| Kondisi | Isi |
| --- | --- |
| A | Claude Code + file rules statis lengkap (cara sekarang) |
| B | Kompilasi MPW tanpa learning |
| C | Kompilasi + lessons |
| D (ablasi) | Seluruh chain di prompt |

- **Set task:** replay PR yang sudah merged dari repo owner (reset ke parent commit, test sebagai oracle). Lesson dipelajari dari set train, diukur di held-out.
- **Statistik:** berpasangan per task; Wilcoxon signed-rank (token, durasi), McNemar (pass/fail), bootstrap CI 95%, kurva belajar.
- **Hipotesis:** first-pass rate C naik seiring waktu sementara A datar; ukuran prompt tetap terbatas walau chain tumbuh.
- **Pilot:** ~10 task × 3 ulangan.

## Implementasi v1 (WP13)

- **`LlmClient` (`mpw-core::llm`, `mpw-core::ports`):**
  - Default (P0): `HeadlessCliLlmClient` menjalankan CLI langganan (`claude -p`, `codex exec --json`, `agy -p`), tidak pernah mengirim `--bare` ke Claude Code, membersihkan env sesi host, dan mendukung schema JSON terstruktur (`--json-schema` / `--output-schema`).
  - Opsional (P1): `HttpApiLlmClient` untuk Anthropic Messages dan OpenAI Chat Completions; mewajibkan `https://` kecuali loopback, menolak redirect, dan menyembunyikan `ApiKey` pada `Debug`.
  - P2 (executor minimal via API) belum diterapkan dan menunggu konfirmasi batas requirement dosen.
- **Planner (`mpw-core::planner`):** mengubah tujuan menjadi daftar task + DAG `depends_on` (divalidasi bebas siklus dengan Kahn sort) + skor `importance`. Plan dari tier di bawah planner otomatis diberi status `draft` (`status: backlog`, `plan_draft: true`).
- **Reviewer berbasis kapabilitas (`mpw-core::reviewer`):** tidak memakai allow-list nama model atau angka effort di kode. Profil reviewer dimuat dari konfigurasi `.mindplace/reviewers.json` (model, surface, effort opsional, `tier` setara/di atas Sonnet 5.5 High atau di bawah, sumber `qualification` wajib, dan flag `merge_authorized`). Menambahkan model/versi/effort baru cukup menambah entri konfigurasi. Engine menegakkan receipt lengkap (model persis, exact 40-hex head SHA, checklist per butir dengan evidence, temuan P0/P1/P2, `no_commits_in_pr: true`), pemisahan `implementor ≠ reviewer` dan penulis commit, serta memisahkan kelayakan review dari wewenang merge (`merge_authorized` + CI hijau + gate lokal/owner + tidak ada owner hold).
- **Distiller (`mpw-core::distiller`):** mengekstrak maksimal 3 kandidat lesson terstruktur dengan index evidence terverifikasi dan `deterministic_key` (`lesson:<topic>:<hash12>`). Promosi ke node CNF `rule` (baru atau `supersede` pada chain) hanya diizinkan oleh `AuthorTier::PlannerClass`.
- **Loop penuh (`mpw-core::agent_loop` + `mpw loop`):** menjalankan `Observe → Plan → Assemble → Act → Monitor → Evaluate → Reflect` terhadap op log CNF, SQLite index, claim store, dan context compiler sehingga rule yang dipromosikan langsung aktif pada siklus berikutnya.

## Harness evaluasi (WP17)

Crate `mpw-eval`, perintah `mpw eval`. Semua langkah lokal dan gratis kecuali `run`, satu-satunya yang memanggil agent dan memakai kuota.

```text
mpw eval init     --dir <data> --repo <path>      # tulis experiment.json (model dan effort sengaja kosong)
mpw eval build    --dir <data> [--limit 10]       # baca PR merged repo → taskset.json
mpw eval validate --dir <data>                    # replay tanpa agent: test harus gagal sebelum, lulus sesudah
mpw eval plan     --dir <data>                    # daftar trial: selesai, akan jalan, terblokir
mpw eval run      --dir <data> --execute <nama>   # JALANKAN AGENT; bisa dilanjut, --max-trials membatasi
mpw eval report   --dir <data> [--baseline A]     # tulis report.md dan summary.json dari data mentah
mpw eval reset    --baseline <proyek> --project <dir>   # hook C: salinan proyek MPW tanpa lesson
mpw eval learn    --project <dir> --trial <raw/trial> --task <task> --model <id>   # hook C: MEMANGGIL MODEL
```

`run` menolak berjalan kecuali `--execute` diisi nama eksperimen yang diketik ulang. Sebelum trial pertama, model, effort, perintah agent, jumlah ulangan, dan seed split dikunci (`meta.json`) bersama keluaran `--version` tiap CLI; melanjutkan run dengan pengaturan atau versi CLI berbeda ditolak.

### Set task

- Satu task = satu PR merged (judul `(#N)` squash atau `Merge pull request #N`). Agent mulai dari commit induk, mendapat judul + deskripsi PR sebagai penugasan, dan test PR disembunyikan.
- Oracle = file test yang ditambah atau diubah PR, dijalankan dari commit merge setelah agent selesai. File test ditimpa dari commit merge sebelum dinilai, sehingga agent tidak bisa lulus dengan melemahkan test. Perintah oracle diturunkan dari path (`crates/<c>/tests/<n>.rs` → `cargo test -p <c> --test <n>`, direktori dengan `package.json` → `npm test`) atau dari aturan `oracles` di `experiment.json`.
- PR tanpa file test terpisah (test inline di file sumber tidak bisa disembunyikan), tanpa perubahan sumber, atau tanpa perintah oracle dikeluarkan dan dicatat di `taskset.json` beserta alasannya.
- `validate` membuktikan oracle gagal di commit induk dan lulus di commit merge. Task yang tidak memenuhi dikeluarkan dari run.
- Split train/held-out deterministik dari `sha256(seed:merge_sha)`, tidak bergantung pada hasil task; kedua sisi dijamin tidak kosong. Urutan kronologis dipakai untuk kurva belajar.

### Kondisi dan urutan

Kondisi didefinisikan di `experiment.json` sebagai daftar perintah (`prepare` di worktree sebelum agent, `reset` di awal tiap ulangan, `learn` setelah trial **train**, tidak pernah setelah held-out). Kondisi A memakai file aturan statis yang sudah ada di repo; B dan D memakai `mpw context compile` (D dengan budget sangat besar); C sama dengan B ditambah lesson. Template mengirimkan C terblokir: model penyaring dan wewenang promosi lesson adalah keputusan owner. Kondisi dengan `requires` atau placeholder yang belum terisi dicatat sebagai terblokir di laporan; tidak pernah ditulis sebagai hasil.

#### Isolasi file aturan statis

`strip_static_rules` (per kondisi; template: `false` untuk A, `true` untuk B, C, D; tidak ada = `false`, jadi `experiment.json` lama tidak berubah) membuat kompilasi MPW **menggantikan** aturan statis, bukan menumpuk di atasnya.

1. Sebelum `prepare`, harness menghapus `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` (di kedalaman mana pun) dan `.claude/rules/` yang dilacak Git, hanya di worktree trial.
2. `context_sha256` mencakup berkas hasil `prepare` dan daftar path yang dihapus.
3. Berkas yang dihapus ditandai `skip-worktree`, jadi agent berada di commit yang sama dengan kondisi lain dan tidak melihatnya sebagai berkas terhapus.
4. `change.patch` (semua kondisi) tidak lagi memuat berkas hasil `prepare` yang tidak diubah agent.
5. Sebelum oracle, berkas yang dihapus dikembalikan dari commit induk, kecuali yang ditulis agent sendiri, sehingga test melihat repo yang sama di semua kondisi.

Kondisi yang di-strip ikut dikunci di `meta.json`, jadi tidak bisa diubah di tengah run. Batasan: agent masih bisa membaca berkas lama dari riwayat Git bila ia mencarinya, dan Claude Code juga memuat `CLAUDE.md` dari folder **induk** work directory, jadi beri `--work` di luar folder home.

#### Hook kondisi C

- `{learning_project}` = `<data>/projects/<kondisi>.r<ulangan>`: proyek MPW milik kondisi dan ulangan itu sendiri.
- `reset` menyalin `mpw_project` (baseline, hanya dibaca) ke `{learning_project}`. Baseline yang sudah berisi lesson ditolak. Folder yang tidak dibuat `reset` tidak disentuh; salinan lama dipindah ke `<dir>.before-reset-<n>`, tidak dihapus. Proyek owner tidak pernah ditulis, sehingga lesson C tidak bocor ke B dan D.
- `learn` membaca log oracle dan `change.patch` dari `raw/<trial>/`, memanggil distiller MPW (`mpw-core::distiller`), dan menulis `raw/<trial>/lessons.json`. Split dibaca dari hasil yang tercatat di `results.jsonl`: trial held-out ditolak. Distiller berjalan tanpa setting user, MCP, skill, atau tool yang menulis dan mengakses jaringan.
- Lesson baru menjadi rule di salinan itu hanya dengan `--promoter-tier planner` (pernyataan owner bahwa promosi diizinkan). **Tanpa flag itu C mengompilasi rule yang sama dengan B.** Clause selalu baru (`R-LEARN-…`), dan role atau glob yang tidak dikenal compiler dibuang. Lesson dikenali dari judulnya, bukan dari clause lama yang disebut model, sehingga dua lesson berbeda tidak saling menolak.
- Bila `learn` gagal (misalnya usage limit), run berhenti; perintah yang sama mengulang `learn` trial itu sebelum melanjutkan.
- Token distiller dicatat di `lessons.json` dan **tidak** masuk hitungan token trial di laporan.

Untuk mengaktifkan C: hapus `requires`, pilih `--model` di `learn`, tambahkan `"--promoter-tier", "planner"`.

#### Preset isolasi agent

Template menjalankan Claude Code dengan `--setting-sources project,local`, `--strict-mcp-config`, `--disable-slash-commands`, `--disallowedTools` untuk `gh` dan `git push`, serta `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` di `env`, sehingga setting, memory, MCP, dan skill milik mesin bukan variabel. `experiment.json` yang sudah ada tidak diubah.

Urutan: ulangan demi ulangan, train sebelum held-out, task paling lama dulu, dengan urutan kondisi berputar antar task supaya tidak ada kondisi yang selalu pertama. Prompt identik di semua kondisi; hanya berkas konteks di worktree yang berbeda (hash prompt dan konteks dicatat per trial).

### Data mentah

`results.jsonl` (satu baris per trial, ditambah saat selesai sehingga run bisa berhenti dan lanjut), `raw/<task>.<kondisi>.r<n>/` (prompt, output agent, log oracle), `taskset.json`, `meta.json`. Hasil `setup_error` (kegagalan harness, bukan agent) tidak masuk statistik dan dicoba ulang pada run berikutnya.

- **Penolakan provider = `setup_error`.** Bila output agent memuat error API terstruktur (Claude Code: `is_error: true` dengan `api_error_status` / `api_error` / `terminal_reason: "api_error"`; Codex: event `error` / `turn.failed` yang menyebut usage limit, rate limit, 5xx, atau autentikasi), trial dicatat `setup_error` dengan `api_error` (jenis, status HTTP, detail, waktu reset) dan catatan yang jelas; oracle tidak dijalankan. Hanya field terstruktur yang dibaca, bukan prosa agent. Token yang sudah terpakai tetap dicatat dan laporan menampilkannya terpisah. Gagal biasa tetap `failed`, timeout tetap `agent_timeout`.
- **Usage limit atau kredensial ditolak menghentikan run.** Run berhenti setelah trial itu, melaporkan waktu reset bila ada, dan trial tersebut diulang saat perintah yang sama dijalankan lagi.
- **Retry tidak mentok di sisa percobaan sendiri.** Sebelum trial (atau `validate`) membuat worktree, folder `<work>/<trial>` sisa run yang terputus dilepas dari `git worktree` dan dihapus; hanya folder dengan nama persis trial itu di dalam work directory harness. Raw data percobaan sebelumnya dipindah ke `raw/<trial>.attempt-<n>/`, tidak ditimpa.
- **Proses sisa agent dihentikan; perubahan agent disimpan.** Setelah agent selesai (dan sebelum checkout dihapus), proses yang executable-nya berada di dalam checkout trial itu (binary tes, daemon) dihentikan dan dicatat di `note`; proses lain tidak disentuh. Proses seperti itu sebelumnya mengunci file build sehingga oracle gagal dengan `LNK1104` (pilot 2, pr-39). Perubahan agent disimpan utuh di `raw/<trial>/change.patch` agar hasil bisa diperiksa ulang. Oracle yang tetap gagal dengan `LNK1104` dicatat `setup_error`, bukan `failed`.
- **Timeout menghentikan seluruh pohon proses.** Saat batas waktu habis, harness menghentikan perintah beserta semua proses yang dijalankannya (Windows: `taskkill /T /F`; Unix: process group sendiri). Sebelumnya hanya pembungkusnya yang mati (`npm.cmd` → `cmd.exe`), sehingga `node` tetap jalan sebagai yatim, memegang file, dan log oracle kosong (pilot 2 Haiku, pr-44).
- **Skor parsial (pilot 2).** Lulus/gagal per trial terlalu kasar untuk task besar: satu tes gagal dari delapan puluh tetap `failed`. `validate` kini mencatat *target* tiap task, yaitu tes tersembunyi yang gagal di parent commit dan lolos di merge commit (dibaca dari output test harness Rust dan Node), ke `taskset.json`. Setiap trial mencatat `targets_passed`/`targets_total`, dan laporan menampilkan rata-rata skor parsial per kondisi serta perbandingan berpasangannya (Wilcoxon, bootstrap). Tes yang sudah lolos sebelum PR tidak dihitung. Hasil lama tanpa skor diisi dari log `raw/` saat `report`, tanpa menulis ulang `results.jsonl`. Pass rate tetap metrik utama yang dicatat.
- **Cek kelengkapan kontrak.** `mpw eval check-contracts` mendaftar nama yang dipakai tes tersembunyi, belum ada di repo pada parent commit, dan muncul di file non-tes PR itu, tetapi tidak disebut di kontrak (identifier kode, `--flag`, dan key satu kata dalam string; komentar, copy UI, dan regex diabaikan). Item publik yang **baru dideklarasikan** PR (`pub fn`, `pub struct`, `export function`, …) juga diminta walau namanya sudah ada di base. Ini heuristik: field struct dan varian enum baru tidak dipindai, dan reviewer memutuskan apa yang ditambahkan.
- **Kontrak antarmuka (opsional, keputusan owner 2026-12-10).** File `contracts/<task>.md` di folder data berisi nama modul/file/signature/perintah yang dipakai test tersembunyi, tanpa assertion atau petunjuk implementasi. Kontrak ditinjau owner lalu dibekukan dengan `mpw eval freeze`, yang menulis `contracts.lock.json` (SHA-256 per file). Setelah itu `plan`/`run`/`report` menolak kontrak yang berubah, hilang, atau ditambah; kontrak yang belum dibekukan juga ditolak. Teks kontrak ditambahkan ke prompt di bawah judul `# Interface contract`; hash gabungan dicatat di `meta.json` (`contracts_sha256`) dan hash per task di setiap hasil trial (`contract_sha256`). Task tanpa kontrak tidak dijalankan bila set kontrak ada. `eval build` hanya menulis `taskset.json`, jadi tidak menyentuh kontrak.

Temuan pilot pertama dan proposal metodologi (DRAFT): [eval-pilot-1-findings.md](eval-pilot-1-findings.md).

### Statistik

Berpasangan per task terhadap baseline, dengan data yang sama selalu menghasilkan laporan yang sama (seed bootstrap tetap):

- McNemar eksak (dua sisi) pada pass/fail per task; task dianggap lulus bila lebih dari separuh ulangan lulus.
- Wilcoxon signed-rank (eksak bila n ≤ 25 tanpa ties, selain itu aproksimasi normal dengan koreksi ties dan kontinuitas; setara `scipy.stats.wilcoxon`) pada median token dan durasi per task.
- Bootstrap 95% persentil (10.000 resample atas task) untuk selisih rata-rata pass rate dan token.
- Kurva belajar: pass rate per task menurut urutan merge, dengan rata-rata kumulatif.
- Laporan juga menyebut p terkecil yang bisa dicapai Wilcoxon untuk jumlah task yang ada, supaya pilot dengan sedikit task tidak dibaca sebagai bukti.

Token mencakup input, cache read, cache write, dan output; trial gagal dan timeout tetap masuk supaya kondisi yang murah karena menyerah lebih awal tidak tampak lebih baik.
