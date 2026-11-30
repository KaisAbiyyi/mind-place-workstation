# MPW-WP19 · Mind Place integration

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Backlog |
| Prasyarat | [MPW-WP14](MPW-WP14.md) (#14), MP-R1-WP04 (repo Mind Place), MP-R1-WP05 (repo Mind Place) |
| Membuka | [MPW-WP20](MPW-WP20.md) (#20) |
| Resource lock | `mpw-integration (di repo Mind Place: lewat integration branch rilis)` |
| Environment | Cloud |
| Jalur tim | Owner · integrasi, eksperimen, agentic loop |
| Issue | #19 |
| Rancangan terkait | [Kontrak keselarasan (§2)](../design/alignment-contract.md), [Arsitektur (§3)](../design/architecture.md) |

## Scope

- Proposal CNF v1.1 (kind `rule`) di repo Mind Place.
- Adapter `MemoryPort` (curated store/curation ingest) dan `ArchivePort` (transkrip sesi sebagai source Mind Place, stable source identity).
- Mind Place menjalankan conformance suite MPW; mount UI MPW; tiap project jadi topic di Constellation.
- Mind Place tetap tidak menjalankan orkestrasi agent (owner decision 10 Nov 2026).

## Acceptance

- [ ] Evidence ref dari MPW tetap valid di Mind Place; conformance PASS.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
