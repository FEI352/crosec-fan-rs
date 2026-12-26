# crosec-fan-rs (Chrultrabook Tools · Rust Native)

Zero-subprocess, zero-WebView2 **100% pure Rust** replica of Chrultrabook Tools & ChromeOS EC Fan Controller for Chromebooks running Windows (`crosecbus.sys`) and Linux (`/dev/cros_ec`).

## Architecture (Split SYSTEM Service + Unprivileged Native GUI)

1. **`crosec-fan.exe`** (766 KB) — Native Windows Service (`CrosEcFan`, runs as `LocalSystem`):
   - Talks directly to `\\.\GOOG0004` (`crosecbus.sys`) via Win32 `DeviceIoControl` (`IOCTL_CROSEC_RDMEM` / `IOCTL_CROSEC_XCMD`).
   - **0 subprocesses/min** (no `ectool.exe`, no `conhost.exe`, zero `Event 4688` audit storm).
   - **~0.8 MB private RAM, 0.0% CPU**.
   - 24/7 fan curve control with asymmetric hysteresis, downward ramp slew limiting, emergency 88 °C 100% override, S0ix Modern Standby resume resync, and failsafe EC auto restore on shutdown.
   - Exposes token-authenticated localhost JSON-RPC (`127.0.0.1:19804`, token in `C:\ProgramData\crosec-fan\ipc.token`) so the desktop GUI works **without UAC elevation prompts**.

2. **`crosec-tools-gui.exe`** (5.6 MB) — 100% Pure Rust Native Desktop & System Tray GUI (`eframe`/`egui` + Win32 `Shell_NotifyIconW`):
   - **0 WebView2 processes, 0 Electron, 0 UAC prompts**.
   - **Lightweight tray (v0.2.11)**: `--tray` runs a thin Win32 tray process (no eframe/egui/wgpu; WS ~12 MB / Private ~2 MB); the GUI process starts on demand and exits when the window closes.
- **Lean tray memory**: fonts are handed to egui as a borrowed `&'static [u8]` (`FontData::from_static`, no `ab_glyph` clone) and the WenKai preset loads a single CJK face; measured: WS 190.5 → 145.5 MiB after restart (trimming under ~70 MiB WS when idle), Private 179.6 → 134.9 MiB.
   - **Home**: Live SOC temp, dual fan RPM, PWM duty, 4 mode buttons (Auto / Off / Max / Custom Curve), quick Profile switcher, manual Fixed Duty slider, **Keyboard Brightness** (0–100% EC control), live Temp & Fan RPM sparkline graphs, and all EC sensor readouts.
   - **Custom Fan**: Interactive mouse-draggable fan curve editor with real-time operating point crosshair, multi-profile manager (`Balanced`, `Silent`, `Performance`, custom profiles), sensor checkboxes, and hysteresis/ramp tuning.
   - **Battery**: Live charge %, health %, voltage/current/watts, cycle count, **Battery Sustainer** (e.g. 75–80% charge limit), Battery Mode (`Normal` / `Idle` / `Discharge`), and Charge Current Limit (mA).
   - **Diagnostics**: On-demand EC Chip/Version, Temp Sensors, Battery, EC Console, Coreboot (`cbmem`), SPI, Protocol & PD logs with 1-click Copy (zero background polling).
   - **System Tray**: Native Win32 tray icon with live temperature/RPM hover tooltip, left-click show/hide toggle, right-click quick mode switch, and 0.0% CPU sleep while minimized.

## Build

```bash
cargo test
cargo build --release --bin crosec-fan --target x86_64-pc-windows-gnu
cargo build --release --features gui --bin crosec-tools-gui --target x86_64-pc-windows-gnu
cargo build --release --bin crosec-fan --target x86_64-unknown-linux-musl
```
