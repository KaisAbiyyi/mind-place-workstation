# MPW-WP21 · UI v2 read: Workstation content for the Mind Place shell (mockup layout, UI2 style)

Kembali ke [daftar work package](README.md).

| | |
| --- | --- |
| Status awal | Ready |
| Prasyarat | [MPW-WP11](MPW-WP11.md) (#11) |
| Membuka | [MPW-WP12](MPW-WP12.md) (#12) |
| Resource lock | `mpw-ui` |
| Environment | Cloud |
| Jalur tim | Jalur C · UI, notifikasi, mobile |
| Issue | #31 |
| Rancangan terkait | [Layout guide](../ui/workstation-mockup/MANIFEST.md), [Task dan board (§6)](../design/tasks-and-board.md), [Rule chain (§5)](../design/rule-chain.md) |

## Latar dan keputusan owner (2026-12-02)

UI v1 (WP11) berfungsi, tapi tampilannya masih seperti wireframe. Owner memutuskan tiga hal:

1. **UI MPW adalah konten, bukan aplikasi dengan cangkang sendiri.** Nantinya konten ini dipasang apa adanya di shell Mind Place (UI2), sebagai satu destination "Workstation". Shell Mind Place memegang sidebar, top bar, judul destination, pencarian global, dan tema. MPW hanya memegang isi di bawah judul.
2. **Layout mengikuti mockup owner** `docs/ui/workstation-mockup/mind-place-workstation-mockup.html` (SHA-256 `a6f66ce4…3aae`, lihat [MANIFEST](../ui/workstation-mockup/MANIFEST.md)). Mockup hanya dipakai sebagai layout guide.
3. **Gaya visual native dari Mind Place UI2.** Sumbernya `src/ui2/ui-kit/tokens.css`, `primitives.css`, `primitives.ts`, dan `docs/ui/UI-PRINCIPLES.md` di repo `KaisAbiyyi/mind-place`, dipin di commit `f390e7a29ece70528fc455a4ef6f28d1248bb43b`. Ini menggantikan rujukan *Monochrome Knowledge OS* untuk UI MPW. Token WP11 di `ui/src/mpw.css` diganti.

Kontrak shell UI2 yang harus dipatuhi (dari `src/ui2/shell/page.ts` dan `routes.ts` di commit di atas): satu halaman adalah factory yang mengembalikan `{ element, destroy() }`; shell memegang navigasi, top bar dan judul halaman; URL hanya berisi path statis dari allowlist dan **tidak pernah memuat ID record**.

## Scope

**1. Modul konten.** `mount(el, client, options?)` tetap satu-satunya pintu masuk (ADR-001). Opsi:

- `embedded` (default `true`): tidak merender sidebar, top bar, pencarian global, tombol tema, atau judul destination. Judul di dalam konten (nama proyek, judul task) tetap ada.
- `locale` dan `messages`: lihat poin 6.
- `mount` mengembalikan handle dengan `destroy()` yang melepas listener, timer polling, dan DOM, supaya bisa dibungkus jadi page factory UI2 tanpa adaptor lain.

**2. Navigasi di dalam halaman.** Menu sidebar mockup menjadi tab di dalam konten. Tab yang ada di WP21 hanya **Beranda** dan **Proyek**. Tab Sesi muncul di WP12; Skills, Ledger dan Pengaturan muncul di WP yang membawa datanya (WP15, WP10). Tidak ada tab placeholder.

- Di halaman proyek ada sub-tab **Task** dan **Rules**.
- Drill-down (proyek → task) disimpan sebagai state di memori, bukan di URL. Ada jejak di dalam konten (mis. "Proyek › Mind Place Workstation › MPW-WP11") yang bisa diklik untuk kembali.
- Fokus pindah ke judul tampilan baru saat berpindah, dan kembali ke elemen pemicu saat kembali.

**3. Gaya dari UI2.**

- Salin (vendor) `tokens.css` dan `primitives.css` UI2 ke `ui/src/kit/`, dengan header yang mencatat repo, path dan SHA sumber. Port primitives yang dipakai dari `primitives.ts`: button, tag, list row dan list card, card, segmented, banner, empty state, aside. Nama class dibiarkan sama dengan UI2, supaya di dalam Mind Place stylesheet host yang berlaku.
- Layout khusus MPW memakai prefix `mpw-` dan **hanya** variabel token UI2. Tidak ada hex, ukuran huruf, radius atau spasi di luar set token.
- Tambahkan tes yang gagal bila CSS MPW (selain file vendor) memuat warna hex atau ukuran huruf di luar token. Ini meniru cek otomatis UI2 (§10 UI-PRINCIPLES).
- Tema mengikuti `data-theme` di root atau `prefers-color-scheme`, seperti token UI2. Font memakai stack token UI2, tanpa memuat font dari jaringan.

**4. Layar.** Semuanya baca saja. Datanya dari API baca WP11, dengan tambahan di bawah. Layout mengikuti layar mockup yang sama.

- **Beranda** (`#s-home`): Butuh kamu, Sedang dikerjakan (dikelompokkan per proyek), dan Proyek. Panel "Kuota agent" tidak dirender sampai data WP10 ada.
- **Proyek** (`#s-project`): kepala proyek, sub-tab, tiga lane (Last Done, Now, Up Next) sebagai kartu task dengan "Muat lagi", dan kartu ringkasan rules. Tombol aksi di mockup ("Chat dengan agent", "Rencanakan dengan planner") **tidak** dirender; itu WP12 dan WP13.
- **Rules** (`#s-rules`): riwayat versi dengan toggle Daftar/Graf, detail versi (sebelum/sesudah, alasan, penulis, bukti), dan "Yang dibaca agent sekarang" (token per peran terhadap budget dari compiler WP07).
- **Detail task** (`#s-task`): judul, langkah status, checklist acceptance, rules untuk task, dan panel Info (kepentingan, lama di status, environment, prasyarat beserta statusnya, membuka, lock). Tombol "Kerjakan task ini" dan "Salin prompt" **tidak** dirender; itu WP12.
- **Kosong, memuat, galat, dan daemon tidak terjangkau** punya tampilan sendiri yang memakai empty state dan banner UI2.

**5. API baca.** Tambahkan endpoint `GET` bila datanya belum ada di API WP11. Kandidatnya: detail task (`/v1/projects/<id>/tasks/<task>`) dan pemakaian budget per peran untuk rules. Semua batas keamanan WP11 tetap berlaku: loopback, `GET` saja, `Host`/`Origin`, slug check, dan tanpa dispatch id.

**6. Kata dan i18n.** Semua teks yang terlihat lewat tabel pesan berkunci, dengan bahasa Indonesia (default) dan Inggris. `mount` menerima `locale` dan `messages`, supaya nanti controller i18n Mind Place bisa memasoknya. Identitas teknis (key record, SHA, path) hanya tampil di dalam "Detail teknis" atau panel Info, bukan sebagai label utama (§11 UI-PRINCIPLES).

**7. Harness dev.** `ui/host/` meniru shell Mind Place (sidebar 232 px, top bar 56 px, token UI2) supaya konten bisa dilihat utuh di browser dan di-screenshot. Harness tidak diekspor dari paket `ui/` dan bukan bagian dari konten.

**8. Dokumen.** Bagian UI di `docs/design/tasks-and-board.md` diperbarui: kontrak `mount`, opsi, navigasi, sumber gaya, dan cara menjalankan harness.

## Di luar scope

- Dialog Kerjakan, Sesi agent (thread, percakapan, izin, terminal, panel review), dan aksi tulis lain: WP12 (butuh WP08, sebagian WP09). Layout-nya sudah ada di mockup dan dipakai oleh WP12.
- Kuota dan pace agent: WP10. Skills: WP15.
- Memasang konten di shell Mind Place: destination `workstation` baru di `src/ui2/shell/routes.ts` dan page factory yang memanggil `mount`. Itu perubahan di **repo Mind Place** dan menjadi task track Mind Place tersendiri (bagian dari integrasi WP19).

## Acceptance

- [ ] `mount(el, client)` dalam mode embedded tidak merender sidebar, top bar, judul destination, pencarian global, atau tombol tema. Ada tes untuk ini. `destroy()` melepas timer dan listener, juga dengan tes.
- [ ] Beranda, Proyek, Rules dan Detail task mengikuti layout layar mockup yang sama. Setiap deviasi tercatat dengan alasan di PR.
- [ ] Semua warna, ukuran huruf, spasi dan radius berasal dari token UI2 yang di-vendor, dan file vendor mencatat SHA sumber. Tes CSS menolak hex dan ukuran huruf di luar token.
- [ ] URL tidak memuat ID. Navigasi tab dan drill-down bisa dipakai dengan keyboard, dan fokus kembali dengan benar.
- [ ] Tidak ada `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write` atau `eval` di `ui/src`. Teks dari log hanya lewat `textContent`.
- [ ] Tidak ada font atau aset yang dimuat dari jaringan. CSP WP11 tidak dilonggarkan.
- [ ] Screenshot di harness: terang dan gelap, ID dan EN, tiga lebar (lebar ≥ 1240 px, laptop ± 1024 px, sempit ± 760 px), masing-masing di samping layar mockup yang sesuai.
- [ ] Deskripsi PR memakai blok §10 UI-PRINCIPLES (versi guide, layar, gap ledger, bukti, i18n, aksesibilitas, deviasi).
- [ ] Perintah verifikasi baseline lulus.

## Aturan kerja

Satu WP = satu sesi implementasi, satu branch, satu PR, tes termasuk. Claim di board task sebelum mulai; implementor tidak merge PR sendiri.
