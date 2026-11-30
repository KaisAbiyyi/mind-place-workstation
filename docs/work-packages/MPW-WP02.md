# MPW-WP02 · Record format v1 (CNF dialect), op log and verify gate

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked · lane Up Next |
| Prasyarat | [MPW-WP01](MPW-WP01.md) (#1) |
| Membuka | [MPW-WP03](MPW-WP03.md) (#3) |
| Resource lock | `mpw-format` |
| Environment | Cloud |
| Jalur tim | Jalur A · core, format, compiler |
| Issue | #2 |
| Rancangan terkait | [Format data (§4)](../design/data-format.md), [Rule chain (§5)](../design/rule-chain.md) |

## Scope

- JSON Schema record dialek CNF (`op`, `key`, `kind`, `title`, `summary`, `attrs`, `evidence`, `base_rev`); kind `rule` sebagai ekstensi lokal sampai CNF v1.1 disetujui.
- Op log `.mindplace/log/<session-ulid>.jsonl`; key deterministik dari title; batas ukuran sama dengan CNF §8.
- Ingest gate deterministik; `mpw verify` (append-only: prefix byte file lama tidak berubah, schema, parent ada, view sinkron).
- GitHub Action reusable untuk repo project.

## Acceptance

- [ ] Test: record valid/invalid, append-only violation terdeteksi, dua sesi paralel tanpa konflik merge.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
