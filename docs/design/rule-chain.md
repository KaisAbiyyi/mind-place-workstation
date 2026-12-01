# Rule chain

Plan §5. Kembali ke [indeks](../README.md).

- Tidak ada update, hanya create. Versi baru = node baru + `supersedes`.
- Clause ID atomik (`R-014`) supaya versi baru bisa mengganti satu clause dan reviewer bisa menyebut clause.
- Dua view:
  - **effective ruleset**: hasil kompilasi, dibaca agent;
  - **chain/history**: graph atau list, urut dari yang terakhir dibuat, dibaca rule-learning agent.
- Chain adalah DAG; fork diselesaikan dengan versi `fork-merge` atau pilihan owner.
- `kind` perubahan: `amend`, `editorial` (bukan sinyal belajar), `retract`.
- **Rule pinning:** saat claim, hash effective ruleset (project + task) dicatat; reviewer menilai terhadap versi itu.
- Rule chain per task mewarisi chain project pada versi yang di-pin. Template prompt CTA memakai mekanisme chain yang sama.

## Proyeksi (WP03)

- Rule = node `kind: rule`. Tanpa attr `task` ia rule project; dengan `attrs.task` = key task, ia rule task tersebut. `attrs.clause` = ID clause (`R-014`); `attrs.change` = `amend`, `editorial` atau `retract`.
- Versi baru = node baru lewat op `supersede` (edge dari yang baru ke yang lama).
- **Chain view:** semua rule dalam scope, urut created desc (urutan log), dengan edge `supersedes` / `superseded_by`, penanda `effective` dan `forked`.
- **Effective ruleset:** rule head, yaitu tidak di-retire, tidak di-supersede rule lain dalam scope, dan bukan `retract`. Fork (dua versi men-supersede rule yang sama) mempertahankan kedua head dan dilaporkan sampai ada versi `fork-merge` atau pilihan owner. Urutan: rule project dulu, lalu rule task, masing-masing menurut clause lalu key.
- **Hash** = `sha256:` atas project, task, dan semua rule efektif (key, clause, scope, title, summary, body, rev) dengan domain `mpw:ruleset:v1`. Hash ini yang di-pin saat claim (WP04).
