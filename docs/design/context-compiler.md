# Context compiler (anti-bengkak)

Plan §8. Kembali ke [indeks](../README.md).

Prinsip: chain untuk belajar, prompt hanya dapat hasil kompilasi. Chain tumbuh O(n), prompt tetap O(1).

1. **Budget token keras per peran** (awal: implementor ≤ ~2K token yang diinjeksi). Lebih → buang clause utilitas terendah.
2. **Materialisasi per worktree:** `CLAUDE.md`/`AGENTS.md`, rules, subset skills dan config MCP khusus task (gitignored).
3. **Clause terikat path** → `.claude/rules/*.md` dengan frontmatter `paths` (dimuat hanya saat file cocok disentuh). Codex/agy: difilter compiler.
4. **Metadata provenance** (id clause, hash, evidence) di komentar HTML: dihapus Claude Code sebelum injeksi, tidak makan token.
5. **Skills diaktifkan per task**, bukan per project (tiap skill di listing makan konteks tiap turn).
6. **Kirim sedikit, ambil kalau perlu:** brief berisi id clause + satu kalimat; detail via `mpw rule show`. CLI-first; MCP opsional.
7. **Injeksi tepat waktu** lewat hook `additionalContext` (maks 10.000 karakter per string).
8. **Output deterministik**, bagian statis di depan, brief task di akhir (prefix stabil untuk cache).
9. **Hand-off** pakai ringkasan + diff, bukan transkrip.
10. **Skor utilitas per clause**; utilitas rendah keluar dari set kompilasi (tetap di chain).
11. **Distilasi murah:** model kelas Haiku → maks 3 kandidat lesson per task dengan evidence, output terstruktur (`--json-schema` / `--output-schema`). Key deterministik menyatukan lesson yang sama. Promosi ke rule oleh model kelas planner.
12. **Lint kontradiksi:** dua clause aktif dengan edge `contradicts` ditolak compiler.

## Implementasi v1 (WP07)

Diterapkan `mpw-core::compiler` (kompilasi, murni) dan `mpw-core::materialize` (menulis ke worktree). Perintahnya `mpw context compile`.

**Budget dan ukuran.** Budget token yang diinjeksi per peran: implementor 2.000, reviewer 3.000, planner 4.000 (`--budget` menggantinya). Token **diperkirakan**, bukan di-tokenisasi: byte teks yang diinjeksi dibagi 3, dibulatkan ke atas, sengaja di sisi tinggi. Yang dihitung hanya teks yang sampai ke model: tanpa front matter, dan tanpa komentar HTML untuk Claude Code (yang membuangnya sebelum injeksi). Untuk Codex, yang membaca file apa adanya, komentar ikut dihitung. Budget berlaku untuk **seluruh** hasil, termasuk clause terikat path yang baru dimuat saat file cocok disentuh, jadi batasnya benar untuk kasus terburuk. Laporan memisahkan `tokens` (total) dan `always_tokens` (dimuat di awal). Daftar skill di listing tidak dihitung.

Bila clause tidak muat, clause dengan `utility` terendah dibuang dulu (seri: key yang lebih besar dulu) dan satu baris pemberitahuan menyebut jumlahnya. Bagian tetap (pengantar peran dan brief task) tidak menyusut; bila bagian itu saja melebihi budget, kompilasi gagal.

**Attrs rule yang dibaca compiler** (semuanya opsional; daftar dipisah koma):

| Attr | Arti |
| --- | --- |
| `roles` | `implementor`, `reviewer`, `planner`; tanpa attr = semua peran |
| `kinds` | jenis task (`attrs.kind` pada task) tempat rule berlaku |
| `paths` | glob (`*`, `**`, `?`; huruf, angka, `._-/` saja) |
| `utility` | angka; default 0,5; menentukan urutan pembuangan |

Task membaca `kind`, `paths` (path atau folder berakhiran `/`), `skills` dan `mcp` (nama slug). Filter menjaga rule bila relevansinya tidak bisa disingkirkan: task tanpa `kind` tetap mendapat rule berbatas `kinds`, dan task tanpa `paths` mendapat semua rule terikat path. Attr yang salah (peran, glob, utility) membuat kompilasi gagal, bukan diam-diam diabaikan.

**Penempatan file.**

| Agent | File | Catatan |
| --- | --- | --- |
| Claude Code | `.claude/rules/mpw.md` | Selalu dimuat: pengantar, rule, brief task |
| Claude Code | `.claude/rules/mpw-paths-<hash>.md` | Satu file per himpunan `paths`, dengan front matter `paths`; dimuat saat file cocok disentuh |
| Claude Code | `.claude/skills/<nama>/`, `.mcp.json` | Subset skill dan server MCP yang diminta task, disalin dari `.mindplace/skills/<nama>/` dan `.mindplace/mcp/<nama>.json` di checkout utama |
| Codex, `agy` | satu blok di `AGENTS.md` | Dibatasi penanda `mpw:begin` dan `mpw:end`; teks di luar blok milik proyek. Rule terikat path disaring dengan `paths` task, karena tidak ada lazy loading. Skill ke `.agents/skills/`; belum ada file MCP |

`CLAUDE.md` dan `AGENTS.md` milik repo tidak ditimpa. Claude Code memakai file `.claude/rules` karena rule tanpa `paths` dimuat seperti `CLAUDE.md`, tetapi tidak menyentuh file yang dilacak Git.

**Prefix stabil.** Baris pertama, pengantar peran dan daftar rule proyek sama untuk semua task satu peran; rule, hash ruleset dan kunci task yang bergantung task ada di akhir. Brief task selalu terakhir. Output tidak memuat waktu atau acak, urutan tetap (rule proyek dulu, lalu rule task, menurut clause lalu key), akhir baris LF. Input yang sama menghasilkan byte yang sama, juga bila urutan record di log berbeda.

**Pointer, bukan payload.** Tiap rule satu baris: `- R-001: satu kalimat`, maksimal 240 karakter; isi lengkap lewat `mpw rule show`. Teks dari log dibersihkan (karakter kontrol dibuang, penanda komentar HTML dibuang), supaya sebuah rule tidak bisa membuka komentar yang menyembunyikan rule lain atau memalsukan bagian `## Task`.

**Provenance.** Per rule: `<!-- mpw:rule key=... rev=... -->` (hanya untuk Claude Code). Per file: header dengan peran dan target, dan penutup `<!-- mpw:ruleset <hash> task=<key> -->`.

**Menulis ke worktree** (`--out <worktree>`). Tidak pernah menimpa file yang bukan tulisan MPW: file yang ada dan berbeda ditolak sebelum ada yang ditulis; file yang ditulis run sebelumnya tetapi lalu diedit juga ditolak; file yang tidak lagi dihasilkan dihapus kecuali sudah diedit. Daftar file ada di `.mindplace/runtime/materialized.json` (diabaikan Git). Path harus relatif dan polos, tanpa symlink. Menulis ke checkout utama ditolak. Folder hasil sebaiknya diabaikan Git di worktree; pengaturannya milik WP08, yang membuat worktree.

**Lint kontradiksi.** Dua rule efektif yang dihubungkan edge `contradicts` membuat kompilasi gagal. Lint yang lebih luas ada di WP14.

**Belum ada.** Konteks reviewer memakai ruleset saat ini, bukan versi yang di-pin saat claim (hash di-pin ada di `mpw task show`). Penghitung token sungguhan menggantikan perkiraan byte. Hook `additionalContext` dan injeksi tepat waktu (butir 7) menunggu WP08.

## Utilitas, eviction dan lint kontradiksi (WP14)

Diterapkan `mpw-core::utility` serta perintah CLI `mpw rule utility` dan `mpw rule lint`.

- **Skor utilitas deterministik per clause (`score_clause_utilities`):** dihitung tanpa jam/acak dari `attrs.utility` (default `0.5`), jumlah sitasi temuan review di ledger (`review_findings_by_clause`), temuan review WP13 (`P0`/`P1`/`P2`), serta peluruhan ringan untuk clause dorman pada dispatch bersih.
- **Eviction dari set kompilasi (`compile_with_utility`):** clause non-pinned dengan skor di bawah ambang (`0.2` default, `--eviction-threshold`) dibuang dari hasil kompilasi (`reason: "evicted"`), dan jika masih melewati budget token, clause berskor terendah dibuang berikutnya (`reason: "budget"`). Node rule tetap utuh di op log dan `rule_chain()`.
- **Lint `contradicts` (`lint_contradictions`):** melaporkan kontradiksi aktif langsung, kontradiksi diri sendiri, kontradiksi yang diwarisi melalui perubahan `editorial` saja (error), kontradiksi leluhur pasca-`amend`, duplikasi clause aktif (fork), serta edge `contradicts` basi (warning).
- **Dedup lesson deterministik (`deduplicate_lessons`):** menggabungkan kandidat lesson lintas task/run berdasarkan `deterministic_lesson_key`, menyatukan evidence serta cakupan secara independen terhadap urutan input, dan menandai kecocokan dengan rule aktif di chain.

## Skills manager (WP15)

Diterapkan `mpw-core::skills` dan perintah `mpw skill <command>`:

- **Fetch registry gratis & pin commit:** mengambil indeks JSON dari registry terbuka (`https://`, loopback `http://`, atau file lokal) maupun repositori Git ter-pin commit 40-hex, lalu mencatat commit, digest `sha256`, daftar berkas, serta label `trusted` di `.mindplace/skills.lock`.
- **Diff sebelum install/update:** `mpw skill diff` dan `mpw skill install`/`update` (tanpa `--apply`) menampilkan unified diff berkas sebelum mengubah `.mindplace/skills/<nama>/` atau `skills.lock`.
- **Install per project, aktif per task:** skill dipasang di `.mindplace/skills/<nama>/` tanpa menyentuh checkout utama, lalu diaktifkan khusus per task (`mpw skill activate <nama> --task <task>` atau `attrs.skills`). `mpw skill sync`, `mpw context compile --out`, dan dispatch daemon menulis hanya subset skill aktif ke lokasi agent di worktree task (`.claude/skills/` untuk Claude Code, `.agents/skills/` untuk Codex dan `agy`).
- **Rekomendasi skill dengan alasan:** `mpw skill recommend <task>` memberikan saran skill beserta alasan yang dapat diaudit (heuristik offline deterministik atau melalui `LlmClient` ber-schema).
