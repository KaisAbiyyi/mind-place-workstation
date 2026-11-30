# Agentic loop dan evaluasi

Plan §10. Kembali ke [indeks](../README.md).

## Loop

Kode MPW sendiri; CLI agent = aktuator.

```mermaid
flowchart LR
  O[Observe<br/>board, hooks, CI, review] --> P[Plan<br/>decompose, DAG, importance]
  P --> A[Assemble<br/>compiler + budget]
  A --> X[Act<br/>dispatch]
  X --> M[Monitor<br/>hooks, checkpoint, Stop-gate]
  M --> E[Evaluate<br/>test + reviewer]
  E --> R[Reflect<br/>distilasi → lesson → rule chain]
  R --> P
```

## Prioritas implementasi

1. **P0:** outer loop; peran LLM via CLI headless (langganan). Catatan: `claude --bare` butuh API key, bukan langganan.
2. **P1:** abstraksi `LlmClient` supaya peran yang sama bisa via API bila dosen mewajibkan.
3. **P2:** executor minimal buatan sendiri (tool-use loop via API) sebagai runner cadangan dan bukti inner loop.
4. **P3:** runner PTY interaktif + adapter Orca.

## Eksperimen

Model + effort dikunci, versi CLI dicatat.

| Kondisi | Isi |
| --- | --- |
| A | Claude Code + file rules statis lengkap (cara sekarang) |
| B | Kompilasi MPW tanpa learning |
| C | Kompilasi + lessons |
| D (ablasi) | Seluruh chain di prompt |

- **Set task:** replay PR yang sudah merged dari repo owner (reset ke parent commit, test sebagai oracle). Lesson dipelajari dari set train, diukur di held-out.
- **Statistik:** berpasangan per task; Wilcoxon signed-rank (token, durasi), McNemar (pass/fail), bootstrap CI 95%, kurva belajar.
- **Hipotesis:** first-pass rate C naik seiring waktu sementara A datar; ukuran prompt tetap terbatas walau chain tumbuh.
- **Pilot:** ~10 task × 3 ulangan.
