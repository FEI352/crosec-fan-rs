## v0.2.14 — Settings persistence fix + idle-exit toggle — 2026-12-26

### Fixed
- **Settings not persisted**: the GUI saves config through the CrosEcFan service (`IpcRequest::SaveConfig` → `Config::save`), and the deployed service binary was older than the GUI, so serde silently dropped the new fields (`gui_idle_timeout_secs`, `mem_log_enabled`) on every save. Ship/update `crosec-fan.exe` together with the GUI; `save_config` now warns when the saved config comes back with fields stripped ("请更新 crosec-fan.exe").
- **`ui_scale` and `minimize_to_tray` were never in `Config`** (session-only). Both are persisted now, and the saved UI scale is applied at startup.

### Added
- **Idle-exit checkbox**: `gui_idle_exit_enabled` (default on) next to the timeout field; unticking disables the auto-exit entirely.

## v0.2.13 — Memory-log context fields + update-check fix — 2026-12-26

### Fixed
- **Check for Updates failed**: `curl.exe` ran with the console window visible and schannel failed its CRL check behind fake-IP DNS (`CRYPT_E_REVOCATION_OFFLINE` → curl exit 35 → "network or GitHub API unavailable"). Now uses the absolute `C:\Windows\System32\curl.exe`, `--ssl-no-revoke`, `CREATE_NO_WINDOW`, and retries through the WinINET system proxy when a direct request fails.

### Changed
- `logs/mem.log` lines now append `page=<home|fan:curves|fan:profiles|fan:tuning|battery|diag|settings> font=<preset> scale=<ui scale> win=<W>x<H> diag_bytes=<len>`, so a memory spike can be attributed to the active page / font preset / UI scale / window size on the next sample.

## v0.2.12 — MSVC Icon Resource + GUI Idle Auto-Exit + Version & Update Check — 2026-12-26

### Added
- **GUI idle auto-exit**: `config.toml` `gui_idle_timeout_secs` (default 60, 0 = off). When the GUI window is unfocused or hidden for that many seconds, the GUI process hands over to the thin tray process and exits; any interaction resets the timer. Also exposed in Settings → Startup & Tray.
- **Version + Check for Updates**: Settings → About & Updates shows `v0.2.12` and a button that queries `https://api.github.com/repos/FEI352/crosec-fan-rs/releases/latest` (via `curl.exe`), reporting "已是最新版本" or "发现新版本 vX.Y.Z" with an "Open Releases" button.

### Added (cont.)
- **Memory logger**: every 30 s appends `time mode pid ws private peak_ws handles threads` to `%ProgramData%\\crosec-fan\\logs\\mem.log` (config `mem_log_enabled`, default on; toggle + "Open Log Folder" in Settings → About & Updates).

### Fixed
- **Icon missing in CI builds**: `build.rs` only embedded `assets/app.rc` for the GNU target (`windres`). GitHub Actions builds with MSVC, so the PE had no icon (blank Task Manager icon). `build.rs` now compiles the icon with `winres` for MSVC too.

## v0.2.11 — Lightweight Tray (Phase C) + Glow Renderer + STFangsong Default — 2026-12-26

### Changed
- **Lightweight mode (Phase C)**: `--tray` now runs a thin Win32 tray-only process (`Shell_NotifyIconW` + IPC, **no eframe / egui / wgpu**). "Open" spawns the GUI process on demand (`crosec-tools-gui.exe`); closing the GUI window hands back to the tray-only process and lets the GUI process exit so its memory is released. Per-session named mutex keeps a single tray instance.
- **Fonts**: default font preset is now `stfangsong` (system `simfang.ttf`, ~10.1 MB) instead of `wenkai` (25.9 MB); every preset now loads exactly one CJK face (fallbacks only when the primary file is missing).
- **Renderer**: GUI uses the **glow (OpenGL)** backend again instead of wgpu DX12 — removes the ~99 MB DX12 GPU-shared commitment. (eframe 0.38.1 migration was evaluated and rejected: egui 0.38 replaces `App::update` with `App::ui` and unifies panels, a full UI rewrite.)

### Measured on Dragonfly-WIN (Intel Iris Xe)
- Tray-only process (`--tray`): **WS 11.8 MB / Private 2.0 MB** (was WS 152.2 MB / Private 141.8 MB with eframe resident).
- GUI window open (glow): WS ~135 MB / Private ~78 MB (was WS 152 MB / Private 142 MB with wgpu).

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
