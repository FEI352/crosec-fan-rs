# Changelog

All notable changes to `crosec-fan-rs`. Earlier release notes are also published on the GitHub Releases page.

## v0.2.10 — Tray Memory Reduction (Font Single-Copy + Single CJK Face, wgpu MemoryHints) — 2026-12-25

### Changed
- **Fonts**: `apply_font_preset` now caches each font file once as a leaked `&'static [u8]` slice and hands it to egui via `FontData::from_static`, so epaint uses `ab_glyph::FontRef` instead of cloning every font into `FontVec` (`FontData::from_owned`). This removes the 2× font copy that kept 69.45 MiB resident, while the per-file cache bounds repeated font-preset switches to at most one slice per distinct font file.
- **Fonts**: the `wenkai` preset no longer loads `LXGWNeoZhiSong.ttf` as a second CJK face; it loads only `LXGWWenKai-Regular.ttf` (47,336 glyphs; verified 0 missing glyphs across ASCII, GB2312 hanzi, all assigned kana, CJK punctuation and every UI string literal in `src/`). System sans remains an on-disk fallback only if the primary font file is absent.
- **wgpu**: `WgpuConfiguration` now mirrors egui-wgpu's default device limits (including `max_texture_dimension_2d: 8192`) while setting `MemoryHints::MemoryUsage` on the device descriptor. Existing DX12, Fxc and `LowPower` settings are unchanged.

### Measured on Dragonfly-WIN (Intel Iris Xe, tray idle)
- Working Set: `190.5 MiB → 145.5 MiB` right after restart, trimming under `70 MiB` after Windows idle-trim.
- Private: `179.6 MiB → 134.9 MiB`; Working Set - Private: `155.0 MiB → 110.3 MiB` (about `35 MiB` after trim).
- GPU shared: `96.36 MiB → 96.36 MiB` (no change: wgpu-hal DX12 disables suballocation on Iris Xe, so `MemoryHints` does not alter committed allocations on this GPU); dedicated stayed `0`.
- Binary: `crosec-tools-gui.exe` `5,877,248 → 5,883,904` bytes (+6,656 B).

### Deferred / follow-ups
- **eframe/egui upgrade (deferred)**: staying on `eframe 0.31.1` / `egui 0.31.1` in this pass. A future upgrade to `eframe 0.38.1` is expected to yield roughly **36 MiB** additional savings; note that `eframe 0.38.1` still depends on `wgpu 30`, **not** `31.0.1`, so the wgpu 30 path must be validated together.
- **Phase C (deferred)**: splitting the tray into a thin Win32 process with an on-demand egui GUI was not implemented; the existing single-process tray lifecycle, autostart entry and single-instance behavior remain unchanged.

## v0.2.9 — Native DirectX 12 Flip-Model Renderer (Zero Resize Black-Line Tearing)

## v0.2.8 — Native croskblight.sys HID Sync, Hotkey Takeover & Safe Auto-Dim

## v0.2.7 — Native PROCHOT 150mA Auto-Guard, Persistent KB Backlight Lock & Zero-Stall Async UI

## v0.2.6 — Inline Fan Profile Rename & Polished Sub-Tab Pill

## v0.2.5 — Live Fan Curve Dashboard Cockpit & Minimalist Sidebar
