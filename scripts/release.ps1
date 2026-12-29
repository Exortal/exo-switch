<#
.SYNOPSIS
    Build and verify a local Windows package. Never publishes a release.
.EXAMPLE
    .\scripts\release.ps1 -DryRun
#>
param(
    [string]$Tag = '',
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path
$manifest = Get-Content -Raw -LiteralPath "$root\Cargo.toml"
if ($manifest -cnotmatch '(?m)^version\s*=\s*"((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))"') {
    throw 'Expected a stable version in Cargo.toml.'
}
$version = $Matches[1]
if ($Tag -and $Tag -cne "v$version") { throw "Expected tag v$version." }
if (!$DryRun) {
    throw "Use -DryRun for local packages. Only the release.yml workflow running on refs/tags/v$version can publish the complete, attested release."
}

$oldCargoHome = $env:CARGO_HOME
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location -LiteralPath $root
try {
    & "$PSScriptRoot\check-secrets.ps1"
    & "$PSScriptRoot\check-package.ps1"
    $iscc = "${env:ProgramFiles(x86)}", "$env:ProgramFiles", "$env:LOCALAPPDATA\Programs" |
        ForEach-Object { Get-ChildItem -LiteralPath $_ -Filter 'Inno Setup *' -Directory -ErrorAction SilentlyContinue } |
        ForEach-Object { Join-Path $_.FullName 'ISCC.exe' } |
        Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (!$iscc) { throw 'Install Inno Setup to build the Windows installer.' }

    . "$PSScriptRoot\release-env.ps1" -Package
    cargo build --release --locked --target-dir target
    if ($LASTEXITCODE) { throw 'Backend release build failed.' }
    cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target
    if ($LASTEXITCODE) { throw 'Desktop release build failed.' }
    & "$PSScriptRoot\package-windows.ps1"
    & $iscc /Q "/DAppVersion=$version" installer\ExoSwitch.iss
    if ($LASTEXITCODE) { throw 'Installer build failed.' }

    $artifacts = @("ExoSwitch-Setup-v$version.exe", 'exo-switch.exe', "exo-switch-v$version-windows-x64.zip")
    $sums = foreach ($name in $artifacts) {
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath "$root\dist\$name").Hash.ToLowerInvariant()
        "$hash  $name"
    }
    # Keep local hashes distinct from the cross-platform attested manifest.
    [IO.File]::WriteAllText("$root\dist\SHA256SUMS.local.txt", ($sums -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
    Write-Host "Local Windows package v$version verified. No GitHub release or tag created."
    $sums
} finally {
    $env:CARGO_HOME = $oldCargoHome
    $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
    Pop-Location
}
