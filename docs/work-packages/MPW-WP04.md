# MPW-WP04 · Claims, leases, fencing and status machine

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP03](MPW-WP03.md) (#3) |
| Membuka | [MPW-WP05](MPW-WP05.md) (#5), [MPW-WP06](MPW-WP06.md) (#6) |
| Resource lock | `mpw-claims` |
| Environment | Cloud |
| Jalur tim | Jalur B · daemon, runner, hooks, ledger |
| Issue | #4 |
| Rancangan terkait | [Task dan board (§6)](../design/tasks-and-board.md) |

## Scope

- Status Ready → Claimed → In Progress → Review → Done, plus Blocked; transisi yang sah saja.
- Claim atomik: lease + heartbeat + fencing token (dispatch id); lease habis → Ready dengan catatan reclaim.
- Rule pinning: hash effective ruleset dicatat saat claim.
- State volatil di DB lokal, bukan commit.

## Acceptance

- [ ] Test race dua claim; dispatch basi tidak bisa menutup task; lease expiry.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
