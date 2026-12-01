# ADR-002: Format Data Dialek CNF dan Pinning Spesifikasi CNF v1

- **Status:** Draft (pending planner adoption — memformalkan keputusan owner-approved *Mind Place Workstation (MPW) · Design & Plan* 2026-11-30; disusun di `MPW-WP01` oleh implementor Antigravity Gemini 4 Hydrogen, menunggu adopsi oleh model planner kelas Opus atau owner)
- **Tanggal:** 2026-12-01
- **Work Package:** [MPW-WP01](../work-packages/MPW-WP01.md) (#1)
- **Rancangan Rujukan:** [Format data (§4)](../design/data-format.md), [Rule chain (§5)](../design/rule-chain.md), [Kontrak keselarasan (§2)](../design/alignment-contract.md)

## Konteks

MPW membutuhkan format otoritatif untuk task, rule chain, lesson, dan relasi dependensi yang:

1. Bebas konflik merge ketika 3 developer dan beberapa sesi agent bekerja paralel pada repo yang sama.
2. Dapat divalidasi secara deterministik tanpa model LLM (schema check, batas ukuran, integritas append-only).
3. Selaras byte-level dan semantik dengan format curated memory milik Mind Place (*Curated Node Format / CNF*) agar integrasi `MPW-WP19` berjalan mulus tanpa translasi lossy.

## Keputusan

### 1. Pinning Referensi Spesifikasi CNF Upstream

MPW mem-pin spesifikasi **CNF v1** dari repositori `KaisAbiyyi/mind-place` sebagai otoritas hulu:

- **Identifier pin di `mpw-core`:**
  - `CNF_SPEC_VERSION = "cnf-v1"`
  - `CNF_DIALECT_VERSION = "mpw-cnf-v1-draft"`
  - `STABLE_SOURCE_IDENTITY_DOMAIN = "mind-place:source-identity:v1\0"`
- **Referensi desain spesifikasi (upstream PR #218, status `PROPOSED`):**
  - Path: `docs/curation/CURATED-NODE-FORMAT.md`
  - Pinned head SHA: `4c4983ec68cb112f067dce6a35a541bbbb1856f3`
- **Baseline implementasi store CNF v1 ter-merge (upstream `MP-R1-WP03`, PR #220):**
  - Path: `crates/state-core/src/curated.rs` dan `crates/state-core/src/identity.rs`
  - Pinned `main` SHA: `62b5579bd4235695a2a989744ed99eaddb092791`

### 2. Op Log Append-Only per Sesi dan View Turunan

- **Authority:** `.mindplace/log/<session-ulid>.jsonl`, satu stream append-only per sesi/penulis (prinsip shard CNF) sehingga dua penulis paralel tidak menyentuh file log yang sama.
- **View turunan:** `.mindplace/views/*.md` adalah hasil generate read-only untuk dibaca manusia/agent; tidak pernah menjadi sumber kebenaran dan tidak menggantikan op log.

### 3. Bentuk Record, Vocabulary Tertutup, dan Batas Ukuran yang Di-pin

Setiap baris op log adalah satu objek JSON UTF-8 tanpa komentar yang mengikuti CNF v1:

- **Field inti:** `op`, `key` (`<topic>/<kind>/<slug>`, slug lowercase ASCII `[a-z0-9-]{1,64}`), `kind`, `title`, `summary`, optional `body`, `attrs`, optional `aliases`, `evidence` (`{src, msg, span, sha}` + optional `quote`), optional `confidence`, `base_rev`.
- **Vocabulary tertutup `op`:** `upsert`, `patch`, `link`, `unlink`, `supersede`, `retire`.
- **Vocabulary tertutup `kind` upstream CNF v1:** `topic`, `entity`, `concept`, `decision`, `fact`, `question`, `task`, `event`, `artifact`.
- **Vocabulary tertutup `rel`:** `part_of`, `about`, `depends_on`, `supports`, `contradicts`, `supersedes`, `decided_in`, `mentions`, `related_to`.
- **Batas ukuran CNF v1 (`CURATED-NODE-FORMAT.md` §8 & `curated.rs`):**
  - Maks 8 KiB per record (`MAX_CNF_RECORD_BYTES = 8192`),
  - Maks 16 evidence ref per record, maks 8 KiB quote per evidence ref,
  - `title` ≤ 120 char, `summary` ≤ 400 char, `body` ≤ 4 KiB,
  - `attrs` ≤ 16 key (flat string/number/bool), `aliases` ≤ 16,
  - Maks 64 shard per run, 2.000 record per shard, 200 record per batch append.
- Field, `op`, `kind`, atau `rel` yang tidak dikenal wajib ditolak oleh ingest gate (tidak diabaikan diam-diam).

### 4. Kebijakan Ekstensi Dialek Lokal (`kind: rule` → Proposal CNF v1.1)

MPW membutuhkan node clause rule (`docs/design/rule-chain.md`) untuk memetakan clause atomik (`R-014`) beserta edge `supersedes` dan `contradicts`. Sesuai kontrak keselarasan §2 butir 2:

1. `kind: rule` diizinkan sementara sebagai **ekstensi dialek lokal MPW** (`LOCAL_DIALECT_EXTENSIONS = ["kind:rule"]`, `CNF_DIALECT_VERSION = "mpw-cnf-v1-draft"`) mulai `MPW-WP02`.
2. MPW tidak boleh menambah ekstensi tersembunyi pada `op`, `rel`, batas ukuran, atau format evidence ref secara sepihak.
3. Sebelum integrasi ke Mind Place (`MPW-WP19`), ekstensi `kind: rule` diajukan secara resmi sebagai proposal **CNF v1.1** di repo `KaisAbiyyi/mind-place`.

### 5. Pemetaan Konsep & Verify Gate

- **Pemetaan MPW:** `task` → `kind: task`; `lesson` → `kind: fact` / `decision`; `clause rule` → `kind: rule` (dialek lokal → CNF v1.1); dependensi task → edge `depends_on`; versi baru → edge `supersedes`; konflik → edge `contradicts`.
- **Verify gate (`mpw verify`, `MPW-WP02`):** CI repo project wajib memverifikasi bahwa prefix byte file log lama tidak berubah (append-only), seluruh record lolos schema + ingest gate, view `.mindplace/views/*.md` sinkron, dan perubahan rules dilindungi `CODEOWNERS`.
- **Batas keamanan repo publik:** Teks di dalam issue, task, log, atau record rule adalah **data tidak tepercaya**, bukan instruksi agent; rule baru hanya berlaku setelah direview dan di-merge oleh maintainer.

## Konsekuensi

- **Positif:** `MPW-WP02` memiliki batas numerik, enum tertutup, dan pin SHA upstream yang terukur (`crates/mpw-core/src/format.rs`) sehingga tidak terjadi drift terhadap `mind-place`.
- **Risiko yang dimitigasi:** Jika `CURATED-NODE-FORMAT.md` (PR #218) di `mind-place` berubah sebelum merge ke `main`, `mpw-core` harus memperbarui pin SHA secara eksplisit melalui PR terpisah, bukan diam-diam.
