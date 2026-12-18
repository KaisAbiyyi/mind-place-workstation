# MPW-WP25 · Alur owner end-to-end: agent setup terisolasi, proyek dari folder apa pun, initiate, sesi, rules, Connections

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Ready (urgent, keputusan owner 2026-12-18) |
| Prasyarat | Semua sudah di `main`: [MPW-WP24](https://github.com/KaisAbiyyi/mind-place-workstation/pull/55) (shell Tauri), [MPW-WP12](MPW-WP12.md) (#45, #46), [MPW-WP15](MPW-WP15.md) (#42), [MPW-WP16](MPW-WP16.md) (#41, #47), [MPW-WP10](MPW-WP10.md) (#36), [MPW-WP21](MPW-WP21.md) (#44) |
| Membuka | Owner menjalankan uji user flow di aplikasi Windows; pilot WP17 berikutnya memakai proyek dan agent yang disiapkan lewat alur ini |
| Resource lock | `mpw-workstation-flow` (baru), plus `mpw-ui`, `mpw-daemon`, `mpw-app-tauri` |
| Environment | Local Windows (implementasi) + **Owner gate = uji user flow** (§9) |
| Jalur tim | Owner |
| Issue | #56 |
| Rancangan terkait | [Runner dan sesi](../design/runners-and-sessions.md), [Rule chain](../design/rule-chain.md), [Task dan board](../design/tasks-and-board.md), [Layout guide](../ui/workstation-mockup/MANIFEST.md) |

## 1. Latar dan keputusan owner (2026-12-18)

Owner akan menguji MPW **hanya** lewat satu alur pemakaian nyata di aplikasi desktop. Semua yang dibutuhkan alur itu masuk WP ini, satu WP, dan owner gate-nya adalah uji user flow, bukan review kode saja.

Yang diminta owner:

1. Tab konten: **Beranda, Proyek, Sesi agent, Butuh kamu, Connections, Ledger, Pengaturan**. Tab "Skills" diganti nama menjadi **Connections**, berisi sub-tab **Skills** dan **MCP**.
2. **Beranda** memuat Butuh kamu, Sedang dikerjakan, dan Proyek.
3. **Proyek** bisa ditambah dari **folder apa pun**: tidak harus repo git, tidak harus sudah punya `.mindplace`. Folder yang baru ditambah langsung tampil sebagai kartu dengan tombol **Inisialisasi**. Inisialisasi merapikan folder menjadi repo git, membuat `.mindplace`, dan sekaligus membaca file aturan yang sudah ada di repo (Markdown atau format lain) lalu menyusunnya menjadi rules.
4. **Setup agent ada di paling awal**: pilih provider, lalu login. Provider pertama: **Antigravity (`agy`)** dan **Claude Code (`claude`)**.
5. **Login terisolasi di Mind Place**, kalau bisa. Riwayat chat boleh bercampur dengan pemakaian di luar MPW; yang wajib terpisah hanya login.
6. **Terminal apa adanya, tanpa dibungkus.** Login dan sesi berjalan di terminal PTY yang menampilkan TUI asli provider. Tujuannya menekan risiko akun di-ban: MPW harus tetap berada di dalam aturan pemakaian Anthropic dan Google.
7. Di dalam proyek owner membuat **sesi** (pilih provider dan **mode**: tanya dulu, auto, full access, dst.), lalu **membuat rule** dan **mengubah rule**.

## 2. Aturan provider yang mengikat desain (riset 2026-12-18)

Ini bukan nasihat hukum. Implementor wajib membaca ulang sumber resmi sebelum mulai dan mencatat tanggal bacanya di PR.

### 2.1 Claude Code

Sumber resmi: [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance), [Authentication](https://code.claude.com/docs/en/authentication), [CLI reference](https://code.claude.com/docs/en/cli-reference).

- Login langganan (Free/Pro/Max) ditujukan untuk pemakaian biasa Claude Code dan aplikasi Anthropic sendiri. Pihak ketiga **tidak boleh** menawarkan login Claude.ai di aplikasinya, merutekan permintaan lewat kredensial langganan, atau **mengumpulkan, menyimpan, atau menjadi perantara** kredensial dan token sesi Claude.ai.
- Halaman yang sama menyatakan batasan itu tidak menghalangi pengguna akhir login ke **binary Claude Code yang tidak dimodifikasi** dengan langganannya sendiri. Kasus "alat pribadi yang menjalankan `claude` di PTY untuk penggunanya sendiri" tidak disebut eksplisit; posisi paling aman adalah posisi itu: binary asli, login dilakukan pengguna sendiri di TUI asli, MPW tidak pernah menyentuh token.
- Isolasi login resmi: `CLAUDE_CONFIG_DIR`. Di Windows `.credentials.json` disimpan di dalam direktori itu (default `%USERPROFILE%\.claude\`).
- Pengecualian yang **tidak** terisolasi oleh `CLAUDE_CONFIG_DIR`: login Console tanpa API key (disimpan di `%APPDATA%\Anthropic`), dan variabel lingkungan yang menang presedensinya (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, variabel cloud provider).
- Perintah resmi: `claude auth login`, `claude auth logout`, `claude auth status` (JSON default, exit 0 bila login, 1 bila tidak; field `authMethod`, `configDirectory`, `loginExpiresAt`), dan `/login`, `/logout`, `/status` di dalam sesi.

### 2.2 Antigravity (`agy`)

Sumber resmi belum dibaca langsung; laporan sekunder (lihat PR plan) menyatakan:

- Menjalankan `agy` yang tidak dimodifikasi, termasuk headless (`agy -p`) dan dipanggil dari harness lain, **diizinkan**.
- **Dilarang**: memakai token OAuth atau entitlement Antigravity di software pihak ketiga di luar runtime resminya, memakai harness sebagai proxy model mentah, serta pooling atau menjual ulang entitlement. Sanksi: akses Antigravity ditangguhkan (dengan jalur banding).
- **Tidak ada variabel resmi untuk memindah direktori login `agy`.** Laporan komunitas: kredensial disimpan di keyring OS (service `gemini`, account `antigravity`) dengan fallback file di `~/.gemini/antigravity-cli/`. Trik `HOME` lain per akun tidak resmi, tidak mengisolasi keyring, dan merusak akses git/gh agent.

### 2.3 Aturan desain yang diturunkan (wajib)

| # | Aturan | Alasan |
| --- | --- | --- |
| P1 | MPW hanya menjalankan binary resmi `claude` dan `agy` yang ditemukan di mesin, tanpa patch, tanpa proxy, tanpa mengganti endpoint. | Sesuai syarat "unmodified binary" dan larangan proxy. |
| P2 | Login dilakukan **owner sendiri** di terminal PTY yang menjalankan perintah login resmi provider. MPW tidak mengetik, tidak mengisi form, tidak membuka URL atas nama owner, tidak membaca layar terminal untuk mengambil kode. | Tidak menjadi perantara kredensial. |
| P3 | MPW **tidak pernah** membaca, menyalin, mem-backup, mengirim, atau mencatat `.credentials.json`, isi keyring, `CLAUDE_CODE_OAUTH_TOKEN`, atau token apa pun. Tidak ada jalur `claude setup-token`. Status login hanya dari `claude auth status` (field non-rahasia) atau exit code perintah status resmi provider. | Larangan "collect, store or intermediate". |
| P4 | Transkrip terminal sesi **login** tidak disimpan ke op log, ledger, notifikasi, atau file; hanya ditampilkan langsung lalu dibuang. | Output login bisa memuat URL dan kode. |
| P5 | Env proses agent dibersihkan dari variabel kredensial yang menang presedensi (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN*`, `CLAUDE_CODE_API_KEY*`, variabel Bedrock/Vertex/Foundry) kecuali owner memilih profil API key secara eksplisit (di luar scope WP ini). | Supaya login terisolasi yang benar-benar dipakai. |
| P6 | Tidak ada pembungkus chat di atas output provider di WP ini. Panel sesi = terminal PTY mentah (TUI asli). MPW tidak menjawab prompt izin provider secara otomatis dan tidak mem-parse TUI. | Permintaan owner ("terminal aja dulu"). |
| P7 | Satu login = satu pengguna (owner). MPW tidak berbagi, me-rotasi, atau mem-pool akun. Tidak ada fan-out paralel otomatis di luar yang owner jalankan. | Larangan pooling; batas pemakaian individual. |
| P8 | Isolasi `agy` dilaporkan jujur. Bila spike S1 tidak menemukan mekanisme **resmi**, Pengaturan menampilkan "Login Antigravity memakai login sistem (belum bisa dipisah)" dan **tidak** memakai trik `HOME`. | Jangan mengklaim isolasi yang tidak ada. |

## 3. Spike wajib sebelum kode (dicatat di PR, dengan output asli)

| ID | Pertanyaan | Cara | Bila gagal |
| --- | --- | --- | --- |
| S1 | Perintah login `agy` yang resmi, dan apakah ada mekanisme resmi untuk memisah login (flag, env, profil). | `agy --help`, `agy <sub> --help`, dokumentasi resmi Antigravity. | Pakai P8: login sistem, dilabeli jujur. |
| S2 | Flag mode/izin `agy` (setara ask, auto-edit, full access). | `agy --help`. | Mode yang tidak ada di `agy` dinonaktifkan di UI dengan alasan. |
| S3 | Nilai `--permission-mode` yang diterima `claude` versi terpasang (`default`, `acceptEdits`, `plan`, `auto`, `bypassPermissions`). | `claude --help` dan uji `claude --permission-mode <m> --version`/dry run. | Mode yang ditolak dinonaktifkan. |
| S4 | Bentuk JSON `claude auth status` di versi terpasang, dan bahwa `configDirectory` menunjuk ke direktori MPW saat `CLAUDE_CONFIG_DIR` diset. | Jalankan dengan dan tanpa env. | Status login ditampilkan "tidak diketahui", bukan "siap". |

## 4. Alur yang dibangun

### 4.1 Navigasi

Tab utama, urut: **Beranda · Proyek · Sesi agent · Butuh kamu · Connections · Ledger · Pengaturan**. Kontrak WP21 tetap: konten tanpa sidebar/top bar sendiri, URL tanpa ID, fokus pindah ke judul tampilan.

Tab **Evaluasi** (WP23) tidak termasuk daftar owner. Default WP ini: dipindah menjadi bagian **Pengaturan › Evaluasi** supaya pilot WP17 tetap bisa dijalankan. Bila owner memilih lain di review plan, ikuti keputusan owner.

### 4.2 Setup agent di awal (first run)

- Saat aplikasi dibuka dan **belum ada provider yang siap**, Beranda menampilkan kartu setup sebagai hal pertama (bukan halaman kosong). Kartu yang sama ada di **Pengaturan › Agent**.
- Langkah: **Pilih provider** (Claude Code, Antigravity) → MPW mendeteksi binary (path dan `--version`; bila tidak ada: petunjuk instal resmi, tanpa mengunduh apa pun) → **Login** membuka panel terminal PTY yang menjalankan perintah login resmi:
  - Claude: `claude auth login` dengan `CLAUDE_CONFIG_DIR=<MPW_HOME>\agents\claude\default`.
  - Antigravity: perintah hasil S1, dengan mekanisme isolasi hasil S1 bila ada.
- Setelah terminal selesai, MPW menjalankan perintah status resmi dan menampilkan: provider, versi, metode login (`claude.ai` / `none`), lokasi login (terisolasi di MPW / login sistem), kedaluwarsa bila ada. Tidak ada email atau token yang ditampilkan kecuali provider sendiri menampilkannya di terminal.
- Aksi lain: **Login ulang**, **Logout** (menjalankan perintah logout resmi di profil MPW saja), **Periksa lagi**.
- Profil disimpan per provider: satu profil `default` di WP ini; model datanya sudah memungkinkan beberapa profil nanti.

### 4.3 Workstation home dan registry proyek

- `MPW_HOME` = direktori data aplikasi (default `%LOCALAPPDATA%\MindPlaceWorkstation`, bisa diubah di Pengaturan). Isinya: `projects.json` (registry), `agents\<provider>\<profil>\` (config dir terisolasi), `logs\`. `MPW_HOME` tidak pernah berada di dalam folder proyek.
- Registry menyimpan per proyek: id registry (ULID), path absolut, nama tampilan, state (`registered` / `initializing` / `ready` / `error`), waktu ditambah. **Path tidak pernah masuk URL**; UI memakai id registry di memori.
- Daemon menjadi **satu daemon untuk banyak proyek**: membuka runtime per proyek secara lazy dari registry. Konfigurasi Tauri WP24 yang hanya punya satu `project` diganti registry; migrasi: proyek di config lama otomatis didaftarkan.
- Proyek `registered` belum punya store; ia hanya tampil di daftar dan kartu Inisialisasi. Endpoint baca per proyek (WP11/WP21) hanya melayani proyek `ready`.

### 4.4 Tambah proyek

- **Proyek › Tambah proyek** membuka pemilih folder native (Tauri dialog). Di harness browser: input path teks.
- Validasi: path absolut, direktori ada, bukan root drive, bukan direktori sistem (`C:\Windows`, `Program Files`, profil pengguna itu sendiri), bukan `MPW_HOME`, bukan di dalam proyek lain yang sudah terdaftar, tidak menembus symlink/junction ke luar. Folder kosong boleh.
- Langsung tampil sebagai kartu proyek dengan state **Belum diinisialisasi** dan tombol **Inisialisasi**. Tidak ada perubahan apa pun di folder pada tahap ini.
- **Hapus dari daftar** hanya menghapus entri registry; folder tidak disentuh.

### 4.5 Inisialisasi

Dua bagian: langkah **deterministik** oleh MPW dan langkah **judgment** oleh agent. Owner menyetujui sebelum ada yang di-commit.

1. **Survei (MPW, baca saja):** apakah ada `.git` dan apakah working tree bersih; apakah ada `.mindplace`; daftar file aturan yang dikenal: `AGENTS.md`, `CLAUDE.md` (termasuk `@import`), `GEMINI.md`, `.agent/rules/**`, `.agents/**`, `.cursorrules`, `.cursor/rules/**/*.mdc`, `.github/copilot-instructions.md`, `.windsurfrules`, `.clinerules`, `CONTRIBUTING.md`, `docs/**` yang namanya memuat `rule`/`guideline`/`convention`; ukuran folder dan file besar/biner yang perlu `.gitignore`.
2. **Rencana (agent, di PTY):** MPW membuka sesi agent pilihan owner (provider siap, mode **Tanya dulu**) di folder itu dengan prompt inisialisasi MPW. Agent menghasilkan rencana: `.gitignore` yang diusulkan, file apa yang masuk commit awal, dan **draft rules** dari file aturan yang ditemukan. Setiap draft rule mencatat sumber (path + SHA-256 file + rentang baris). Agent **tidak boleh** menghapus, memindah, atau mengganti nama file owner; "merapikan" di WP ini berarti git, `.gitignore`, dan `.mindplace`, bukan menata ulang isi folder.
3. **Tinjau (owner, di UI):** layar Inisialisasi menampilkan ringkasan: git (baru / sudah ada), file yang akan di-commit, isi `.gitignore`, dan draft rules (bisa diedit, dibuang, atau diterima satu per satu).
4. **Terapkan (MPW, deterministik):**
   - Tanpa `.git`: `git init`, tulis `.gitignore`, buat `.mindplace/` (log, views, runtime di-ignore), commit awal "Initialize with Mind Place Workstation". Identitas git memakai konfigurasi git owner; bila kosong, minta owner mengisinya, jangan mengarang.
   - Sudah ada `.git`: tidak `init` ulang, tidak mengubah riwayat, tidak menyentuh perubahan owner yang belum di-commit. MPW hanya menambah `.mindplace/` dan baris `.gitignore`, di-commit sebagai commit terpisah yang hanya memuat file MPW.
   - Sudah ada `.mindplace`: tidak membuat ulang; hanya validasi (`verify` gate WP02) dan tawarkan pembacaan rules.
   - Rules yang diterima ditulis sebagai record `kind: rule` (versi ruleset pertama) dengan alasan "diimpor dari <path>" dan bukti sumber.
5. State proyek menjadi `ready`; kartu proyek menampilkan lanes, rules, dan tombol sesi. Gagal di tengah: state `error` dengan alasan, dan langkah yang sudah jalan dilaporkan apa adanya (tidak ada rollback diam-diam).

### 4.6 Sesi agent

- **Sesi baru** tersedia dari halaman proyek dan dari tab **Sesi agent**. Pilihan: proyek (wajib, hanya `ready`), provider (hanya yang siap), **mode**, model (opsional, hanya Claude dan Codex seperti WP08), tempat kerja (**worktree baru** default, atau **langsung di folder proyek**).
- Sesi bebas tidak wajib terikat task; bila dimulai dari task, perilaku WP12 tetap.
- Panel sesi = terminal PTY mentah (WP09). Hooks MPW dan Stop-gate tetap dipasang lewat mekanisme yang sudah ada; prompt awal opsional.
- Tab **Sesi agent**: daftar sesi aktif dan selesai lintas proyek (provider, mode, proyek, mulai, status), buka ulang terminal, resume (WP09), tutup.

Pemetaan mode (allowlist; nilai lain ditolak daemon):

| Mode di UI | Claude Code | Antigravity | Catatan |
| --- | --- | --- | --- |
| Tanya dulu | `--permission-mode default` | default `agy` | Default untuk sesi dan inisialisasi. |
| Rencana | `--permission-mode plan` | hasil S2 | Baca saja. |
| Auto edit | `--permission-mode acceptEdits` | hasil S2 | Perilaku runner sekarang. |
| Auto | `--permission-mode auto` | hasil S2 | Hanya bila S3 mengonfirmasi. |
| Full access | `--permission-mode bypassPermissions` | hasil S2 | Hanya di worktree, konfirmasi eksplisit per sesi, banner peringatan di panel sesi, dicatat di ledger. |

Mode yang tidak didukung provider tampil nonaktif dengan alasannya. Mode default bisa diatur di **Pengaturan › Agent**.

### 4.7 Rules: buat dan ubah

- Di **Proyek › Rules**: tombol **Rule baru** (judul, isi, cakupan, alasan) dan **Ubah** pada rule yang ada (isi baru + alasan wajib). Keduanya menghasilkan **versi ruleset baru**; riwayat Daftar/Graf WP21 menampilkan sebelum/sesudah, alasan, penulis (`Human — <owner>`), dan sumber.
- Tulis lewat operator API (owner token), memakai jalur core yang sama dengan `mpw rule propose`, dengan status langsung diadopsi karena penulisnya owner. Lint kontradiksi WP14 dijalankan dan peringatannya ditampilkan sebelum simpan.
- Rule hasil impor inisialisasi bisa diubah dengan cara yang sama.

### 4.8 Butuh kamu, Connections, Ledger, Pengaturan

- **Butuh kamu**: inbox WP16 sebagai tab penuh (filter per proyek, tindakan yang sudah ada). Beranda tetap menampilkan ringkasannya.
- **Connections** (ganti nama dari Skills): sub-tab **Skills** (data WP15) dan **MCP**. MCP menampilkan server MCP per proyek (`.mcp.json`) dan per profil provider (dari config dir terisolasi), nama, perintah/URL, scope, dan sumber file. Nilai env/header MCP **selalu disamarkan**. WP ini: baca, plus tambah/hapus entri `.mcp.json` proyek tanpa rahasia; rahasia MCP di luar scope.
- **Ledger**: dispatch ledger dan peringatan pace WP10, baca saja, filter per proyek dan provider.
- **Pengaturan**: Agent (§4.2, mode default), Lokasi data (`MPW_HOME`), Evaluasi (§4.1), Tentang (versi, lokasi daemon).

## 5. API daemon (baru)

Semua batas WP11/WP12 tetap: loopback saja, `Host`/`Origin` dicek, owner token untuk semua yang menulis, JSON saja, slug/ULID dicek, tidak ada path atau token di URL.

- `GET /v1/workspace/projects` (registry: id, nama, state; **tanpa path**). Path hanya di detail operator.
- `POST /v1/operator/workspace/projects/add` `{path}` → id. `.../remove` `{id}`.
- `POST /v1/operator/workspace/projects/init/survey|plan|apply` `{id, ...}`.
- `GET /v1/operator/agents` (provider, versi, profil, state login, isolasi: `isolated`/`system`/`unknown`).
- `POST /v1/operator/agents/login|logout|refresh` `{provider, profile}` → id sesi PTY (login/logout).
- `POST /v1/operator/sessions/start` `{project, provider, mode, model?, place: worktree|project, task?}`; list di `GET /v1/operator/sessions`.
- `POST /v1/operator/projects/<id>/rules/create|update`.
- `GET /v1/projects/<id>/connections` dan `POST /v1/operator/projects/<id>/mcp/add|remove`.

## 6. Keamanan

- Validasi path §4.4 di daemon, bukan hanya di UI. Semua operasi file inisialisasi dibatasi di dalam folder proyek (canonical path dicek setelah resolve).
- Inisialisasi tidak pernah menjalankan `git push`, tidak menambah remote, tidak menghapus file.
- P1–P8 di §2.3 diuji: tes yang gagal bila runner meneruskan `CLAUDE_CODE_OAUTH_TOKEN`/`ANTHROPIC_API_KEY` ke child, bila kode di `crates/` atau `ui/` membaca `.credentials.json`, dan bila transkrip sesi login tersimpan.
- `MPW_HOME\agents\` hanya dibaca oleh provider itu sendiri; MPW hanya membuat direktorinya.
- Tidak ada `innerHTML` dan sejenisnya, tidak ada aset jaringan, CSP tidak dilonggarkan (aturan WP21).

## 7. Di luar scope

- Login Codex dan profil API key (data model memungkinkan, UI belum).
- Beberapa akun per provider, berpindah akun, dan berbagi akun.
- Pembungkus chat di atas TUI provider; parsing TUI.
- Menata ulang isi folder owner (memindah/menghapus file) saat inisialisasi.
- Rahasia MCP, MCP marketplace.
- Mobile, Mind Place shell embedding (WP19/WP20).

## 8. Acceptance (otomatis, di PR)

- [ ] Spike S1–S4 tercatat di PR dengan output asli dan tanggal; keputusan isolasi `agy` dinyatakan (`isolated` atau `system`).
- [ ] Tujuh tab tampil sesuai urutan §4.1; Skills bernama Connections dengan sub-tab Skills dan MCP; Evaluasi ada di Pengaturan (atau sesuai keputusan owner).
- [ ] Tes daemon: tambah proyek (folder kosong, folder biasa, repo git bersih, repo git kotor, folder dengan `.mindplace`), validasi path yang ditolak, hapus dari daftar tanpa menyentuh folder.
- [ ] Tes inisialisasi: repo baru tercipta dengan commit awal; repo lama tidak di-`init` ulang dan perubahan owner yang belum di-commit tidak ikut ter-commit; tidak ada file owner yang terhapus atau berpindah; rules impor membawa path + SHA sumber.
- [ ] Tes runner: `CLAUDE_CONFIG_DIR` diset ke profil MPW; variabel kredensial §2.3 P5 dibuang; mode di luar allowlist ditolak; `bypassPermissions` ditolak di luar worktree dan tanpa konfirmasi.
- [ ] Tes: transkrip sesi login tidak tersimpan di mana pun; tidak ada kode yang membaca `.credentials.json` atau keyring.
- [ ] Tes UI: kartu setup muncul saat tidak ada provider siap; kartu Inisialisasi untuk proyek `registered`; buat/ubah rule menghasilkan versi baru; MCP env disamarkan.
- [ ] Migrasi config WP24 lama ke registry teruji.
- [ ] Perintah verifikasi baseline lulus, plus `app/src-tauri` fmt/clippy/test seperti WP24.

## 9. Owner gate: uji user flow (Local Windows)

Owner menjalankan skrip ini di aplikasi Tauri yang dibangun dari **head SHA PR**. Gate `PASS` hanya bila semua langkah `PASS`. Satu `FAIL` → Rework, lalu skrip diulang dari awal di head SHA baru. Bukti: screenshot per langkah (tanpa token/kode login terlihat) dan catatan hasil.

Persiapan bukti isolasi: sebelum mulai, catat `Get-FileHash $env:USERPROFILE\.claude\.credentials.json` dan waktu ubahnya (bila ada), dan status login `agy` sistem.

| # | Langkah owner | Hasil yang diharapkan |
| --- | --- | --- |
| U1 | Buka aplikasi pertama kali (`MPW_HOME` kosong). | Beranda menampilkan kartu setup agent sebagai hal pertama. |
| U2 | Pilih Claude Code → Login. Selesaikan login di terminal yang muncul. | Terminal adalah TUI asli `claude`. Setelah selesai: status "Siap", metode `claude.ai`, lokasi "terisolasi di Mind Place". `claude auth status` dengan `CLAUDE_CONFIG_DIR` profil MPW menunjuk ke `MPW_HOME`. Hash `.credentials.json` sistem tidak berubah. |
| U3 | Pilih Antigravity → Login. | TUI asli `agy`. Status "Siap"; label isolasi sesuai hasil S1 (jujur bila "login sistem"). |
| U4 | Buka Beranda. | Bagian Butuh kamu, Sedang dikerjakan, Proyek tampil (boleh kosong dengan empty state). |
| U5 | Proyek → Tambah proyek → pilih folder biasa **tanpa git dan tanpa `.mindplace`** yang berisi beberapa file dan satu `AGENTS.md`/`CLAUDE.md`. | Kartu muncul langsung, state "Belum diinisialisasi", tombol Inisialisasi. Folder belum berubah. |
| U6 | Klik Inisialisasi, pilih provider. | Survei tampil; terminal agent berjalan; rencana muncul dengan `.gitignore`, daftar file commit awal, dan draft rules yang menyebut file sumbernya. |
| U7 | Terima sebagian draft rules, buang satu, lalu Terapkan. | Folder menjadi repo git dengan satu commit awal, `.mindplace/` ada, tidak ada file owner hilang/pindah. Proyek "Siap"; Rules menampilkan versi pertama berisi rules yang diterima. |
| U8 | Ulangi U5–U7 dengan **repo git yang sudah ada** dan punya perubahan belum di-commit. | Tidak ada `git init` ulang; commit MPW hanya berisi file MPW; perubahan owner tetap tidak ter-commit. |
| U9 | Di proyek: Sesi baru → Claude Code, mode Tanya dulu, worktree baru. | Terminal TUI asli `claude` di worktree; agent meminta izin sebelum edit. Sesi muncul di tab Sesi agent. |
| U10 | Sesi baru → Antigravity, mode Auto edit (atau mode `agy` yang tersedia). | Terminal TUI asli `agy`; mode yang tidak didukung tampil nonaktif dengan alasan. |
| U11 | Coba mode Full access di "langsung di folder proyek". | Ditolak dengan alasan. Di worktree: minta konfirmasi, banner peringatan tampil, tercatat di Ledger. |
| U12 | Rules → Rule baru (judul, isi, alasan) → simpan. | Versi ruleset baru dengan rule itu; riwayat menampilkan penulis owner dan alasan. |
| U13 | Ubah rule dari U12 (isi baru + alasan). | Versi baru; tampilan sebelum/sesudah benar. |
| U14 | Tab Butuh kamu. | Item yang butuh owner (mis. review/izin dari sesi) tampil dan bisa ditindak. |
| U15 | Tab Connections → Skills dan MCP. | Skills tampil; MCP menampilkan server proyek/profil dengan env disamarkan. Tambah lalu hapus satu entri `.mcp.json` tanpa rahasia berhasil. |
| U16 | Tab Ledger. | Dispatch dari U9–U11 tercatat, termasuk mode. |
| U17 | Pengaturan → Agent → Logout Claude, lalu Login ulang. | Logout hanya memengaruhi profil MPW: `claude` di terminal biasa milik owner tetap login. |
| U18 | Tutup dan buka lagi aplikasi. | Proyek, profil agent, dan riwayat sesi tetap ada. |

## 10. Saran urutan kerja di dalam satu PR

Satu WP, satu PR, tapi commit berurutan supaya review dan uji bisa bertahap:

1. Spike S1–S4 + catatan di PR.
2. `MPW_HOME`, registry, daemon multi-proyek, migrasi config WP24.
3. Profil agent: env `CLAUDE_CONFIG_DIR`, pembersihan env, login/logout/status lewat PTY, tes P3–P5.
4. Tambah proyek + Inisialisasi (survei, rencana, terapkan) + impor rules.
5. Sesi bebas + mode allowlist + Full access guard.
6. Rules create/update dari UI.
7. Tab: Sesi agent, Butuh kamu, Connections (Skills+MCP), Ledger, Pengaturan; pemindahan Evaluasi.
8. Tauri: pemilih folder, wiring registry; build Windows untuk owner gate.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri. Review independen (kelas ≥ Sonnet 5.5, effort High) wajib di head SHA yang sama dengan yang diuji owner, dan owner gate §9 harus `PASS` sebelum merge.
