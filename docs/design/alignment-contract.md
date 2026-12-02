# Kontrak keselarasan Mind Place ↔ Workstation

Plan §2. Kembali ke [indeks](../README.md).

1. **Pembagian peran.** Mind Place tetap "brain and data" dan tidak menjalankan model atau orkestrasi agent (owner decision 10 Nov 2026 tetap berlaku). Semua eksekusi, dispatch, runner, ledger dan loop agentic ada di MPW. Integrasi lewat port/MCP, bukan memindahkan orkestrasi ke Mind Place.
2. **Satu format.** MPW menulis dialek CNF. Pemilik spesifikasi CNF tetap Mind Place (`docs/curation/CURATED-NODE-FORMAT.md` di repo Mind Place). MPW mem-pin versi CNF; perubahan yang dibutuhkan MPW (mis. kind `rule`) diajukan sebagai proposal CNF v1.1 di repo Mind Place, bukan dibuat sepihak.
3. **Satu identitas sumber.** Source id untuk transkrip sesi agent memakai algoritma stable source identity Mind Place, supaya evidence ref `{src, msg, span, sha}` tetap valid setelah integrasi.
4. **Satu bahasa visual.** Ikuti gaya Mind Place UI2 (`src/ui2/ui-kit/`, `docs/ui/UI-PRINCIPLES.md` di repo Mind Place); UI MPW adalah konten yang dipasang di shell UI2, dengan layout dari `docs/ui/workstation-mockup/`. Keputusan owner 2026-12-02 menggantikan rujukan *Monochrome Knowledge OS* (`MPW-WP21`).
5. **Satu governance.** Aturan di halaman Projects dan *Mind Place — Agent Operating Rules* berlaku untuk MPW: planner kelas Opus, reviewer independen kelas Sonnet, implementor tidak pernah merge, claim wajib.
6. **Satu board.** Task MPW ada di database task Mind Place dengan prefix `MPW-WP`. Ketergantungan lintas track ditulis eksplisit di Prerequisites (mis. MPW-WP19 butuh MP-R1-WP04 dan MP-R1-WP05).
7. **Integrasi lewat jalur rilis.** Perubahan di repo Mind Place untuk integrasi (MPW-WP19) masuk lewat integration branch rilis supaya hanya memicu satu run 100K.
