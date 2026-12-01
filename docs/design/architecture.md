# Arsitektur

Plan §3. Kembali ke [indeks](../README.md).

## Struktur repo

```text
mind-place-workstation/
  crates/mpw-core     # format, op log, ingest gate, lane dari DAG, compiler, ledger
  crates/mpw-daemon   # API lokal, runner/PTY, endpoint hooks, notifikasi
  crates/mpw-cli      # `mpw` untuk agent dan manusia
  crates/mpw-github   # mirror state volatil ke GitHub Issues, tarik status PR
  ui/                 # modul TS: mount(el, client)
  app/                # shell Tauri standalone (tipis)
  conformance/        # contract test untuk adapter
```

## Ports & adapters

Ports: `Store`, `MemoryPort` (baca/tulis curated), `ArchivePort` (transkrip sesi sebagai evidence), `Notifier`, `Runner`, `LlmClient`.

| Mode | Adapter |
| --- | --- |
| Standalone | File + SQLite |
| Di dalam Mind Place | Adapter ke `state.sqlite3`, pipeline curation, hosted tunnel |

Conformance suite dijalankan Mind Place terhadap adapternya (pola MP-PAR-01).

## Daemon-first

Pola daemon mengikuti Orca: daemon memegang sesi agent, jadi UI boleh ditutup tanpa membunuh agent. UI desktop, CLI, mobile dan (nanti) self-host semuanya klien daemon.
