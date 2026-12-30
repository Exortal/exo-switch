# Local build.bat install. Stage on the destination volume and restore the
# previous pair if the other program is locked. Never close running programs.
param(
    [string]$Backend = "$PSScriptRoot\..\target\release\exo-switch.exe",
    [string]$Shell = "$PSScriptRoot\..\src-tauri\target\release\exo-switch-ui.exe",
    [string]$Destination = "$env:LOCALAPPDATA\ExoSwitch"
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$files = [ordered]@{
    'exo-switch.exe' = $Backend
    'exo-switch-ui.exe' = $Shell
    'icon.ico' = "$root\assets\icon.ico"
    'LICENSE' = "$root\LICENSE"
    'THIRD_PARTY_NOTICES.md' = "$root\THIRD_PARTY_NOTICES.md"
    'CHANGELOG.md' = "$root\CHANGELOG.md"
}
$dir = [IO.Directory]::CreateDirectory($Destination).FullName
$suffix = [guid]::NewGuid().ToString('N')
$replaced = @()
$staged = @()
try {
    foreach ($name in $files.Keys) {
        $to = Join-Path $dir $name
        [IO.File]::Copy($files[$name], "$to.$suffix")
        $staged += $to
    }
    foreach ($to in $staged) {
        if ([IO.File]::Exists($to)) {
            [IO.File]::Replace("$to.$suffix", $to, "$to.$suffix.old")
        } else {
            [IO.File]::Move("$to.$suffix", $to)
        }
        $replaced += $to
    }
} catch {
    foreach ($to in $replaced) {
        try {
            if ([IO.File]::Exists("$to.$suffix.old")) {
                [IO.File]::Replace("$to.$suffix.old", $to, "$to.$suffix")
            } else {
                [IO.File]::Delete($to)
            }
        } catch { Write-Warning "Could not roll back $to. Keep any .$suffix.old backup for recovery." }
    }
    throw
} finally {
    foreach ($to in $staged) { [IO.File]::Delete("$to.$suffix") }
}
foreach ($to in $replaced) { [IO.File]::Delete("$to.$suffix.old") }
