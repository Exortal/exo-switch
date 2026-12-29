# Windows packaging checks. The shortcut fixture neither starts an executable
# nor writes to the real Desktop, Programs, or Exo Switch installation.
param(
    [string]$Backend,
    [string]$Shell
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path

function Read-Version([string]$Manifest) {
    $text = Get-Content -Raw -LiteralPath (Join-Path $root $Manifest)
    if ($text -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') {
        throw "Stable package version missing from $Manifest."
    }
    return $Matches[1]
}

$version = Read-Version 'Cargo.toml'
if ($version -ne (Read-Version 'src-tauri\Cargo.toml')) { throw 'Package versions disagree.' }
$log = Get-Content -Raw -LiteralPath "$root\CHANGELOG.md"
if ($log -notmatch '(?m)^## v(\d+\.\d+\.\d+) \| \d{4}-\d\d-\d\d \| [^\r\n]+' -or $Matches[1] -ne $version) {
    throw 'The first changelog entry must match both executables.'
}
function Test-ProfilePath([byte[]]$Bytes) {
    $pattern = '(?i)[a-z]:[\\/]users[\\/][^\\/\x00]+[\\/]'
    if ([Text.Encoding]::ASCII.GetString($Bytes) -match $pattern) { return $true }
    # Embedded UTF-16LE strings need not start on an even byte offset.
    foreach ($offset in 0, 1) {
        if ($Bytes.Length -gt $offset -and
            [Text.Encoding]::Unicode.GetString($Bytes, $offset, $Bytes.Length - $offset) -match $pattern) {
            return $true
        }
    }
    return $false
}
$sample = 'X:\Users\fixture\source'
foreach ($case in @([Text.Encoding]::ASCII, [Text.Encoding]::Unicode)) {
    $encoded = $case.GetBytes($sample)
    if (!(Test-ProfilePath $encoded) -or !(Test-ProfilePath ([byte[]](@(0) + $encoded)))) {
        throw 'Build path scan did not find the test fixture.'
    }
}
foreach ($exe in @($Backend, $Shell)) {
    if (!$exe) { continue }
    $file = Get-Item -LiteralPath $exe
    $info = $file.VersionInfo
    if ($info.FileVersion -notin @($version, "$version.0") -or $info.ProductVersion -notin @($version, "$version.0")) {
        throw "Wrong file or product version on $($file.Name). Expected $version."
    }
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    if (Test-ProfilePath $bytes) {
        throw "$($file.Name) contains a Windows profile path. Check build path remapping."
    }
    Write-Host "Verified $($file.Name) version $version and profile path check."
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("exo-shortcuts-" + [guid]::NewGuid().ToString('N'))
$portable = Join-Path $tmp "Owner's portable & test"
$installed = Join-Path $tmp 'ExoSwitch'
$fakeShell = Join-Path $portable 'exo-switch-ui.exe'
$installedShell = Join-Path $installed 'exo-switch-ui.exe'
$oldLocal = $env:LOCALAPPDATA
$fixture = Join-Path $portable 'install-shortcuts.bat'
$expected = Join-Path $portable 'exo-switch.exe'
$other = Join-Path $installed 'exo-switch.exe'
[void][IO.Directory]::CreateDirectory($portable)
[void][IO.Directory]::CreateDirectory($installed)
try {
    $env:LOCALAPPDATA = $tmp
    Copy-Item -LiteralPath "$root\install-shortcuts.bat" -Destination $fixture
    [IO.File]::WriteAllText($expected, 'not a program')
    [IO.File]::WriteAllText($other, 'not a program')
    Push-Location -LiteralPath $portable
    try {
        $picked = & .\install-shortcuts.bat --dry-run
        if ($LASTEXITCODE -or $picked.Trim('"') -ne $expected) { throw 'Portable selection failed.' }
        [IO.File]::Delete($expected)
        $picked = & .\install-shortcuts.bat --dry-run
        if ($LASTEXITCODE -or $picked.Trim('"') -ne $other) { throw 'Installed selection failed.' }
    } finally { Pop-Location }

    [IO.File]::WriteAllText($expected, 'replacement')
    [IO.File]::WriteAllText($fakeShell, 'replacement')
    [IO.File]::WriteAllText($installedShell, 'old shell')
    $locked = [IO.File]::Open($installedShell, 'Open', 'Read', 'None')
    $refused = $false
    try {
        & "$PSScriptRoot\install-build.ps1" -Backend $expected -Shell $fakeShell -Destination $installed
    } catch { $refused = $true }
    finally { $locked.Dispose() }
    if (!$refused -or [IO.File]::ReadAllText($other) -ne 'not a program' -or
        [IO.File]::ReadAllText($installedShell) -ne 'old shell') { throw 'Locked install did not roll back.' }
    & "$PSScriptRoot\install-build.ps1" -Backend $expected -Shell $fakeShell -Destination $installed
    if ([IO.File]::ReadAllText($other) -ne 'replacement' -or
        [IO.File]::ReadAllText($installedShell) -ne 'replacement') { throw 'Install failed.' }
} finally {
    $env:LOCALAPPDATA = $oldLocal
    foreach ($path in @($expected, $other, $fixture, $fakeShell, $installedShell)) { [IO.File]::Delete($path) }
    foreach ($name in @('LICENSE', 'THIRD_PARTY_NOTICES.md', 'CHANGELOG.md', 'icon.ico')) {
        [IO.File]::Delete((Join-Path $installed $name))
    }
    foreach ($path in @($installed, $portable, $tmp)) { [IO.Directory]::Delete($path) }
}
Write-Host "Shortcut selection, locked installation rollback and source metadata verified for $version."
