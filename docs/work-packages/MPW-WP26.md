# MPW-WP26 · Deteksi otomatis akun agent dan profil per sesi

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Blocked: menunggu [MPW-WP25](MPW-WP25.md) di-merge dan keputusan owner K1 (§2) |
| Prasyarat | [MPW-WP25](MPW-WP25.md) ([PR #58](https://github.com/KaisAbiyyi/mind-place-workstation/pull/58)) sudah di `main` |
| Membuka | Pemakaian harian dengan lebih dari satu akun Claude Code |
| Resource lock | `mpw-agent-accounts` (baru), plus `mpw-ui`, `mpw-daemon` |
| Environment | Local Windows (implementasi) + **Owner gate** (§10) |
| Jalur tim | Owner |
| Issue | #59 |
| Rancangan terkait | [Runner dan sesi](../design/runners-and-sessions.md), [MPW-WP25 §2.3 dan §4.2](MPW-WP25.md) |

Spec ini ditulis terhadap kode PR #58 di head `9e4fe838f3ec493d51d1c5b01b55d9e6cf205807`. Bila kode yang akhirnya di-merge berbeda, implementor menyesuaikan nama di §5–§6 dan mencatatnya di PR.

## 1. Tujuan

Owner sudah login ke lebih dari satu akun Claude Code (folder `.claude` dan `.claude-b`, di sini disebut akun **A** dan **B**) dan ke Antigravity (`agy`). WP25 hanya mengenal satu login Claude, yaitu folder `default` di `MPW_HOME`, jadi owner harus login ulang padahal mesinnya sudah login.

Hasil yang diminta:

1. Setup menemukan akun yang sudah login dan menampilkannya sebagai kartu; satu klik mengaktifkannya.
2. Owner memilih akun per sesi dan saat perencanaan inisialisasi; pilihan terakhir diingat per proyek.
3. Sesi yang dilanjutkan (resume) selalu memakai akun yang sama dengan saat dimulai.
4. Login terpisah seperti di WP25 tetap ada sebagai pilihan kedua.

## 2. Keputusan owner yang masih terbuka

### K1. Pakai folder login yang ada, atau hanya login terpisah? (menahan implementasi)

Pada 2026-12-18 owner meminta login **terisolasi**: "yang wajib terpisah hanya login" (WP25 §1 butir 5). Memakai folder A dan B di tempatnya berarti login justru **dibagi** dengan terminal. Karena itu MPW tidak boleh memutuskannya sendiri.

| | **(a) Di tempat (disarankan)** | **(b) Hanya terpisah** |
| --- | --- | --- |
| Login baru | Tidak perlu | Sekali login per akun, di terminal provider |
| Hubungan dengan terminal | Login, pengaturan, riwayat, plugin, dan MCP sama dengan terminal | Semuanya terpisah |
| Mode izin | Aturan `allow`, hook, dan `CLAUDE.md` pribadi di folder itu ikut berlaku, jadi "Tanya dulu" bisa lebih longgar daripada di profil terpisah | Tidak ada pengaturan pribadi yang ikut |
| Logout atau login ulang dari MPW | Berlaku juga di terminal, jadi wajib diperingatkan | Hanya di MPW |
| Label di UI | "Dipakai bersama terminal" | "Terisolasi di Mind Place" |

Rekomendasi: **(a)**, karena itu satu-satunya pilihan yang memenuhi "sekali klik tanpa login baru", dan pilihan terpisah tetap tersedia per akun. Menyalin login dari folder A atau B ke `MPW_HOME` bukan pilihan: melanggar P3.

Bila owner memilih (b): deteksi tetap berjalan, tetapi kartu hanya memberi tahu "Akun ditemukan di `.claude-b`" dengan tombol **Login terpisah**. Jenis `terminal_default` dan `folder` (§5) serta aturan D3, D4, dan D7 tidak dibangun. Bagian lain tetap berlaku.

### K2. Daftar MCP untuk akun yang dipakai bersama (ada default)

WP25 menampilkan MCP dari `.claude.json` profil terisolasi. Untuk akun bersama, file itu juga memuat detail akun. Default spec ini: MPW **tidak membukanya**, dan Connections menampilkan "MCP akun ini diatur di terminal; lihat dengan `/mcp` di dalam sesi". Default berlaku bila owner tidak memilih lain.

## 3. Fakta yang diperiksa (2026-12-22)

Windows 11, `claude` 2.1.353, `agy` 1.6.1. Tidak ada login, logout, atau file login yang dibuka. Uji lokasi file dijalankan di home palsu yang kosong, bukan di akun asli.

| # | Fakta | Bukti | Akibat |
| --- | --- | --- | --- |
| F1 | `claude auth status` melaporkan folder A dan B sama-sama login; `agy login --status` exit 0. | Dijalankan di mesin owner. Bahwa keduanya akun berbeda berasal dari pemeriksaan sesi pemberi tugas; spec ini tidak menampilkan identitasnya. | Deteksi lewat perintah resmi bisa dipakai. |
| F2 | **`CLAUDE_CONFIG_DIR=~/.claude` tidak sama dengan variabel yang tidak diset.** Tanpa variabel, `.claude.json` dibaca dan ditulis di `~/.claude.json`. Dengan variabel, di `~/.claude/.claude.json`. | `claude mcp add --scope user` menulis ke dua file berbeda, dan server di satu sisi tidak terlihat dari sisi lain. | Untuk akun A variabel harus **dihapus**, bukan diisi. Bila diisi, sesi kehilangan MCP pengguna dan status kepercayaan proyek. |
| F3 | Login A terbaca di kedua cara, dan `configDirectory` yang dilaporkan sama. | `claude auth status` dengan dan tanpa variabel. | Jawaban status **tidak bisa** mendeteksi kesalahan F2. Env proses harus diuji langsung. |
| F4 | `claude auth status` **menulis** ke folder yang ditanya: `.claude.json` dan `backups/`, juga bila folder kosong atau belum ada. | Folder uji kosong terisi setelah perintah status. | Jangan menanyai folder yang belum tentu milik Claude Code. Jangan mengklaim deteksi "tidak mengubah apa pun". |
| F5 | Pola `~/.claude*` juga cocok dengan file, misalnya `.claude.json` dan cadangannya. | Daftar nama di home owner. | Hanya direktori yang diproses. |
| F6 | Beberapa folder dengan `CLAUDE_CONFIG_DIR` adalah cara resmi memakai beberapa akun; tiap folder punya pengaturan, riwayat, dan login sendiri. Pengecualian: login Console tanpa API key disimpan di luar folder. | [Authentication](https://code.claude.com/docs/en/authentication), [Environment variables](https://code.claude.com/docs/en/env-vars). Dokumentasi tidak menyebut F2. | Tidak ada trik tidak resmi untuk akun B. |
| F7 | `agy` hanya punya satu login sistem di keyring OS. Berganti akun berarti logout dulu. `agy logout` juga membersihkan cache lokalnya. | [Antigravity authentication](https://antigravity.google/docs/cli/authentication), `agy login --help`. | Satu kartu Antigravity; P8 tetap. |
| F8 | Halaman legal Claude Code tidak membahas satu orang dengan beberapa akun. Batas paket disebut untuk pemakaian individu yang wajar. | [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) | P7 dipertahankan ketat (D6). Ini pembacaan, bukan nasihat hukum. |

Belum diperiksa: F2 di macOS dan Linux. Di macOS entri Keychain terikat ke folder konfigurasi, jadi akun A dengan variabel diset bisa saja terbaca belum login. Aturan D3 aman untuk kedua kasus.

## 4. Aturan

P1–P8 dari WP25 §2.3 tetap berlaku. Tambahan WP ini:

| # | Aturan |
| --- | --- |
| D1 | Deteksi hanya melihat **nama** anak langsung home yang cocok `.claude` atau `.claude-*`, harus direktori asli (bukan symlink atau junction), paling banyak 8. Isinya tidak didaftar. |
| D2 | Folder selain `.claude` hanya ditanyai bila `.claude.json` **ada** di dalamnya (cek keberadaan, tidak dibuka). Ini mencegah F4 mengotori folder milik program lain. File login tidak pernah dibuka, disalin, dicek keberadaannya, atau disebut di kode; `crates/mpw-daemon/tests/credentials.rs` tetap lulus tanpa dilonggarkan. |
| D3 | Akun `.claude` (default terminal) dijalankan **tanpa** `CLAUDE_CONFIG_DIR`, termasuk bila daemon sendiri mewarisi variabel itu. Folder lain dijalankan dengan variabel berisi path absolutnya. Berlaku sama untuk status, login, logout, sesi, rencana, dan resume. |
| D4 | MPW tidak membuat, memindah, mengganti nama, atau menghapus folder login di luar `MPW_HOME`. Folder yang hilang dilaporkan, bukan dibuat ulang. |
| D5 | Dari jawaban status hanya field yang sudah dipakai WP25 yang di-parse. Email, organisasi, dan ID akun tidak ditampilkan, dicatat, atau dikirim ke UI. Akibatnya MPW tidak bisa tahu bila dua folder memakai akun yang sama; UI membedakan akun lewat nama folder dan nama buatan owner. |
| D6 | Tidak ada rotasi, pooling, failover, atau saran pindah akun saat batas pemakaian tercapai. Akun hanya berganti karena owner memilihnya. |
| D7 | Logout dan login ulang di akun yang dipakai bersama butuh konfirmasi eksplisit yang diperiksa **daemon**, bukan hanya UI. |

## 5. Model data

`MPW_HOME/profiles.json` (baru), ditulis atomik seperti file `MPW_HOME` lain:

```json
{
  "version": 1,
  "profiles": [
    { "id": "default", "provider": "claude", "kind": "isolated", "label": "Claude (Mind Place)", "enabled": false },
    { "id": "01k…a", "provider": "claude", "kind": "terminal_default", "label": "Claude A", "enabled": true },
    { "id": "01k…b", "provider": "claude", "kind": "folder", "folder": ".claude-b", "label": "Claude B", "enabled": true },
    { "id": "system", "provider": "agy", "kind": "system", "label": "Antigravity", "enabled": true }
  ]
}
```

| `kind` | Env untuk provider | `isolation` di API |
| --- | --- | --- |
| `isolated` | `CLAUDE_CONFIG_DIR=<MPW_HOME>/agents/claude/<id>` | `isolated` |
| `terminal_default` | `CLAUDE_CONFIG_DIR` dihapus (D3) | `shared` (nilai baru) |
| `folder` | `CLAUDE_CONFIG_DIR=<home>/<folder>` | `shared` |
| `system` (hanya `agy`) | tidak ada | `system` |

- `id` = `default`, `system`, atau ULID huruf kecil. Tidak diturunkan dari nama folder atau akun, dan tidak pernah berubah.
- `folder` hanya satu nama, bukan path; divalidasi ulang dengan D1 setiap dipakai.
- `label` 1–40 karakter tanpa karakter kontrol. Saran awal: `Claude A`, `Claude B`, dan seterusnya, dengan `.claude` lebih dulu lalu urut nama folder. Label hanya disimpan di file ini.
- Profil yang dilepas mendapat `enabled: false`, tidak dihapus, supaya sesi dan ledger lama tetap punya nama.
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
| `GET /v1/operator/agents` | Satu entri per profil, bukan per provider. Tambah `id`, `label`, `enabled`, `kind`, `folder` (nama saja), `isolation: shared`, dan `reason: folder_missing`. |
| `POST …/agents/detect` | Baru. Menjalankan D1–D2 dan status tiap calon, paralel dengan batas waktu WP25. Mengembalikan calon yang login dan belum terdaftar: `{candidate, provider, kind, folder, suggested_label}`. Tidak menyimpan apa pun. |
| `POST …/agents/enable` | Baru. `{candidate, label?}` untuk calon baru atau `{profile}` untuk yang pernah dilepas. Memeriksa ulang calon sebelum menyimpan; mengaktifkan folder yang sama dua kali mengembalikan profil yang sama. |
| `POST …/agents/disable` | Baru. `{profile}`. Tidak logout dan tidak menyentuh folder. |
| `POST …/agents/rename` | Baru. `{profile, label}`. |
| `POST …/agents/create` | Baru. `{provider: "claude", label?}` membuat profil `isolated` kosong untuk login terpisah. |
| `POST …/agents/login`, `logout`, `refresh` | `profile` wajib. `confirm_system` diganti `confirm_shared`, wajib untuk logout di `shared`/`system` dan untuk login ulang di `shared` yang sedang login. Ditolak selama MPW punya sesi berjalan di profil itu. Satu terminal login per profil. |
| `POST …/sessions/start`, `…/projects/init/plan` | Tambah `profile` (opsional, aturan di bawah). |
| `POST …/sessions/resume` | Tidak menerima `profile`; selalu memakai yang tersimpan. |
| `GET …/sessions`, `GET …/ledger` | Tambah `profile: {id, label}`; `null` bila tidak tercatat. |

`profile` yang bukan milik `provider` di permintaan ditolak. Urutan memilih profil bila `profile` tidak dikirim, juga untuk dispatch dari CLI `mpw`:

1. `last_profile` proyek, bila providernya cocok dan masih aktif.
2. Satu-satunya profil aktif untuk provider itu.
3. Selain itu ditolak dengan `profile_required`.

Profil terpilih yang belum siap membuat permintaan ditolak; daemon tidak pindah ke profil lain (D6). `last_profile` disimpan setelah sesi berhasil dimulai.

`runner::profile_env` menerima profil, bukan hanya provider, dan mengembalikan variabel yang diset **dan** yang dihapus. Semua pemanggil memakai fungsi ini: status, login, sesi bebas, sesi task, resume. Evaluasi (`mpw-eval`) tidak diubah.

## 7. Alur UI

**Setup (Beranda saat belum ada akun aktif, dan Pengaturan › Agent)**

1. Deteksi berjalan sendiri saat setup tampil: "Mencari akun yang sudah login…".
2. Tiap akun yang ditemukan menjadi satu kartu: nama ("Claude A"), folder (`.claude`), "Dipakai bersama terminal", dan tombol utama **Pakai akun ini**. Satu klik mengaktifkannya; tidak ada terminal dan tidak ada login. Antigravity tampil sebagai satu kartu "Login sistem".
3. Setup di Beranda hilang setelah ada satu akun aktif. Akun lain yang ditemukan tetap bisa diaktifkan di Pengaturan › Agent.
4. Di bawah kartu, sebagai pilihan kedua: **Login terpisah di Mind Place** (membuat profil `isolated`, lalu alur login WP25).
5. Tidak ada yang ditemukan: tampil alur WP25 seperti sekarang, dengan **Cari lagi**.

Di Pengaturan › Agent tiap kartu punya **Ganti nama**, **Periksa lagi**, **Lepas dari Mind Place**, dan **Logout**. Email tidak ditampilkan di mana pun.

**Peringatan akun bersama**

- **Logout**: "Akun ini dipakai bersama terminal. Logout di sini juga mengeluarkan `claude` di terminal dan sesi yang sedang berjalan di sana." Tombol utama **Lepas dari Mind Place** (login tetap ada); **Logout di semua tempat** baru aktif setelah kotak persetujuan dicentang. Untuk Antigravity, tambahkan bahwa cache lokalnya ikut dibersihkan.
- **Login ulang**: peringatan yang sama, karena login baru mengganti akun di terminal juga.
- **Saat mengaktifkan**, satu kalimat di kartu: "Pengaturan, aturan izin, dan MCP dari terminal ikut berlaku."

**Form sesi dan perencanaan**

- Pilihan "Provider" menjadi **Akun**, berisi profil aktif: "Claude A", "Claude B", "Antigravity". Mode dan model mengikuti provider akun itu.
- Awalnya terisi `last_profile` proyek, lalu satu-satunya akun aktif. Bila ada beberapa dan belum ada riwayat, owner harus memilih; tombol Mulai nonaktif sampai dipilih.
- `last_profile` yang tidak siap tetap terpilih dengan alasannya, dan tidak diganti otomatis.
- Daftar sesi, panel sesi, dan Ledger menampilkan nama akun. Tombol Lanjutkan menyebut akunnya dan nonaktif dengan alasan bila akun itu dilepas, belum login, atau foldernya hilang.
- Peringatan pace WP10 tetap dihitung per provider, jadi diberi keterangan "gabungan semua akun Claude" bila lebih dari satu akun aktif. Kuota per akun di luar scope.

## 8. Migrasi dari profil `default`

Berjalan sekali saat `profiles.json` belum ada. Tidak ada folder yang dipindah atau dihapus, dan tidak ada login ulang.

| Keadaan sebelumnya | Hasil |
| --- | --- |
| `agents/claude/default` sudah login | Profil `default`, `isolated`, **aktif**, label "Claude (Mind Place)". Semua berjalan seperti sebelumnya; akun A dan B hanya ditawarkan. |
| `default` belum login | Profil `default` tidak aktif. Dipakai lagi sebagai folder untuk **Login terpisah** yang pertama. |
| Status `default` tidak bisa dipastikan | Diperlakukan aktif, status "Belum jelas". Tidak dibuang diam-diam. |
| `agy` ada | Profil `system` aktif, karena WP25 sudah memakainya tanpa langkah aktivasi. |
| Sesi dan ledger lama | Tidak ditulis ulang; dibaca dengan nilai bawaan §5. Sesi lama tetap bisa dilanjutkan di `default`. |

`profiles.json` yang rusak atau versinya lebih baru: daemon berhenti memakai profil dan menampilkan galat yang jelas, tidak menimpa file.

## 9. Acceptance (otomatis, di PR)

- [ ] Deteksi: `.claude` dan `.claude-b` ditemukan; file `.claude.json*`, symlink/junction, dan folder tanpa `.claude.json` tidak ditanyai dan isinya tidak berubah; batas 8 folder berlaku.
- [ ] Program tiruan mencatat env-nya: akun default **tidak** menerima `CLAUDE_CONFIG_DIR`, juga saat daemon mewarisi variabel itu; akun B menerima path B. Diuji untuk status, login, logout, sesi bebas, sesi task, rencana, dan resume.
- [ ] `credentials.rs` lulus tanpa perubahan. File login tiruan yang dikunci eksklusif selama deteksi tidak membuat deteksi gagal.
- [ ] Email dan organisasi dari jawaban status tiruan tidak muncul di respons API, `profiles.json`, sesi, ledger, atau log.
- [ ] Aktifkan, lepas, ganti nama, dan aktifkan ulang tidak mengubah folder login; folder yang sama tidak terdaftar dua kali; folder yang hilang tidak dibuat ulang.
- [ ] Logout `shared`/`system` dan login ulang `shared` ditolak daemon tanpa `confirm_shared`, dan ditolak saat ada sesi berjalan di profil itu.
- [ ] Pemilihan profil mengikuti §6: ingat per proyek, `profile_required` bila ambigu, tidak pernah pindah bila tidak siap.
- [ ] Resume memakai profil asal walau `last_profile` sudah berubah. Ledger mencatat `profile`.
- [ ] Semua baris tabel migrasi §8 diuji, termasuk data WP25 tanpa field baru dan file rusak.
- [ ] Tes UI: kartu per akun, satu klik mengaktifkan, peringatan akun bersama, form tidak bisa mulai tanpa akun, alasan saat tidak bisa dilanjutkan.
- [ ] Perintah verifikasi baseline `AGENTS.md` lulus, plus `app/src-tauri` seperti WP25.
- [ ] Implementor membaca ulang sumber resmi F6–F8 dan mengulang uji F2 dan F4 di versi terpasang, dengan tanggal dan output di PR (tanpa detail akun).

## 10. Owner gate (Local Windows)

Dijalankan di aplikasi Tauri dari head SHA PR, dengan K1 = (a). Gate `PASS` hanya bila semua langkah `PASS`. Screenshot tidak boleh memuat email, kode, atau token.

Tidak ada langkah yang meminta logout dari A, B, atau `agy`. Hash file login tidak dipakai sebagai bukti, karena provider boleh memperbarui login yang dipakai bersama.

| # | Langkah owner | Hasil yang diharapkan |
| --- | --- | --- |
| T1 | Buka aplikasi dengan `MPW_HOME` baru. | Tanpa login apa pun, muncul kartu Claude A (`.claude`), Claude B (`.claude-b`), dan Antigravity (login sistem). Tidak ada email. |
| T2 | Klik **Pakai akun ini** di A, lalu aktifkan B dan Antigravity di Pengaturan › Agent. | Masing-masing "Siap" setelah satu klik, tanpa terminal login. |
| T3 | Ganti nama B. | Nama baru tampil di Pengaturan dan form sesi. |
| T4 | Mulai sesi dengan A. Ketik `/status`, lalu `/mcp`. Bandingkan dengan `claude` di terminal biasa. | Akun dan daftar MCP sama dengan terminal (membuktikan D3). |
| T5 | Mulai sesi dengan B, ketik `/status`. | Akun B, bukan A. |
| T6 | Mulai sesi Antigravity. | TUI asli `agy`, sudah login. |
| T7 | Buka form sesi lagi di proyek yang terakhir memakai B, lalu di proyek lain. | Proyek pertama terisi B; proyek yang belum punya riwayat meminta pilihan. |
| T8 | Tutup sesi B, mulai sesi lain dengan A di proyek yang sama, lalu lanjutkan sesi B. | Percakapan B berlanjut di akun B. |
| T9 | Inisialisasi folder baru, pilih akun B untuk perencanaan. | Terminal rencana berjalan di akun B. |
| T10 | Pengaturan › Agent › Claude A › Logout, baca peringatannya, lalu **Batal**. | Peringatan menyebut terminal ikut logout; tombol logout nonaktif sebelum dicentang. `claude` di terminal tetap login. |
| T11 | **Lepas** B, periksa `claude` akun B di terminal, lalu aktifkan lagi. | B hilang dari form; terminal tetap login; aktif lagi tanpa login, dengan nama yang sama. |
| T12 | **Login terpisah di Mind Place**: buka, lalu tutup terminalnya tanpa login. | Kartu terpisah "Belum login"; A dan B tidak berubah. |
| T13 | Buka Ledger, lalu tutup dan buka lagi aplikasi. | Tiap sesi menyebut akunnya; akun, nama, dan pilihan per proyek tetap ada. |
| T14 | Jalankan aplikasi dengan `MPW_HOME` dari uji WP25. | Profil lama tetap bekerja, sesi lama bisa dilanjutkan, tidak diminta login ulang. |

Bila K1 = (b): T1 menampilkan "Akun ditemukan" dengan tombol Login terpisah; T2 menjadi login terpisah untuk A dan B; T4 hanya membandingkan akun; T10–T11 mengharapkan terminal tidak terpengaruh.

## 11. Di luar scope

- Perpindahan akun otomatis, kuota per akun, dan saran akun berdasarkan sisa batas.
- Beberapa akun `agy` (tidak ada cara resmi), login Codex, dan profil API key.
- Folder login di luar anak langsung home, dan memilih folder secara manual.
- Menampilkan email atau mendeteksi dua folder dengan akun yang sama.
- Menyalin atau memindah login antar folder.

## 12. Hubungan dengan WP25

PR #58 tidak berubah. Setelah WP ini di-merge, janji WP25 §4.2 dan langkah U17 ("Logout hanya memengaruhi profil MPW") hanya berlaku untuk profil `isolated`. PR implementasi WP26 menambahkan catatan satu baris di WP25 §4.2 yang menunjuk ke sini.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Klaim di board sebelum mulai; implementor tidak me-merge PR sendiri. Review independen di head SHA yang sama dengan yang diuji owner, dan owner gate §10 harus `PASS` sebelum merge.
