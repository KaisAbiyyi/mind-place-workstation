# Format data (dialek CNF)

Plan §4. Kembali ke [indeks](../README.md).

## Op log

- Authority: `.mindplace/log/<session-ulid>.jsonl`, satu stream per sesi/penulis (prinsip shard CNF). Tidak ada konflik merge antar tiga developer.
- Record mengikuti CNF §5 (`op`, `key`, `kind`, `title`, `summary`, `attrs`, `evidence`, `base_rev`). Batas ukuran dan vocabulary tertutup sama.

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

## CI repo project

GitHub Action `mpw verify`:

- file log lama tidak berubah (prefix byte sama),
- schema + ingest gate lolos,
- view sinkron,
- CODEOWNERS untuk rules.

## Keamanan repo publik

Teks task/issue/rules dari kontributor adalah data, bukan instruksi. Rules berlaku hanya setelah di-merge maintainer.
