# MPW-WP14 · Lesson utility, eviction and contradiction lint

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP10](MPW-WP10.md) (#10), [MPW-WP13](MPW-WP13.md) (#13) |
| Membuka | [MPW-WP19](MPW-WP19.md) (#19) (juga kondisi C penuh di MPW-WP17) |
| Resource lock | `mpw-compiler` |
| Environment | Cloud |
| Jalur tim | Jalur A · core, format, compiler |
| Issue | #14 |
| Rancangan terkait | [Context compiler (§8)](../design/context-compiler.md) |

## Scope

- Skor utilitas per clause dari ledger dan temuan review.
- Eviction dari set kompilasi (tetap di chain).
- Lint `contradicts`; dedup lesson via key deterministik.

## Acceptance

- [ ] Ukuran prompt tetap di bawah budget saat chain tumbuh (uji sintetis).

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
