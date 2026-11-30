# MPW-WP07 · Context compiler v1

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked |
| Prasyarat | [MPW-WP03](MPW-WP03.md) (#3) |
| Membuka | [MPW-WP08](MPW-WP08.md) (#8), [MPW-WP13](MPW-WP13.md) (#13), [MPW-WP15](MPW-WP15.md) (#15) |
| Resource lock | `mpw-compiler` |
| Environment | Cloud |
| Jalur tim | Jalur A · core, format, compiler |
| Issue | #7 |
| Rancangan terkait | [Context compiler (§8)](../design/context-compiler.md) |

## Scope

- Budget token per peran (implementor, reviewer, planner); filter relevansi role/paths/kind.
- Materialisasi per worktree: `CLAUDE.md`, `.claude/rules/*.md` dengan `paths`, `AGENTS.md` untuk Codex/agy; subset skills dan MCP.
- Provenance di komentar HTML; output deterministik, prefix statis di depan.
- Pointer, bukan payload (id clause + satu kalimat).

## Acceptance

- [ ] Ukuran konteks terukur per peran dan tidak melebihi budget; output byte-identik untuk input sama.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
