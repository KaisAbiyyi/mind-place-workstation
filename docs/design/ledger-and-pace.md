# Ledger, limit dan pace

Plan §9. Kembali ke [indeks](../README.md).

## Ledger per dispatch

Token input/cached/output, perkiraan biaya, turn, durasi, siklus rework, temuan review per clause, lolos CI percobaan pertama, hash konteks.

## Sumber data

- Transkrip Claude Code (path dari hook),
- `claude -p --output-format json`,
- event `codex exec --json`,
- `agy`: best-effort.

## Pace

Pace per sumber (Claude A, Claude B, Antigravity): hijau/kuning/merah, tidak pernah memblokir, override dicatat. Rekomendasi sumber dengan headroom terbesar.

Pace = sisa kuota mingguan ÷ hari sampai reset.
