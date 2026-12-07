# Ledger, limit dan pace

Plan §9. Kembali ke [indeks](../README.md).

## Ledger per dispatch

Ledger SQLite disimpan di `.mindplace/runtime/ledger.sqlite3` dengan satu
baris per dispatch. Entri menyimpan akun, provider, role, waktu dan durasi,
jumlah turn, token input/cache-read/cache-creation/output, estimasi biaya,
rework, temuan review per clause, hasil CI pertama, dan hash konteks. Hash
mencakup berkas hasil kompilasi konteks dan checklist acceptance.

## Sumber data

- Transkrip Claude Code menghitung usage setiap ID pesan assistant sekali.
  Turn berasal dari pesan user di luar balasan tool dan pesan sintetis.
- Output JSON dan stream JSON `claude -p` menggunakan total pada event
  `result`, termasuk rincian per model dan biaya jika tersedia.
- `codex exec --json` menjumlahkan usage pada event `turn.completed`.
- `agy` membaca field usage JSON yang tersedia. Data usage kosong disimpan
  sebagai `null`, sehingga dapat dibedakan dari token bernilai nol.

Daemon mengisi ledger dari output runner headless ketika proses keluar.
Impor manual menggunakan dispatch yang sudah ada. Berkas review opsional
menerima `review_findings_by_clause` dan `first_pass_ci`.

```text
mpw ledger show <dispatch> --json
mpw ledger list --source claude-a --limit 20
mpw ledger stats --source claude-a --json
mpw ledger ingest <dispatch> --provider claude --source claude-a --file transcript.jsonl
```

## Pace

Atur tarif dan kuota lokal dalam `.mindplace/ledger.json`. Contoh berikut
menggunakan angka ilustratif dan waktu reset dalam epoch milidetik UTC.
Tarif dalam USD per satu juta token. Ledger memakai biaya yang dilaporkan
provider bila tersedia. Kunci model `*` menyediakan tarif default untuk
provider tersebut.

```json
{
  "rates": {
    "claude": {
      "*": {
        "input_per_million": 2,
        "cache_read_per_million": 0.2,
        "cache_creation_per_million": 2.5,
        "output_per_million": 8
      }
    }
  },
  "quotas": {
    "claude-a": {
      "remaining_weekly_budget": 20,
      "reset_at_ms": 1797206400000
    }
  }
}
```

Pace aman adalah sisa kuota mingguan dibagi jumlah hari hingga reset, termasuk
pecahan hari. Burn harian menggunakan biaya dispatch 24 jam terakhir untuk
sumber itu. Untuk kuota dengan satuan lain, isi juga `daily_burn` dari tracker
lokal dalam satuan kuota per hari. Peringatan kuning mulai dari 80% pace aman
dan merah ketika burn melampaui pace aman. Peringatan bersifat informasional.
Override mencatat waktu, identitas, alasan, dan kondisi pace saat itu.

```text
mpw pace status --source claude-a --json
mpw pace override claude-a --by Alvin --reason "verifikasi terjadwal"
```
