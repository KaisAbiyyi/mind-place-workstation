# MPW-WP13 · Agentic loop: planner, reviewer, distiller and LlmClient

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP07](MPW-WP07.md) (#7), [MPW-WP08](MPW-WP08.md) (#8) |
| Membuka | [MPW-WP14](MPW-WP14.md) (#14), [MPW-WP17](MPW-WP17.md) (#17) |
| Resource lock | `mpw-loop` |
| Environment | Cloud |
| Jalur tim | Owner · integrasi, eksperimen, agentic loop |
| Issue | #13 |
| Rancangan terkait | [Agentic loop dan evaluasi (§10)](../design/agentic-loop-and-evaluation.md) |

## Scope

- Planner: tujuan → task + DAG + importance.
- Reviewer: prompt review; engine menegakkan implementor ≠ reviewer, merge di SHA, check hijau.
- Distiller (kelas Haiku): maks 3 kandidat lesson dengan evidence, output terstruktur; promosi oleh kelas planner.
- `LlmClient`: default CLI headless (langganan), API opsional. Executor minimal (P2) bila dosen mewajibkan.

## Acceptance

- [ ] Loop penuh Observe → Reflect berjalan untuk satu task contoh; menunggu konfirmasi batas requirement dosen.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
