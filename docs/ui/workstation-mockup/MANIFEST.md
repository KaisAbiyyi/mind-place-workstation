# Layout guide UI Workstation

Kembali ke [daftar work package](../../work-packages/README.md).

| | |
| --- | --- |
| File | [`mind-place-workstation-mockup.html`](mind-place-workstation-mockup.html) |
| SHA-256 | `a6f66ce414c731b7c3c5cadeae22a2654a880907a56dc55b8d33be220e733aae` |
| Ukuran | 68540 byte, 782 baris |
| Asal | Dibuat owner, diserahkan 2026-12-02 |
| Status | Layout guide UI MPW (keputusan owner 2026-12-02) |

## Untuk apa file ini dipakai

Keputusan owner 2026-12-02: mockup ini adalah **layout guide**. Gaya visual native diambil dari **Mind Place UI2**, bukan dari CSS mockup.

Yang diambil dari mockup:

- Susunan tiap layar: Beranda, Proyek (lanes), Rules (riwayat versi), Detail task, dialog Kerjakan, dan Sesi agent.
- Hierarki dan urutan informasi, pengelompokan, kepadatan, serta alur antar layar.
- Komponen mana yang dipakai di mana: daftar baris dalam kartu, kartu task, tag status, tab, segmented, banner, dialog, dan panel samping.

Yang **tidak** diambil dari mockup:

- **Nilai visual.** Warna, ukuran huruf, spasi, radius, dan shadow diambil dari token Mind Place UI2 (`src/ui2/ui-kit/tokens.css` di repo `KaisAbiyyi/mind-place`). Nilai di blok `<style>` mockup hanya ilustrasi, walaupun banyak yang sama.
- **Cangkang.** Sidebar (`nav.side`) dan top bar (`header.top`: breadcrumb, Ctrl K, tombol tema) milik shell Mind Place, karena UI MPW adalah konten yang dipasang di dalam shell itu. Keduanya hanya boleh ditiru di harness dev (`ui/host/`).
- **Font.** Mockup memuat Inter dari Google Fonts. MPW tidak memuat aset dari jaringan.
- **Script.** Script mockup memakai `innerHTML` dan router hash dengan ID di URL. Keduanya dilarang di MPW: teks masuk lewat `textContent`, dan URL tidak memuat ID.
- **Data dan label.** Semua angka, nama proyek, ID task, agent, kuota, dan isi percakapan adalah contoh, bukan kontrak API atau kemampuan yang sudah ada.

## Urutan otoritas

1. Keputusan tertulis owner.
2. File ini, untuk layout layar yang ditampilkannya.
3. Mind Place UI2 (token, primitives, dan `docs/ui/UI-PRINCIPLES.md` di repo Mind Place) untuk gaya visual dan untuk apa pun yang tidak ditunjukkan mockup.
4. Kode yang sudah ada, yang tidak pernah menjadi bukti desain.

Agent tidak mengubah file ini supaya implementasinya terlihat benar. Versi baru adalah keputusan owner dan diberi SHA baru di manifest ini.
