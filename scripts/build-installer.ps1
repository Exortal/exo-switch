# Compile only. Do not start the installer or change an existing installation.
[CmdletBinding()]
param([switch]$InstallCompilerOnRunner)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$manifest = Get-Content -Raw -LiteralPath "$root\Cargo.toml"
if ($manifest -cnotmatch '(?m)^version\s*=\s*"((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))"') {
    throw 'Expected a stable version in Cargo.toml.'
}
$version = $Matches[1]

function Find-Iscc {
    "${env:ProgramFiles(x86)}", $env:ProgramFiles, "$env:LOCALAPPDATA\Programs" |
        Where-Object { $_ } |
        ForEach-Object { Get-ChildItem -LiteralPath $_ -Filter 'Inno Setup *' -Directory -ErrorAction SilentlyContinue } |
        ForEach-Object { Join-Path $_.FullName 'ISCC.exe' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Sort-Object -Descending | Select-Object -First 1
}
$iscc = Find-Iscc
if (!$iscc -and $InstallCompilerOnRunner -and $env:GITHUB_ACTIONS -eq 'true' -and $env:EXO_RUNNER -eq 'github-hosted') {
    choco install innosetup --no-progress -y
    if ($LASTEXITCODE) { throw 'Could not install Inno Setup on the runner.' }
    $iscc = Find-Iscc
}
if (!$iscc) { throw 'Install a current Inno Setup 6 compiler to build the Windows installer.' }
& $iscc /Q "/DAppVersion=$version" "$root\installer\ExoSwitch.iss"
if ($LASTEXITCODE) { throw 'Installer build failed.' }
$installer = Get-Item -LiteralPath "$root\dist\ExoSwitch-Setup-v$version.exe"
$info = $installer.VersionInfo
$built = "$($info.FileMajorPart).$($info.FileMinorPart).$($info.FileBuildPart)"
if ($installer.Length -eq 0 -or $built -ne $version) {
    throw "Expected a v$version Windows installer."
}
Write-Host "Compiled and verified $($installer.Name)."
