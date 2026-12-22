# MPW-WP26 · Deteksi otomatis akun agent dan profil per sesi

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Ready: K1 sudah diputuskan (§2) dan implementasi boleh dimulai |
| Prasyarat mulai | [MPW-WP25](MPW-WP25.md) di [PR #58](https://github.com/KaisAbiyyi/mind-place-workstation/pull/58), head `d5381d35f24e8a438779b60d229e0049063a4c37`. Pengecualian owner 2026-12-22: tidak perlu menunggu PR itu di-merge. |
| Prasyarat merge | PR #58 sudah di `main`, dan owner gate §10 `PASS` |
| Membuka | Pemakaian harian dengan lebih dari satu akun Claude Code |
| Resource lock | `mpw-agent-accounts` (baru), plus `mpw-ui`, `mpw-daemon` |
| Environment | Local Windows (implementasi) + **Owner gate** (§10) |
| Jalur tim | Owner |
| Issue | #59 |
| Rancangan terkait | [Runner dan sesi](../design/runners-and-sessions.md), [MPW-WP25 §2.3 dan §4.2](MPW-WP25.md) |

Nama di §5–§6 mengikuti kode PR #58 di head di atas. Bila PR #58 berubah sebelum di-merge, implementor mengambil perubahan itu ke branch-nya, menyesuaikan nama, dan mencatatnya di PR. Review dan owner gate dijalankan di head SHA sesudahnya.

## 1. Tujuan

Owner sudah login ke lebih dari satu akun Claude Code (folder `.claude` dan `.claude-b`, di sini disebut akun **A** dan **B**) dan ke Antigravity (`agy`). WP25 hanya mengenal satu login Claude, yaitu profil `default` di `MPW_HOME`, jadi akun kedua tidak bisa dipakai di Mind Place.

Hasil yang diminta:

1. Setup memberi tahu akun Claude yang ditemukan di mesin dan menawarkan **Login terpisah** untuk masing-masing. Owner login sekali per akun, di terminal resmi provider.
2. Tiap akun Claude punya profil terisolasi sendiri di `MPW_HOME`. Login, pengaturan, dan riwayat di terminal tidak dipakai dan tidak berubah.
3. Owner memilih akun per sesi dan saat perencanaan inisialisasi; pilihan terakhir diingat per proyek.
4. Sesi yang dilanjutkan (resume) selalu memakai akun yang sama dengan saat dimulai.

## 2. Keputusan owner

**K1 (diputuskan 2026-12-22): hanya login terpisah.** Ini sejalan dengan permintaan 2026-12-18, "yang wajib terpisah hanya login" (WP25 §1 butir 5).

| | **Dipilih: login terpisah** | Ditolak: pakai folder login yang ada |
| --- | --- | --- |
| Login baru | Sekali per akun | Tidak perlu |
| Hubungan dengan terminal | Terpisah | Login, pengaturan, riwayat, dan MCP dibagi |
| Mode izin | Pengaturan pribadi dari folder terminal tidak ikut | Aturan `allow`, hook, dan `CLAUDE.md` pribadi ikut berlaku |
| Logout dari MPW | Hanya di MPW | Terminal ikut logout |

Pilihan yang ditolak tidak dibangun, juga tidak sebagai opsi tersembunyi. Menyalin login dari folder A atau B tetap dilarang (P3).

**K2 (daftar MCP untuk akun yang dipakai bersama): tidak berlaku**, karena tidak ada akun Claude yang dipakai bersama.

**Mulai implementasi (diputuskan 2026-12-22): sekarang, di atas PR #58.** Merge tetap menunggu PR #58.

## 3. Fakta yang diperiksa (2026-12-22)

Windows 11, `claude` 2.1.353, `agy` 1.6.1. Tidak ada login, logout, atau file login yang dibuka. Uji lokasi file dijalankan di home palsu yang kosong, bukan di akun asli.

| # | Fakta | Bukti | Akibat |
| --- | --- | --- | --- |
| F1 | `claude auth status` melaporkan folder A dan B sama-sama login; `agy login --status` exit 0. | Dijalankan di mesin owner. Bahwa keduanya akun berbeda berasal dari pemeriksaan sesi pemberi tugas; spec ini tidak menampilkan identitasnya. | Deteksi lewat perintah resmi bisa dipakai. |
| F2 | **`CLAUDE_CONFIG_DIR=~/.claude` tidak sama dengan variabel yang tidak diset.** Tanpa variabel, `.claude.json` dibaca dan ditulis di `~/.claude.json`. Dengan variabel, di `~/.claude/.claude.json`. | `claude mcp add --scope user` menulis ke dua file berbeda, dan server di satu sisi tidak terlihat dari sisi lain. | Saat **menanyai** `.claude`, variabel harus dihapus (D3). Bila diisi, F4 membuat `.claude.json` kedua di dalam folder terminal owner. |
| F3 | Login A terbaca di kedua cara, dan `configDirectory` yang dilaporkan sama. | `claude auth status` dengan dan tanpa variabel. | Jawaban status **tidak bisa** mendeteksi kesalahan F2. Env proses deteksi harus diuji langsung. |
| F4 | `claude auth status` **menulis** ke folder yang ditanya: `.claude.json` dan `backups/`, juga bila folder kosong atau belum ada. | Folder uji kosong terisi setelah perintah status. | Jangan menanyai folder yang belum tentu milik Claude Code. Jangan mengklaim deteksi "tidak mengubah apa pun". |
| F5 | Pola `~/.claude*` juga cocok dengan file, misalnya `.claude.json` dan cadangannya. | Daftar nama di home owner. | Hanya direktori yang diproses. |
| F6 | Beberapa folder dengan `CLAUDE_CONFIG_DIR` adalah cara resmi memakai beberapa akun; tiap folder punya pengaturan, riwayat, dan login sendiri. Pengecualian: login Console tanpa API key disimpan di luar folder. | [Authentication](https://code.claude.com/docs/en/authentication), [Environment variables](https://code.claude.com/docs/en/env-vars). Dokumentasi tidak menyebut F2. | Satu folder terisolasi per akun adalah pemakaian resmi. |
| F7 | `agy` hanya punya satu login sistem di keyring OS. Berganti akun berarti logout dulu. `agy logout` juga membersihkan cache lokalnya. | [Antigravity authentication](https://antigravity.google/docs/cli/authentication), `agy login --help`. | Satu kartu Antigravity; P8 tetap. |
| F8 | Halaman legal Claude Code tidak membahas satu orang dengan beberapa akun. Batas paket disebut untuk pemakaian individu yang wajar. | [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) | P7 dipertahankan ketat (D6). Ini pembacaan, bukan nasihat hukum. |

Belum diperiksa: F2 di macOS dan Linux. Di macOS entri Keychain terikat ke folder konfigurasi, jadi `.claude` yang ditanyai dengan variabel diset bisa saja terbaca belum login. Aturan D3 aman untuk kedua kasus.

## 4. Aturan

P1–P8 dari WP25 §2.3 tetap berlaku. Tambahan WP ini:

| # | Aturan |
| --- | --- |
| D1 | Deteksi hanya melihat **nama** anak langsung home yang cocok `.claude` atau `.claude-*`, harus direktori asli (bukan symlink atau junction), paling banyak 8. Isinya tidak didaftar. |
| D2 | Folder selain `.claude` hanya ditanyai bila `.claude.json` **ada** di dalamnya (cek keberadaan, tidak dibuka). Ini mencegah F4 mengotori folder milik program lain. File login tidak pernah dibuka, disalin, dicek keberadaannya, atau disebut di kode; `crates/mpw-daemon/tests/credentials.rs` tetap lulus tanpa dilonggarkan. |
| D3 | Folder login di luar `MPW_HOME` hanya boleh dipakai untuk **satu** perintah: `claude auth status` saat deteksi. `.claude` ditanyai **tanpa** `CLAUDE_CONFIG_DIR`, juga bila daemon mewarisi variabel itu; folder lain dengan variabel berisi path absolutnya. Login, logout, sesi, rencana, dan resume selalu memakai folder profil di `MPW_HOME`. |
| D4 | MPW sendiri tidak membuat, mengubah, memindah, atau menghapus apa pun di folder login luar `MPW_HOME`. Yang bisa berubah hanya file yang ditulis `claude` saat ditanyai (F4). |
| D5 | Dari jawaban status hanya field yang sudah dipakai WP25 yang di-parse. Email, organisasi, dan ID akun tidak ditampilkan, dicatat, atau dikirim ke UI. Akibatnya MPW tidak bisa tahu apakah login terpisah memakai akun yang sama dengan folder yang ditemukan; UI membedakan akun lewat nama buatan owner, dan owner memeriksanya dengan `/status`. |
| D6 | Tidak ada rotasi, pooling, failover, atau saran pindah akun saat batas pemakaian tercapai. Akun hanya berganti karena owner memilihnya. |

## 5. Model data

`MPW_HOME/profiles.json` (baru), ditulis atomik seperti file `MPW_HOME` lain:

```json
{
  "version": 1,
  "setup_skipped": false,
  "profiles": [
    { "id": "01k…a", "provider": "claude", "kind": "isolated", "label": "Claude A", "found_as": ".claude", "enabled": true },
    { "id": "01k…b", "provider": "claude", "kind": "isolated", "label": "Claude B", "found_as": ".claude-b", "enabled": true },
    { "id": "system", "provider": "agy", "kind": "system", "label": "Antigravity", "enabled": true }
  ]
}
```

| `kind` | Env untuk provider | `isolation` di API |
| --- | --- | --- |
| `isolated` (Claude) | `CLAUDE_CONFIG_DIR=<MPW_HOME>/agents/claude/<id>` | `isolated` |
| `system` (hanya `agy`) | tidak ada | `system` |

- `id` = `default` (dari WP25), `system`, atau ULID huruf kecil. Tidak diturunkan dari nama folder atau akun, dan tidak pernah berubah.
- `label` 1–40 karakter tanpa karakter kontrol. Saran awal: `Claude A`, `Claude B`, dan seterusnya, dengan `.claude` lebih dulu lalu urut nama folder. Label hanya disimpan di file ini.
- `found_as` (opsional) = nama folder yang ditawarkan saat profil dibuat. Gunanya hanya supaya akun yang sudah ditangani tidak ditawarkan lagi. Bukan path, tidak pernah dipakai untuk menjalankan apa pun, dan bukan bukti bahwa akunnya sama (D5).
- `enabled` menjadi `true` saat status pertama kali "Siap" setelah login. Bila statusnya kemudian "Belum login", `enabled` tidak berubah. Hanya **Lepas** yang mengubahnya menjadi `false`; profil dan foldernya tidak dihapus, supaya sesi dan ledger lama tetap punya nama.
- `setup_skipped` menyimpan pilihan **Nanti saja** di Beranda (§7).
- Status login tetap hanya di memori, dengan kunci `id` (sekarang kuncinya provider).

Perubahan pada data yang ada, semuanya field opsional:

| Tempat | Tambahan | Bila tidak ada |
| --- | --- | --- |
| `sessions.json`, `Session` | `profile` | `default` untuk Claude, `system` untuk `agy` |
| Sesi task di `runtime.rs`, `Session` | `profile` | sama |
| `ledger::Entry` | `profile` (hanya `id`, tanpa label) | ditampilkan "akun tidak tercatat" |
| `projects.json`, `Entry` | `last_profile` | belum ada pilihan |

## 6. API daemon

Semua batas WP25 §5 tetap: loopback, cek `Host`/`Origin`, owner token, tidak ada path di URL.

| Rute | Perubahan |
| --- | --- |
| `GET /v1/operator/agents` | Satu entri per profil, bukan per provider. Tambah `id`, `label`, `enabled`, `kind`, dan `found_as`. Nilai `isolation` tidak bertambah. |
| `POST …/agents/detect` | Baru. Menjalankan D1–D3 untuk tiap calon, paralel dengan batas waktu WP25. Mengembalikan folder yang login dan belum menjadi `found_as` sebuah profil: `{folder, suggested_label}`. Hanya melaporkan; tidak menyimpan apa pun. |
| `POST …/agents/create` | Baru. `{provider: "claude", label?, found_as?}` membuat profil `isolated` yang belum login. `found_as` divalidasi dengan D1; permintaan kedua dengan `found_as` yang sama mengembalikan profil yang sudah ada. |
| `POST …/agents/rename` | Baru. `{profile, label}`. |
| `POST …/agents/disable`, `…/enable` | Baru. `{profile}`. Melepas dan memakai lagi profil yang sudah ada. Tidak logout dan tidak menghapus apa pun. Ditolak selama MPW punya sesi berjalan di profil itu. |
| `POST …/agents/setup/skip` | Baru. Menyimpan `setup_skipped: true`. |
| `POST …/agents/login`, `logout`, `refresh` | `profile` wajib. `confirm_system` tetap seperti WP25, hanya untuk logout `agy`. Login ulang dan logout ditolak selama MPW punya sesi berjalan di profil itu. Satu terminal login per profil. |
| `POST …/sessions/start`, `…/projects/init/plan` | Tambah `profile` (opsional, aturan di bawah). |
| `POST …/sessions/resume` | Tidak menerima `profile`; selalu memakai yang tersimpan. |
| `GET …/sessions`, `GET …/ledger` | Tambah `profile: {id, label}`; `null` bila tidak tercatat. |
| Data Connections | MCP profil dibaca dari tiap profil Claude yang aktif, bukan hanya `default`, dan sumbernya menyebut label akun. Penyamaran nilai tetap seperti WP25. |

`profile` yang bukan milik `provider` di permintaan ditolak. Urutan memilih profil bila `profile` tidak dikirim, juga untuk dispatch dari CLI `mpw`:

1. `last_profile` proyek, bila providernya cocok dan masih aktif.
2. Satu-satunya profil aktif untuk provider itu.
3. Selain itu ditolak dengan `profile_required`.

Profil terpilih yang belum siap membuat permintaan ditolak; daemon tidak pindah ke profil lain (D6). `last_profile` disimpan setelah sesi berhasil dimulai.

`runner::profile_env` menerima profil, bukan hanya provider. Semua pemanggil memakai fungsi ini: status profil, login, logout, sesi bebas, sesi task, rencana, resume. Env untuk deteksi (D3) dibuat fungsi terpisah yang hanya bisa menjalankan `claude auth status`, supaya folder terminal tidak bisa masuk ke jalur sesi. Evaluasi (`mpw-eval`) tidak diubah.

## 7. Alur UI

**Setup (Beranda dan Pengaturan › Agent)**

1. Deteksi berjalan sendiri saat setup tampil: "Mencari akun Claude di komputer ini…".
2. Tiap akun yang ditemukan menjadi satu kartu: "Akun ditemukan di `.claude-b`", nama yang disarankan ("Claude B"), dan tombol utama **Login terpisah**. Keterangannya: "Login sekali lagi khusus untuk Mind Place. Login di terminal tidak berubah."
3. **Login terpisah** membuat profil lalu membuka terminal login resmi seperti WP25. Di atas terminal: "Pilih akun yang benar di browser. Browser bisa langsung memakai akun yang sedang login di sana."
4. Setelah siap, kartu menampilkan "Siap", "Terisolasi di Mind Place", dan petunjuk: "Pastikan akunnya benar dengan `/status` di sesi pertama. Bila salah, pilih Login ulang."
5. Login yang ditutup sebelum selesai menyisakan kartu "Belum login" dengan tombol **Login**. Profil itu belum aktif dan tidak muncul di form sesi.
6. **Tambah akun Claude** membuat profil tanpa folder yang ditemukan. Bila deteksi tidak menemukan apa pun, tombol ini menjadi tombol utama, bersama **Cari lagi**.
7. Antigravity tetap satu kartu "Login sistem" seperti WP25 (P8).

Setup di Beranda tampil bila belum ada akun yang siap, atau bila ada akun Claude yang ditemukan tetapi belum ada profil Claude yang aktif. Syarat kedua perlu karena `agy` biasanya sudah siap, dan di WP25 itu saja sudah menyembunyikan setup. **Nanti saja** menyembunyikan setup untuk syarat kedua. Akun yang belum ditangani selalu ada di Pengaturan › Agent.

Di Pengaturan › Agent tiap kartu punya **Ganti nama**, **Login ulang**, **Periksa lagi**, **Lepas dari Mind Place**, dan **Logout**. Profil yang dilepas tampil dengan **Pakai lagi**. Email tidak ditampilkan di mana pun.

**Logout**

- Akun Claude: "Hanya logout di Mind Place. `claude` di terminal tetap login."
- Antigravity: peringatan dan kotak persetujuan WP25 tetap, karena login sistem dipakai bersama. Tambahkan bahwa cache lokalnya ikut dibersihkan (F7).

**Form sesi dan perencanaan**

- Pilihan "Provider" menjadi **Akun**, berisi profil aktif: "Claude A", "Claude B", "Antigravity". Mode dan model mengikuti provider akun itu.
- Awalnya terisi `last_profile` proyek, lalu satu-satunya akun aktif. Bila ada beberapa dan belum ada riwayat, owner harus memilih; tombol Mulai nonaktif sampai dipilih.
- `last_profile` yang tidak siap tetap terpilih dengan alasannya, dan tidak diganti otomatis.
- Daftar sesi, panel sesi, dan Ledger menampilkan nama akun. Tombol Lanjutkan menyebut akunnya dan nonaktif dengan alasan bila akun itu dilepas atau belum login.
- Peringatan pace WP10 tetap dihitung per provider, jadi diberi keterangan "gabungan semua akun Claude" bila lebih dari satu akun aktif. Kuota per akun di luar scope.

## 8. Migrasi dari profil `default`

Berjalan sekali saat `profiles.json` belum ada. Tidak ada folder yang dipindah atau dihapus, dan tidak ada login ulang.

| Keadaan sebelumnya | Hasil |
| --- | --- |
| `agents/claude/default` sudah login | Profil `default`, `isolated`, **aktif**, label "Claude (Mind Place)", tanpa `found_as`. Semua berjalan seperti sebelumnya. Akun A dan B tetap ditawarkan di Pengaturan, karena MPW tidak bisa tahu akun mana yang sudah dipakai `default` (D5). |
| `default` ada tetapi belum login | Profil `default` tidak aktif, kartu "Belum login". Dipakai lagi oleh `create` yang pertama, yang mengisi label dan `found_as`-nya. |
| Folder `default` tidak ada | Tidak ada profil Claude. |
| Status `default` tidak bisa dipastikan | Diperlakukan aktif, status "Belum jelas". Tidak dibuang diam-diam. |
| `agy` | Profil `system` aktif, karena WP25 sudah memakainya tanpa langkah aktivasi. |
| Sesi dan ledger lama | Tidak ditulis ulang; dibaca dengan nilai bawaan §5. Sesi lama tetap bisa dilanjutkan di `default`. |

Migrasi memeriksa folder `default` tanpa membuatnya; `Home::profile` sekarang membuat folder yang diminta. `profiles.json` yang rusak atau versinya lebih baru: daemon berhenti memakai profil dan menampilkan galat yang jelas, tidak menimpa file.

## 9. Acceptance (otomatis, di PR)

- [ ] Deteksi: `.claude` dan `.claude-b` tiruan ditemukan; file `.claude.json*`, symlink/junction, dan folder tanpa `.claude.json` tidak ditanyai dan isinya tidak berubah; batas 8 folder berlaku; tidak ada yang tersimpan.
- [ ] Program tiruan mencatat argumen dan env-nya. Deteksi `.claude` **tidak** menerima `CLAUDE_CONFIG_DIR`, juga saat daemon mewarisi variabel itu; deteksi `.claude-b` menerima path-nya. Folder di luar `MPW_HOME` tidak pernah menerima perintah selain `auth status`.
- [ ] Dua profil menerima dua folder berbeda di dalam `MPW_HOME`, diuji untuk status, login, logout, sesi bebas, sesi task, rencana, dan resume.
- [ ] `credentials.rs` lulus tanpa perubahan. File login tiruan yang dikunci eksklusif selama deteksi tidak membuat deteksi gagal.
- [ ] Email dan organisasi dari jawaban status tiruan tidak muncul di respons API, `profiles.json`, sesi, ledger, atau log.
- [ ] Profil aktif setelah status "Siap" pertama; login yang ditutup tidak mengaktifkannya; `found_as` yang sama tidak membuat profil kedua dan tidak ditawarkan lagi.
- [ ] Ganti nama, lepas, dan pakai lagi tidak mengubah folder login. Logout satu profil tidak mengubah status profil lain.
- [ ] Logout `agy` tetap ditolak tanpa `confirm_system`. Login ulang, logout, dan lepas ditolak saat ada sesi berjalan di profil itu.
- [ ] Pemilihan profil mengikuti §6: ingat per proyek, `profile_required` bila ambigu, tidak pernah pindah bila tidak siap.
- [ ] Resume memakai profil asal walau `last_profile` sudah berubah. Ledger mencatat `profile`.
- [ ] Connections menampilkan MCP dari tiap profil aktif dengan label akunnya, nilai tetap disamarkan.
- [ ] Semua baris tabel migrasi §8 diuji, termasuk data WP25 tanpa field baru dan file rusak.
- [ ] Tes UI: kartu akun yang ditemukan, login terpisah, setup tetap tampil saat hanya `agy` yang siap, Nanti saja, form tidak bisa mulai tanpa akun, alasan saat tidak bisa dilanjutkan.
- [ ] Perintah verifikasi baseline `AGENTS.md` lulus, plus `app/src-tauri` seperti WP25.
- [ ] Implementor membaca ulang sumber resmi F6–F8 dan mengulang uji F2 dan F4 di versi terpasang, dengan tanggal dan output di PR (tanpa detail akun).

## 10. Owner gate (Local Windows)

Dijalankan di aplikasi Tauri dari head SHA PR. Gate `PASS` hanya bila semua langkah `PASS`. Screenshot tidak boleh memuat email, kode, atau token.

Owner login dua kali (A dan B). Tidak ada langkah yang meminta logout dari `claude` di terminal atau dari `agy`.

| # | Langkah owner | Hasil yang diharapkan |
| --- | --- | --- |
| T1 | Buka aplikasi dengan `MPW_HOME` baru. | Beranda menampilkan "Akun ditemukan" untuk `.claude` dan `.claude-b` dengan tombol Login terpisah, dan Antigravity sebagai login sistem. Tidak ada email. |
| T2 | Klik **Login terpisah** di Claude A dan pilih akun A di browser. Ulangi untuk B di Pengaturan › Agent dengan akun B. | Terminal login asli `claude`. Keduanya "Siap" dan "Terisolasi di Mind Place", dan tidak ditawarkan lagi. |
| T3 | Ganti nama B. | Nama baru tampil di Pengaturan dan form sesi. |
| T4 | Mulai sesi dengan A, ketik `/status`. | Akun A. |
| T5 | Mulai sesi dengan B, ketik `/status`. | Akun B, bukan A. |
| T6 | Mulai sesi Antigravity. | TUI asli `agy`, sudah login. |
| T7 | Buka form sesi lagi di proyek yang terakhir memakai B, lalu di proyek lain. | Proyek pertama terisi B; proyek yang belum punya riwayat meminta pilihan. |
| T8 | Tutup sesi B, mulai sesi lain dengan A di proyek yang sama, lalu lanjutkan sesi B. | Percakapan B berlanjut di akun B. |
| T9 | Inisialisasi folder baru, pilih akun B untuk perencanaan. | Terminal rencana berjalan di akun B. |
| T10 | Tutup semua sesi A, lalu Pengaturan › Agent › Claude A › **Logout**. Periksa `claude auth status` di terminal biasa dan kartu B. | A "Belum login" di Mind Place; terminal dan B tetap login. |
| T11 | **Login ulang** A, lalu **Lepas** B dan **Pakai lagi**. | A siap lagi. B hilang dari form, lalu kembali tanpa login dan dengan nama yang sama. |
| T12 | **Tambah akun Claude**, lalu tutup terminalnya tanpa login. | Kartu "Belum login" yang tidak muncul di form sesi; A dan B tidak berubah. |
| T13 | Buka Ledger, lalu tutup dan buka lagi aplikasi. | Tiap sesi menyebut akunnya; akun, nama, dan pilihan per proyek tetap ada. |
| T14 | Jalankan aplikasi dengan `MPW_HOME` dari uji WP25. | Profil lama tetap bekerja, sesi lama bisa dilanjutkan, tidak diminta login ulang. |

## 11. Di luar scope

- Perpindahan akun otomatis, kuota per akun, dan saran akun berdasarkan sisa batas.
- Beberapa akun `agy` (tidak ada cara resmi), login Codex, dan profil API key.
- Folder login di luar anak langsung home, dan memilih folder secara manual.
- Memakai folder login terminal untuk sesi (ditolak di K1), dan menyalin atau memindah login antar folder.
- Menampilkan email, atau mendeteksi dua profil dengan akun yang sama.
- Menghapus profil beserta folder loginnya.

## 12. Hubungan dengan WP25

PR #58 tidak berubah karena WP ini. Janji WP25 §4.2 dan langkah U17 ("Logout hanya memengaruhi profil MPW") tetap berlaku untuk semua akun Claude, jadi WP25 tidak perlu diberi catatan. Yang berubah: `default` bukan lagi satu-satunya profil Claude, dan setup di Beranda bisa tetap tampil walau `agy` sudah siap (§7).

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Klaim di board sebelum mulai; pengecualian prasyarat di atas tidak menggantikan klaim; implementor tidak me-merge PR sendiri. Review independen di head SHA yang sama dengan yang diuji owner, dan owner gate §10 harus `PASS` sebelum merge.
