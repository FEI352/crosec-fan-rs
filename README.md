# crosec-fan-rs

Zero-subprocess, zero-WebView2 native Rust fan controller & Windows Service for Chromebooks running Windows (Chrultrabook / CoolStar `crosecbus.sys`) and Linux (`/dev/cros_ec`).

## Why this exists

GUI utilities like `chrultrabook-tools` spawn `ectool.exe` + `conhost.exe` ~450 times/minute while holding 6 `msedgewebview2.exe` renderer processes in memory — driving Windows `EventLog` (`Event 4688`), security auditing, and kernel overhead sky-high.

`crosec-fan-rs` talks **directly to the `\\.\GOOG0004` (`crosecbus.sys`) kernel driver via Win32 `DeviceIoControl`** (`IOCTL_CROSEC_RDMEM = 0x80EC6008` / `IOCTL_CROSEC_XCMD = 0x80ECE004`):

- **0 subprocess spawns/min** (zero `ectool.exe`, zero `conhost.exe`, zero `Event 4688` storm)
- **0 WebView2 processes** (pure ~500 KB native binary, ~2 MB RAM, 0.0% CPU)
- **One single 36-byte `RDMEM` IOCTL** reads all 24 temp sensors + 4 fan RPM channels in ~15 us
- **Asymmetric hysteresis + downward ramp slew-limiting** (eliminates fan RPM hunting)
- **Emergency thermal override** (>= 88 C immediately forces 100% duty)
- **Failsafe shutdown**: service stop / OS shutdown automatically restores EC firmware auto control (`EC_CMD_THERMAL_AUTO_FAN_CTRL`)
- **Modern Standby (S0ix) resume re-sync**: native `SERVICE_CONTROL_POWEREVENT` handler re-applies curve immediately on wake
- **Live hot-reload**: edits to `C:\ProgramData\crosec-fan\config.toml` apply within 2 seconds without restarting

## Usage

```powershell
# Inspect live EC version, all temp sensors, fan RPMs, and active curve target
crosec-fan.exe status

# Manual overrides
crosec-fan.exe duty 35
crosec-fan.exe auto

# Install as native Windows Service (replaces chrultrabook-tools)
powershell -ExecutionPolicy Bypass -File install-windows.ps1
```

## Configuration (`C:\ProgramData\crosec-fan\config.toml`)

Auto-generated on first run and hot-reloaded on save:

```toml
mode = "curve"          # "curve" | "auto" | "fixed"
fixed_duty = 30
poll_interval_ms = 2000
hysteresis_c = 2.5
max_step_down = 5
emergency_temp_c = 88.0
keepalive_sec = 30
sensors = ["SOC"]       # [] = max across all valid EC sensors

[[curve]]
temp_c = 36.0
duty = 0
[[curve]]
temp_c = 42.0
duty = 18
[[curve]]
temp_c = 48.0
duty = 30
[[curve]]
temp_c = 55.0
duty = 45
[[curve]]
temp_c = 65.0
duty = 65
[[curve]]
temp_c = 75.0
duty = 85
[[curve]]
temp_c = 85.0
duty = 100
```

## Build

```bash
# Native Linux (/dev/cros_ec)
cargo test && cargo build --release

# Cross-compile standalone Windows x86_64 binary from Linux
cargo build --release --target x86_64-pc-windows-gnu
```
