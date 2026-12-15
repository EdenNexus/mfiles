# Replaces the Windows "Open" file dialog with m-files, for chosen programs only (current user, no admin).
#   .\install_picker.ps1                      install for claude.exe (the Claude desktop app)
#   .\install_picker.ps1 -Apps claude.exe,Code.exe   choose which programs get m-files
#   .\install_picker.ps1 -Undo                put the normal Windows dialog back for everyone
# How: it registers picker\m_files_picker.dll under HKCU for the file-open dialog class. Programs that are not
# in the list get the genuine Windows dialog back from the DLL untouched; listed programs get m-files, and if
# m-files ever fails to start they fall back to the Windows dialog.
param([switch]$Undo, [string[]]$Apps = @("claude.exe"))

$clsid = "HKCU:\Software\Classes\CLSID\{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}"
if ($Undo) {
    if (Test-Path $clsid) { Remove-Item -Path $clsid -Recurse -Force; Write-Host "Removed the override. Programs use the normal Windows Open dialog again." }
    else { Write-Host "Nothing to remove." }
    exit 0
}

$exe = Join-Path $PSScriptRoot "target\release\m-files.exe"
$srcDll = Join-Path $PSScriptRoot "picker\target\release\m_files_picker.dll"
$destDir = Join-Path $PSScriptRoot "picker\installed"
if (-not (Test-Path $exe)) { Write-Host "Build m-files first: cargo build --release"; exit 1 }
if (-not (Test-Path $srcDll)) { Write-Host "Build the picker first: cd picker; cargo build --release"; exit 1 }

# m-files must understand --pick; an old build would open a normal window instead of exiting with code 2.
$p = Start-Process $exe -ArgumentList "--pick" -PassThru
if (-not $p.WaitForExit(6000)) { Stop-Process -Id $p.Id -Force; Write-Host "This m-files build has no pick mode. Rebuild it: cargo build --release"; exit 1 }

New-Item -ItemType Directory -Force $destDir | Out-Null
$destDll = Join-Path $destDir "m_files_picker.dll"
if (Test-Path $destDll) {
    # a program may have the old copy loaded: Windows allows renaming it, not overwriting it
    Get-ChildItem $destDir -Filter "*.old" -ErrorAction SilentlyContinue | ForEach-Object { Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue }
    Rename-Item $destDll ("m_files_picker.dll." + (Get-Date -Format "yyyyMMddHHmmss") + ".old")
}
Copy-Item $srcDll $destDll -Force
Set-Content -Path (Join-Path $destDir "m-files-picker.txt") -Value @("exe=$exe", ("apps=" + ($Apps -join ","))) -Encoding ASCII

New-Item -Path "$clsid\InprocServer32" -Force | Out-Null
Set-ItemProperty -Path "$clsid\InprocServer32" -Name "(default)" -Value $destDll
Set-ItemProperty -Path "$clsid\InprocServer32" -Name "ThreadingModel" -Value "Apartment"
Write-Host "Installed. m-files now answers the Open dialog in: $($Apps -join ', ')"
Write-Host "Restart those programs (quit them fully) so they pick it up. Undo: .\install_picker.ps1 -Undo"
