# Work packages

Plan §14. Kembali ke [indeks](../README.md).

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai.

| ID | Judul | Prasyarat | Status awal | Jalur | Issue |
| --- | --- | --- | --- | --- | --- |
| [MPW-WP01](MPW-WP01.md) | Repo bootstrap, ADR and CI | Repo KaisAbiyyi/mind-place-workstation dibuat owner | Ready | — | #1 |
| [MPW-WP02](MPW-WP02.md) | Record format v1 (CNF dialect), op log and verify gate | WP01 | Blocked | A | #2 |
| [MPW-WP03](MPW-WP03.md) | Store, projection and lane engine | WP02 | Blocked | A | #3 |
| [MPW-WP04](MPW-WP04.md) | Claims, leases, fencing and status machine | WP03 | Blocked | B | #4 |
| [MPW-WP05](MPW-WP05.md) | GitHub mirror | WP03, WP04 | Blocked | — | #5 |
| [MPW-WP06](MPW-WP06.md) | Agent CLI and worker contract | WP04 | Blocked | B | #6 |
| [MPW-WP07](MPW-WP07.md) | Context compiler v1 | WP03 | Blocked | A | #7 |
| [MPW-WP08](MPW-WP08.md) | Daemon, headless/copy-prompt runners, worktrees, hooks and Stop-gate | WP06, WP07 | Blocked | B | #8 |
| [MPW-WP09](MPW-WP09.md) | Interactive PTY sessions, persistence, resume and Orca adapter | WP08 | Blocked | B | #9 |
| [MPW-WP10](MPW-WP10.md) | Ledger and pace warnings | WP08 | Blocked | B | #10 |
| [MPW-WP11](MPW-WP11.md) | UI v1 read: home, project page, rule chain and lanes | WP03 | Blocked | C | #11 |
| [MPW-WP12](MPW-WP12.md) | UI v1 actions: task card, CTA dialog, terminal panel, template editor | WP08, WP21 | Blocked | C | #12 |
| [MPW-WP13](MPW-WP13.md) | Agentic loop: planner, reviewer, distiller and LlmClient | WP07, WP08 | Blocked | Owner | #13 |
| [MPW-WP14](MPW-WP14.md) | Lesson utility, eviction and contradiction lint | WP10, WP13 | Blocked | A | #14 |
| [MPW-WP15](MPW-WP15.md) | Skills manager | WP07 | Blocked | — | #15 |
| [MPW-WP16](MPW-WP16.md) | Notifications and Needs You inbox | WP08 | Blocked | C | #16 |
| [MPW-WP17](MPW-WP17.md) | Evaluation harness and experiment | WP10, WP13 | Blocked | Owner | #17 |
| [MPW-WP18](MPW-WP18.md) | Notion importer | WP03 | Blocked | — | #18 |
| [MPW-WP19](MPW-WP19.md) | Mind Place integration | WP14, MP-R1-WP04 (repo Mind Place), MP-R1-WP05 (repo Mind Place) | Backlog | Owner | #19 |
| [MPW-WP20](MPW-WP20.md) | Mobile companion | WP16, WP19, MP-R1-WP08 (repo Mind Place) | Backlog | — | #20 |
| [MPW-WP21](MPW-WP21.md) | UI v2 read: Workstation content for the Mind Place shell (mockup layout, UI2 style) | WP11 | Ready | C | #31 |
| [MPW-WP25](MPW-WP25.md) | Alur owner end-to-end: agent setup terisolasi, proyek dari folder apa pun, initiate, sesi, rules, Connections | WP10, WP12, WP15, WP16, WP21, WP24 | Ready | Owner | #56 |
| [MPW-WP26](MPW-WP26.md) | Deteksi otomatis akun agent dan profil per sesi | WP25 (mulai di atas PR #58, merge setelah PR itu) | Ready | Owner | #59 |

## Graf dependensi

```mermaid
flowchart TD
  WP01["WP01 · Repo bootstrap, ADR and CI"]
  WP02["WP02 · Record format v1 (CNF dialect), op log and verify gate"]
  WP03["WP03 · Store, projection and lane engine"]
  WP04["WP04 · Claims, leases, fencing and status machine"]
  WP05["WP05 · GitHub mirror"]
  WP06["WP06 · Agent CLI and worker contract"]
  WP07["WP07 · Context compiler v1"]
  WP08["WP08 · Daemon, headless/copy-prompt runners, worktrees, hooks and Stop-gate"]
  WP09["WP09 · Interactive PTY sessions, persistence, resume and Orca adapter"]
  WP10["WP10 · Ledger and pace warnings"]
  WP11["WP11 · UI v1 read: home, project page, rule chain and lanes"]
  WP12["WP12 · UI v1 actions: task card, CTA dialog, terminal panel, template editor"]
  WP13["WP13 · Agentic loop: planner, reviewer, distiller and LlmClient"]
  WP14["WP14 · Lesson utility, eviction and contradiction lint"]
  WP15["WP15 · Skills manager"]
  WP16["WP16 · Notifications and Needs You inbox"]
  WP17["WP17 · Evaluation harness and experiment"]
  WP18["WP18 · Notion importer"]
  WP19["WP19 · Mind Place integration"]
  WP20["WP20 · Mobile companion"]
  WP21["WP21 · UI v2 read: Workstation content for the Mind Place shell"]
  WP24["WP24 · Tauri 2 desktop shell"]
  WP25["WP25 · Alur owner end-to-end"]
  WP26["WP26 · Deteksi akun agent dan profil per sesi"]
  MPR1["MP-R1-WP04, MP-R1-WP05<br/>(repo Mind Place)"]
  MPR8["MP-R1-WP08<br/>(repo Mind Place)"]
  WP01 --> WP02
  WP02 --> WP03
  WP03 --> WP04
  WP03 --> WP05
  WP04 --> WP05
  WP04 --> WP06
  WP03 --> WP07
  WP06 --> WP08
  WP07 --> WP08
  WP08 --> WP09
  WP08 --> WP10
  WP03 --> WP11
  WP08 --> WP12
  WP11 --> WP21
  WP21 --> WP12
  WP07 --> WP13
  WP08 --> WP13
  WP10 --> WP14
  WP13 --> WP14
  WP07 --> WP15
  WP08 --> WP16
  WP10 --> WP17
  WP13 --> WP17
  WP03 --> WP18
  WP14 --> WP19
  WP16 --> WP20
  WP19 --> WP20
  WP10 --> WP25
  WP12 --> WP25
  WP15 --> WP25
  WP16 --> WP25
  WP24 --> WP25
  WP25 --> WP26
  MPR1 -.-> WP19
  MPR8 -.-> WP20
```

Garis putus-putus = ketergantungan lintas repo (track Mind Place).

## Label issue

| Label | Arti |
| --- | --- |
| `work-package` | Issue ini adalah satu WP dari plan |
| `status:ready` / `status:blocked` / `status:backlog` | Status awal saat issue dibuat; status live ada di board task |
| `env:cloud` / `env:local-windows` / `env:optional` | Lingkungan kerja yang dibutuhkan |
| `track:A-core` / `track:B-daemon` / `track:C-ui` / `track:owner` | Jalur tim ([team.md](../team.md)) |
