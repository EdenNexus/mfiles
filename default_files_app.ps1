# Makes m-files the program Windows uses to open folders and drives (current user only, no admin).
#   .\default_files_app.ps1          set m-files as the default
#   .\default_files_app.ps1 -Undo    give it back to Windows Explorer
# Windows 11 has no setting for this, so it uses the per-user "open" verb of Directory and Drive.
# Explorer itself (Win+E, the taskbar Explorer icon, folders you click inside an Explorer window) is not affected.
param([switch]$Undo)

$exe = Join-Path $PSScriptRoot "target\release\m-files.exe"
$keys = @("HKCU:\Software\Classes\Directory\shell\open", "HKCU:\Software\Classes\Drive\shell\open")
$shells = @("HKCU:\Software\Classes\Directory\shell", "HKCU:\Software\Classes\Drive\shell")

if ($Undo) {
    foreach ($k in $keys) {
        if (Test-Path $k) {
            $cmd = (Get-ItemProperty -Path "$k\command" -ErrorAction SilentlyContinue).'(default)'
            if ($cmd -like "*m-files.exe*") { Remove-Item -Path $k -Recurse -Force; Write-Host "Removed $k" }
            else { Write-Host "Left $k alone (it is not m-files)" }
        } else { Write-Host "Nothing to remove at $k" }
    }
    foreach ($sh in $shells) {
        if (Test-Path $sh) { (Get-Item $sh).OpenSubKey("", $true) | ForEach-Object { try { $_.DeleteValue("") } catch {}; $_.Close() } }
    }
    Write-Host "Folders open in Windows Explorer again."
    exit 0
}

if (-not (Test-Path $exe)) { Write-Host "Build first: cargo build --release"; exit 1 }
foreach ($k in $keys) {
    if (Test-Path "$k\command") {
        $cur = (Get-ItemProperty -Path "$k\command").'(default)'
        if ($cur -and $cur -notlike "*m-files.exe*") { Write-Host "$k already points at another program: $cur"; Write-Host "Not changed. Remove it first if you want m-files."; exit 1 }
    }
}
foreach ($k in $keys) {
    New-Item -Path "$k\command" -Force | Out-Null
    Set-ItemProperty -Path "$k\command" -Name "(default)" -Value ('"' + $exe + '" "%1"')
    Set-ItemProperty -Path "$k\command" -Name "DelegateExecute" -Value ""   # stops Windows using Explorer's own handler
    Write-Host "Set $k"
}
# Windows ships these two with the default verb "none", which sends folders straight to Explorer. "open" makes the command above the default.
foreach ($sh in $shells) { Set-ItemProperty -Path $sh -Name "(default)" -Value "open"; Write-Host "Default verb of $sh = open" }

# Test: open a folder the way any program would, and see which program answers.
$before = @(Get-Process m-files -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
Start-Process $env:USERPROFILE
Start-Sleep -Seconds 3
$new = @(Get-Process m-files -ErrorAction SilentlyContinue | Where-Object { $before -notcontains $_.Id })
if ($new.Count -gt 0) { Write-Host "Works: opening a folder started m-files."; $new | ForEach-Object { Stop-Process -Id $_.Id -Force } }
else { Write-Host "Opening a folder did not start m-files. Run with -Undo to restore Explorer." }
