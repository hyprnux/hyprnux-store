# Provenance of the catalog icon fixtures

A few cached icons in the shape of `/usr/share/swcatalog/icons`, for the catalog icon resolver's
tests (`src/icons/catalog/tests.rs`), which copy them into a sandbox and set their modes there.
The hostile cases (links, a fifo, a writable folder, an oversize or misnamed file) are made by the
tests at run time, never stored.

| File | What it holds |
|---|---|
| `icons/archlinux-arch-extra/{48x48,64x64,128x128}/gimp_gimp.jxl` | made by Hyprnux: a teal square with a magenta disc, lossless JPEG XL at 48, 64 and 128 px |
| `icons/archlinux-arch-extra/64x64/vlc_vlc.jxl` | made by Hyprnux: a violet square with a yellow triangle, lossless JPEG XL, 64 px only |
| `icons/archlinux-arch-extra/64x64/hyprnux-test_dot.png` | hand-made: a 64 px blue square with an orange disc, metadata stripped |
