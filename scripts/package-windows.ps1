# Package the same portable layout locally and on the Windows release runner.
[CmdletBinding()]
param(
    [string]$Backend = "$PSScriptRoot\..\target\release\exo-switch.exe",
    [string]$Shell = "$PSScriptRoot\..\src-tauri\target\release\exo-switch-ui.exe",
    [string]$Destination = "$PSScriptRoot\..\dist"
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
& "$PSScriptRoot\check-package.ps1" -Backend $Backend -Shell $Shell
$version = (Get-Item -LiteralPath $Backend).VersionInfo.ProductVersion -replace '^(\d+\.\d+\.\d+)\.0$', '$1'
$dist = [IO.Directory]::CreateDirectory($Destination).FullName
Copy-Item -LiteralPath $Backend -Destination (Join-Path $dist 'exo-switch.exe') -Force

# Use an explicit allowlist, not a wildcard over a potentially stale staging tree.
$files = [ordered]@{
    'exo-switch.exe' = $Backend
    'exo-switch-ui.exe' = $Shell
    'icon.ico' = "$root\assets\icon.ico"
}
foreach ($name in @('install-shortcuts.bat', '.env.example', 'proxy_config.example.json',
                      'README.md', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'CHANGELOG.md')) {
    $files[$name] = Join-Path $root $name
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
$tmp = Join-Path $dist ("portable-" + [guid]::NewGuid().ToString('N') + '.zip')
$out = Join-Path $dist "exo-switch-v$version-windows-x64.zip"
try {
    $zip = [IO.Compression.ZipFile]::Open($tmp, 'Create')
    try {
        foreach ($name in $files.Keys) {
            $file = (Get-Item -LiteralPath $files[$name]).FullName
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $file, $name)
        }
    } finally { $zip.Dispose() }
    $zip = [IO.Compression.ZipFile]::OpenRead($tmp)
    try {
        if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected portable package contents.' }
        foreach ($name in $files.Keys) {
            if ($zip.GetEntry($name).Length -le 0) { throw "Missing or empty archive entry: $name" }
        }
    } finally { $zip.Dispose() }
    Move-Item -LiteralPath $tmp -Destination $out -Force
} finally {
    if (Test-Path -LiteralPath $tmp) { [IO.File]::Delete($tmp) }
}
Write-Host "Verified and packaged exo-switch-v$version-windows-x64.zip."
