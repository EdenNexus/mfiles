# Turns Windows Explorer's folder windows off: Win+E, the taskbar folder icon and "show in folder" from other
# programs open m-files instead. The taskbar, Start menu, desktop and tray (also explorer.exe) are not touched.
#   .\install_guard.ps1          install, start now and at every login (current user, no admin)
#   .\install_guard.ps1 -Undo    stop it and remove it: Explorer windows work as before
# Pause without uninstalling: create the file %LOCALAPPDATA%\m-files\guard.off (delete it to resume).
param([switch]$Undo)

$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$name = "m-files-guard"
if ($Undo) {
    Remove-ItemProperty -Path $run -Name $name -ErrorAction SilentlyContinue
    Get-Process m-files-guard -ErrorAction SilentlyContinue | Stop-Process -Force
    Write-Host "Guard stopped and removed. Windows Explorer opens folders and Win+E again."
    exit 0
}

$exe = Join-Path $PSScriptRoot "target\release\m-files.exe"
$src = Join-Path $PSScriptRoot "guard\target\release\m-files-guard.exe"
$destDir = Join-Path $PSScriptRoot "guard\installed"
if (-not (Test-Path $exe)) { Write-Host "Build m-files first: cargo build --release"; exit 1 }
if (-not (Test-Path $src)) { Write-Host "Build the guard first: cd guard; cargo build --release"; exit 1 }

# Stop an older guard (only ours), so the file can be replaced.
Get-Process m-files-guard -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
New-Item -ItemType Directory -Force $destDir | Out-Null
Copy-Item $src (Join-Path $destDir "m-files-guard.exe") -Force
$dest = Join-Path $destDir "m-files-guard.exe"

$cmd = '"' + $dest + '" "' + $exe + '"'
Set-ItemProperty -Path $run -Name $name -Value $cmd
Start-Process $dest -ArgumentList ('"' + $exe + '"')
Start-Sleep 1
if (Get-Process m-files-guard -ErrorAction SilentlyContinue) {
    Write-Host "Guard is running and starts at every login. Explorer folder windows and Win+E now open m-files."
    Write-Host "Undo: .\install_guard.ps1 -Undo     Pause: create %LOCALAPPDATA%\m-files\guard.off"
} else { Write-Host "Guard did not start. See %TEMP%\m-files-guard.log" }
