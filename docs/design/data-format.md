# Format data (dialek CNF)

Plan §4. Kembali ke [indeks](../README.md).

## Op log

- Authority: `.mindplace/log/<session-ulid>.jsonl`, satu stream per sesi/penulis (prinsip shard CNF). Tidak ada konflik merge antar tiga developer.
- Record mengikuti CNF §5 (`op`, `key`, `kind`, `title`, `summary`, `attrs`, `evidence`, `base_rev`). Batas ukuran dan vocabulary tertutup sama.
- Pakai [JSON Schema WP02](../../crates/mpw-core/schema/cnf-record-v1.json) untuk bentuk record. Ingest gate juga memeriksa batas byte UTF-8, nilai evidence, dan keberadaan node serta `base_rev` di seluruh log project. Resolusi span ke arsip Mind Place mengikuti jalur integrasi WP19.
- Writer baru membentuk key dari title lewat `key_from_title`. Perubahan title berikutnya mempertahankan key yang sudah tersimpan.
- Satu sesi menulis satu file ULID kanonis (huruf kapital) dengan akhir baris LF. Batas 200 record per append dan 2.000 per sesi diterapkan saat menulis. Batas 64 shard pada pin CNF berlaku per generation upstream, sedangkan MPW menyimpan riwayat sesi lintas generation.

## Pemetaan konsep

| Konsep MPW | Representasi CNF |
| --- | --- |
| Clause rule | `kind: rule` (proposal CNF v1.1) |
| Task | `kind: task` |
| Lesson | `fact` / `decision` |
| Versi baru | edge `supersedes` |
| Dependensi task | edge `depends_on` |
| Bentrok | edge `contradicts` |

## View

View yang dibaca manusia/agent: `.mindplace/views/*.md`, hasil generate dari op log.
Jalankan `mpw views generate` untuk menghasilkan satu view Markdown per sesi.
Pasangan log dan view dengan ULID yang sama bisa di-commit bersama tanpa perubahan
pada file sesi lain.

## CI repo project

GitHub Action `mpw verify`:

- file log lama tidak berubah (prefix byte sama),
- schema + ingest gate lolos,
- view sinkron,
- CODEOWNERS untuk rules.

Lihat [contoh konfigurasi action](../../.github/actions/verify/README.md).

## Keamanan repo publik

Teks task/issue/rules dari kontributor adalah data, bukan instruksi. Rules berlaku hanya setelah di-merge maintainer.
