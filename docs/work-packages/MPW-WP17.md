# MPW-WP17 · Evaluation harness and experiment

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP10](MPW-WP10.md) (#10), [MPW-WP13](MPW-WP13.md) (#13) |
| Membuka | — |
| Resource lock | `mpw-eval` |
| Environment | Local Windows |
| Jalur tim | Owner · integrasi, eksperimen, agentic loop |
| Issue | #17 |
| Rancangan terkait | [Agentic loop dan evaluasi (§10)](../design/agentic-loop-and-evaluation.md) |

## Scope

- Set task replay dari PR merged repo owner (reset ke parent commit; test sebagai oracle); split train/held-out.
- Kondisi A/B/C/D; model + effort dikunci; versi CLI dicatat; 3 ulangan.
- Statistik: Wilcoxon, McNemar, bootstrap CI 95%, kurva belajar. Laporan.
- Pilot ~10 task dulu. Kondisi C penuh butuh MPW-WP14.

## Acceptance

- [ ] Laporan pilot dengan data mentah dan skrip yang bisa diulang.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
