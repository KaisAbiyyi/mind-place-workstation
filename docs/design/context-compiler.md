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
