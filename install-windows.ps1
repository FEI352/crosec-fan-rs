#Requires -RunAsAdministrator
param(
  [string]$BinSource = "$PSScriptRoot\crosec-fan.exe",
  [switch]$KeepChrultrabookTools
)

$ErrorActionPreference = 'Stop'
$InstallDir = "C:\Program Files\crosec-fan"
$DataDir = "C:\ProgramData\crosec-fan"
$ServiceName = "CrosEcFan"

if (-not (Test-Path $BinSource)) {
  throw "Binary not found: $BinSource"
}

if (-not $KeepChrultrabookTools) {
  Write-Host "[1/5] Stopping chrultrabook-tools & disabling its autostart..."
  Get-Process -Name "chrultrabook-tools" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  foreach ($rk in @("HKCU:\Software\Microsoft\Windows\CurrentVersion\Run", "HKLM:\Software\Microsoft\Windows\CurrentVersion\Run")) {
    if (Test-Path $rk) {
      (Get-ItemProperty $rk).PSObject.Properties | Where-Object { $_.Name -match 'chrultrabook' -or $_.Value -match 'chrultrabook' } | ForEach-Object {
        Remove-ItemProperty -Path $rk -Name $_.Name -ErrorAction SilentlyContinue
      }
    }
  }
  Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -match 'chrultrabook' } | Disable-ScheduledTask -ErrorAction SilentlyContinue | Out-Null
}

Write-Host "[2/5] Stopping existing $ServiceName service (if any)..."
if (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue) {
  Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
  Start-Sleep -Seconds 1
}

Write-Host "[3/5] Installing binary to $InstallDir..."
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
Copy-Item -Path $BinSource -Destination "$InstallDir\crosec-fan.exe" -Force

Write-Host "[4/5] Initializing config & registering native Windows Service $ServiceName..."
& "$InstallDir\crosec-fan.exe" init-config
if (-not (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue)) {
  sc.exe create $ServiceName binPath= "`"$InstallDir\crosec-fan.exe`" service" start= auto DisplayName= "CrosEC Native Rust Fan Controller" | Out-Null
  sc.exe description $ServiceName "Zero-subprocess Rust ChromeOS EC fan controller via direct CrosEC kernel IOCTL." | Out-Null
  sc.exe failure $ServiceName reset= 86400 actions= restart/3000/restart/5000/restart/10000 | Out-Null
}
Start-Service -Name $ServiceName
Start-Sleep -Seconds 1

Write-Host "[5/5] Verifying live EC thermal & fan readings..."
Get-Service -Name $ServiceName | Select-Object Name, Status, StartType | Format-Table -AutoSize
& "$InstallDir\crosec-fan.exe" status
