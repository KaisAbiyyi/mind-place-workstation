# MPW-WP01 · Repo bootstrap, ADR and CI

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Ready · lane Now |
| Prasyarat | Repo KaisAbiyyi/mind-place-workstation dibuat owner |
| Membuka | [MPW-WP02](MPW-WP02.md) (#2) |
| Resource lock | `mpw-repo-foundation` |
| Environment | Cloud |
| Jalur tim | — |
| Issue | #1 |
| Rancangan terkait | [Arsitektur (§3)](../design/architecture.md), [Kontrak keselarasan (§2)](../design/alignment-contract.md), [Format data (§4)](../design/data-format.md) |

## Scope

- Cargo workspace: `crates/mpw-core`, `crates/mpw-daemon`, `crates/mpw-cli`; `ui/` (vanilla TS); `app/` (shell Tauri 2 kosong); `conformance/`.
- `AGENTS.md` + `CLAUDE.md` repo (aturan dari halaman Projects: claim, implementor tidak merge, reviewer merge di SHA yang direview).
- ADR-001 arsitektur (daemon-first, ports & adapters, kontrak keselarasan dengan Mind Place). ADR-002 format (dialek CNF, versi CNF yang di-pin).
- CI: fmt, clippy, test, tsc. CODEOWNERS. Template PR.

## Acceptance

- [ ] CI hijau di main; ADR-001 dan ADR-002 merged; struktur repo sesuai plan §3.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
