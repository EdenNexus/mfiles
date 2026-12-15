# Adds m-files to the Windows Start menu (current user, no admin needed).
$exe = Join-Path $PSScriptRoot "target\release\m-files.exe"
if (-not (Test-Path $exe)) { Write-Host "Build first: cargo build --release"; exit 1 }
$dir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$lnk = Join-Path $dir "m-files.lnk"
$s = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
$s.TargetPath = $exe
$s.WorkingDirectory = $PSScriptRoot
$s.Description = "m-files: File Explorer and This PC in one"
$s.IconLocation = (Join-Path $PSScriptRoot "assets\logo.ico")
$s.Save()
Write-Host "Created $lnk"
Test-Path $lnk
