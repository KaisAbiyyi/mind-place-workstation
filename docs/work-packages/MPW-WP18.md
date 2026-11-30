# MPW-WP18 · Notion importer

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP03](MPW-WP03.md) (#3) |
| Membuka | — |
| Resource lock | `mpw-import` |
| Environment | Cloud |
| Jalur tim | — |
| Issue | #18 |
| Rancangan terkait | [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

- Import project hub dan database task Notion ke format MPW (task, dependensi, status, rules halaman Projects sebagai rule awal).
- Mode dry-run dan laporan.

## Acceptance

- [ ] Import satu project nyata (mis. Mind Place) tanpa kehilangan dependensi.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
