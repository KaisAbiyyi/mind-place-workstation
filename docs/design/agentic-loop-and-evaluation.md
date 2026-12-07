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

## Implementasi v1 (WP13)

- **`LlmClient` (`mpw-core::llm`, `mpw-core::ports`):**
  - Default (P0): `HeadlessCliLlmClient` menjalankan CLI langganan (`claude -p`, `codex exec --json`, `agy -p`), tidak pernah mengirim `--bare` ke Claude Code, membersihkan env sesi host, dan mendukung schema JSON terstruktur (`--json-schema` / `--output-schema`).
  - Opsional (P1): `HttpApiLlmClient` untuk Anthropic Messages dan OpenAI Chat Completions; mewajibkan `https://` kecuali loopback, menolak redirect, dan menyembunyikan `ApiKey` pada `Debug`.
  - P2 (executor minimal via API) belum diterapkan dan menunggu konfirmasi batas requirement dosen.
- **Planner (`mpw-core::planner`):** mengubah tujuan menjadi daftar task + DAG `depends_on` (divalidasi bebas siklus dengan Kahn sort) + skor `importance`. Plan dari tier di bawah planner otomatis diberi status `draft` (`status: backlog`, `plan_draft: true`).
- **Reviewer berbasis kapabilitas (`mpw-core::reviewer`):** tidak memakai allow-list nama model atau angka effort di kode. Profil reviewer dimuat dari konfigurasi `.mindplace/reviewers.json` (model, surface, effort opsional, `tier` setara/di atas Sonnet 5.5 High atau di bawah, sumber `qualification` wajib, dan flag `merge_authorized`). Menambahkan model/versi/effort baru cukup menambah entri konfigurasi. Engine menegakkan receipt lengkap (model persis, exact 40-hex head SHA, checklist per butir dengan evidence, temuan P0/P1/P2, `no_commits_in_pr: true`), pemisahan `implementor ≠ reviewer` dan penulis commit, serta memisahkan kelayakan review dari wewenang merge (`merge_authorized` + CI hijau + gate lokal/owner + tidak ada owner hold).
- **Distiller (`mpw-core::distiller`):** mengekstrak maksimal 3 kandidat lesson terstruktur dengan index evidence terverifikasi dan `deterministic_key` (`lesson:<topic>:<hash12>`). Promosi ke node CNF `rule` (baru atau `supersede` pada chain) hanya diizinkan oleh `AuthorTier::PlannerClass`.
- **Loop penuh (`mpw-core::agent_loop` + `mpw loop`):** menjalankan `Observe → Plan → Assemble → Act → Monitor → Evaluate → Reflect` terhadap op log CNF, SQLite index, claim store, dan context compiler sehingga rule yang dipromosikan langsung aktif pada siklus berikutnya.
