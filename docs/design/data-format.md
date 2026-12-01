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
