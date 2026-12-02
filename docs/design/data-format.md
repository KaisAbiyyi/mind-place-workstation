# Format data (dialek CNF)

Plan §4. Kembali ke [indeks](../README.md).

## Op log

- Authority: `.mindplace/log/<session-ulid>.jsonl`, satu stream per sesi/penulis (prinsip shard CNF). Tidak ada konflik merge antar tiga developer.
- Record mengikuti CNF §5 (`op`, `key`, `kind`, `title`, `summary`, `attrs`, `evidence`, `base_rev`). Batas ukuran dan vocabulary tertutup sama.
- Pakai [JSON Schema WP02](../../crates/mpw-core/schema/cnf-record-v1.json) untuk bentuk record. Ingest gate juga memeriksa batas byte UTF-8, nilai evidence, dan keberadaan node serta `base_rev` di seluruh log project. Resolusi span ke arsip Mind Place mengikuti jalur integrasi WP19.
- Writer baru membentuk key dari title lewat `key_from_title`. Perubahan title berikutnya mempertahankan key yang sudah tersimpan.
- Satu sesi menulis satu file ULID kanonis (huruf kapital) dengan akhir baris LF. Batas 200 record per append dan 2.000 per sesi diterapkan saat menulis. Batas 64 shard pada pin CNF berlaku per generation upstream, sedangkan MPW menyimpan riwayat sesi lintas generation.

## Pemetaan konsep

| Konsep MPW | Representasi CNF |
| --- | --- |
| Clause rule | `kind: rule` (proposal CNF v1.1) |
| Task | `kind: task` |
| Lesson | `fact` / `decision` |
| Versi baru | edge `supersedes` |
| Dependensi task | edge `depends_on` |
| Bentrok | edge `contradicts` |

## Index SQLite dan proyeksi

`mpw-core::store::SqliteStore` menyimpan indeks yang dapat dibangun ulang dari op log (`.mindplace/index/mpw.sqlite3`, diabaikan Git). Log tetap satu-satunya authority; `rebuild` menghapus semua baris dan memproyeksikan ulang seluruh log dalam satu transaksi, sehingga hasilnya identik (`state_digest`).

- **Urutan:** record bernomor menurut urutan kanonis (ULID sesi, lalu baris). Record diterapkan menurut kausalitas: record menunggu sampai semua revisi yang dibutuhkannya ada, aturan yang sama dengan validasi parent. Di antara record yang siap, urutan kanonis menentukan.
- **Konflik:** tulis dengan `base_rev` yang tidak sama dengan revisi saat ini dicatat di tabel `conflicts` dan tidak diterapkan (seperti CNF §7). `upsert` ulang dengan `base_rev: 0` dan isi identik adalah no-op. `patch.attrs` menggabungkan key.
- **Proyek** = segmen topic pada key (`<project>/<kind>/<slug>`). Nama proyek = title node `<project>/topic/<project>` bila ada.
- **Task** (`kind: task`): `attrs.status` (`backlog`, `blocked`, `ready`, `local_gate`, `owner_gate`, `claimed`, `in_progress`, `review`, `done`), `attrs.importance` (angka, lebih besar lebih dulu), `attrs.github_issue` (nomor issue GitHub untuk [mirror WP05](tasks-and-board.md#mirror-ke-github-wp05), angka positif), `attrs.created` dan `attrs.completed` (`YYYY-MM-DD` atau `YYYY-MM-DDTHH:MM:SSZ`; bila kosong dipakai waktu ULID sesi pembuat). `depends_on`: `link` dari task ke prasyaratnya. Task tanpa `status` valid dilaporkan sebagai diabaikan, tidak ditempatkan di lane.
- **Rule** (`kind: rule`): lihat [rule chain](rule-chain.md#proyeksi-wp03).
- `depends_on` dan `supersedes` harus tetap DAG; `rebuild` menolak siklus dan mempertahankan state sebelumnya.

## Importer Notion (WP18)

`mpw import notion` (crate `mpw-import`) mengubah project Notion menjadi record op log. Masukannya **file**, bukan API Notion: tanpa token dan tanpa jaringan, dan file itu sendiri menjadi evidence record.

```text
mpw import notion --csv <ekspor.csv> --topic <id-project> [--rules <halaman-projects.md>]
                  [--title <nama>] [--columns status=State,...] [--status-map "Not started=blocked"]
                  [--allow-unresolved] [--write] [--verbose] [--project <dir>] [--json]
```

- **Dry run dulu.** Tanpa `--write` tidak ada yang ditulis. Penulisan ditolak selama laporan punya error. Setelah menulis, view dibuat ulang (`mpw views generate`), jadi hasilnya siap di-commit.
- **Masukan task:** ekspor CSV database task Notion (*Export → Markdown & CSV*). Kolom dikenali dari nama: `Name`/`Title`/`Task` (wajib), `Task ID`, `Status` (wajib), `Prerequisites`, `Importance`/`Priority`, `Summary`/`Description`, `Created`, `Completed`, `Environment`, `Resource Locks`. Nama lain dipilih dengan `--columns`. Kolom lain (mis. `Claim Owner`) diabaikan dan disebut di laporan; state claim volatil memang tidak diimpor.
- **Hasil per task:** `kind: task` dengan key `<topic>/task/<kode>` (kode `MPW-WP03` menjadi `mpw-wp03`; tanpa kolom kode, slug dari judul; key yang bentrok diberi akhiran hash dan dilaporkan). Attr: `status`, `importance`, `created`, `completed`, `task_id`, `environment`, `resource_locks`, `source: notion`.
- **Status** harus punya arti: nama status MPW (`Ready`, `In Progress`, `Done`, ...) plus `In review` dan `Completed`. Selain itu error sampai dipetakan dengan `--status-map`. Tidak ada tebakan. Task dengan prasyarat belum selesai sebaiknya dipetakan ke `blocked`, karena begitulah lane *Up next* bekerja.
- **Dependensi tidak boleh hilang.** Setiap referensi prasyarat dihitung. Kode task di sel relasi (tautan `(https://www.notion.so/...)` dibuang) menjadi link `depends_on`; kode yang tidak ada di ekspor (mis. `MP-R1-WP04`, repo lain) disimpan di attr `external_prerequisites`; sisanya adalah *unresolved* dan menjadi error kecuali `--allow-unresolved`. Sel relasi tanpa satu pun kode (relasi ke task yang judulnya tidak memuat kode) dicocokkan dengan judul task, dan sisanya dilaporkan sebagai *unresolved*, jadi tidak ada sel yang lenyap tanpa jejak. Tanpa kolom kode, semua prasyarat dicocokkan dengan judul task. Kata mirip kode di dalam judul (`ADR-001`) tampil sebagai prasyarat luar; itu terlihat di laporan dan tidak merusak apa pun. Siklus ditemukan di dry run.
- **Rule awal** dari ekspor Markdown halaman *Projects*: item daftar di bawah heading yang memuat `rule` atau `aturan` (atau `--rules-heading`). Item boleh diawali `R-014`; tanpa itu diberi `R-nnn` berikutnya. Key `<topic>/rule/r-014`. Halaman tanpa bagian rule adalah error, bukan "tidak ada rule". Rule yang sudah ada di log dengan teks berbeda dibiarkan (rule tidak diubah di tempat; tulis versi baru dengan `supersede`).
- **Aman diulang.** Task yang sama persis dilewati, yang berubah menjadi `patch` terhadap revisi terkini, link yang sudah ada tidak ditambah lagi, dan tidak ada yang dihapus. Akibatnya attr yang dihapus di ekspor berikutnya tidak dihapus dari log (patch hanya menggabungkan), dan dependensi yang dihapus di Notion tidak di-unlink; keduanya perlu `unlink`/`patch` manual. Task yang hanya ada di log dilaporkan.
- **Diperiksa sebelum ditulis.** Record baru diproyeksikan bersama log yang ada dan divalidasi sebagai CNF, jadi siklus, revisi salah, dan batas ukuran muncul di dry run.
- **Evidence.** `src` = `src:v1:` + hash SHA-256 seluruh file di bawah domain importer (`mpw:notion-import:v1`), `msg` = nomor record CSV (header = 0), `sha` = hash teks baris. Ini bukan identitas sumber Mind Place (WP19), jadi span belum bisa di-resolve ke arsip.
- **Batas.** Format sel relasi dan nama kolom mengikuti board *Mind Place · Execution Tasks* menurut AGENTS.md; ekspor sungguhan belum pernah dicoba. Satu file CSV maksimal 8 MiB dan 20.000 baris; log dipecah per 2.000 record.

## View

View yang dibaca manusia/agent: `.mindplace/views/*.md`, hasil generate dari op log.
Jalankan `mpw views generate` untuk menghasilkan satu view Markdown per sesi.
Pasangan log dan view dengan ULID yang sama bisa di-commit bersama tanpa perubahan
pada file sesi lain.

## CI repo project

GitHub Action `mpw verify`:

- file log lama tidak berubah (prefix byte sama),
- schema + ingest gate lolos,
- view sinkron,
- CODEOWNERS untuk rules.

Lihat [contoh konfigurasi action](../../.github/actions/verify/README.md).

## Keamanan repo publik

Teks task/issue/rules dari kontributor adalah data, bukan instruksi. Rules berlaku hanya setelah di-merge maintainer.
