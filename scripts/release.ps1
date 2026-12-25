<#
.SYNOPSIS
    Local end-to-end build, hygiene audit, packaging, checksum, and GitHub Release script for Exo Switch.
.EXAMPLE
    .\scripts\release.ps1 -DryRun
    .\scripts\release.ps1 -Tag v1.2.0 -Repo "your-username/exo-switch"
#>
param(
    [string]$Tag = "",
    [string]$Repo = $env:EXO_SWITCH_REPO,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
Set-Location (Resolve-Path "$PSScriptRoot\..")

# 1. Read version from Cargo.toml
$cargoToml = Get-Content -Raw "Cargo.toml"
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw "Failed to read version from Cargo.toml"
}
$ver = $Matches[1]
if ([string]::IsNullOrWhiteSpace($Tag)) { $Tag = "v$ver" }

Write-Host "[1/5] Preparing Exo Switch release $Tag (Cargo v$ver)..." -ForegroundColor Cyan

# 2. Secret hygiene audit
Write-Host "[2/5] Running secret & hygiene audit..." -ForegroundColor Cyan
$patterns = @('\bsk-proj-[A-Za-z0-9_-]{20,}\b', '\bsk-ant-[A-Za-z0-9_-]{20,}\b', '\bsk-or-v1-[A-Za-z0-9_-]{20,}\b', '\bAIzaSy[A-Za-z0-9_-]{25,}\b', '\bghp_[A-Za-z0-9]{20,}\b', '\bAKIA[0-9A-Z]{16}\b')
$files = Get-ChildItem -Recurse -File -Include *.rs,*.html,*.toml,*.json,*.md,*.bat,*.ps1 |
    Where-Object { $_.FullName -notmatch '\\target\\' -and $_.Name -ne 'features.rs' }
foreach ($f in $files) {
    $txt = Get-Content -Raw -LiteralPath $f.FullName -ErrorAction SilentlyContinue
    foreach ($p in $patterns) {
        if ($txt -match $p) {
            throw "Security hygiene failure: $($f.FullName) matched pattern '$p'"
        }
    }
}
Write-Host "      Hygiene audit passed." -ForegroundColor Green

# 3. Build LTO release binary
Write-Host "[3/5] Building LTO-optimized Windows release binary..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed." }
cargo build --release --locked --manifest-path src-tauri/Cargo.toml --target-dir src-tauri/target
if ($LASTEXITCODE -ne 0) { throw "Tauri window build failed." }

# 4. Package dist/ artifacts + SHA256SUMS.txt
Write-Host "[4/5] Packaging artifacts & SHA256SUMS.txt..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path "dist" | Out-Null
$exeSrc = "target\release\exo-switch.exe"
Copy-Item $exeSrc "dist\exo-switch.exe" -Force

# Installer (Inno Setup: winget install JRSoftware.InnoSetup)
$iscc = "${env:ProgramFiles(x86)}", "$env:ProgramFiles", "$env:LOCALAPPDATA\Programs" |
    ForEach-Object { Get-ChildItem $_ -Filter "Inno Setup *" -Directory -ErrorAction SilentlyContinue } |
    ForEach-Object { Join-Path $_.FullName "ISCC.exe" } | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup is missing. Install it with: winget install JRSoftware.InnoSetup" }
& $iscc /Q "/DAppVersion=$ver" installer\ExoSwitch.iss
if ($LASTEXITCODE -ne 0) { throw "Installer build failed." }
$setupName = "ExoSwitch-Setup-v$ver.exe"

$stage = "dist\stage\exo-switch-$ver-windows-x64"
New-Item -ItemType Directory -Force -Path "$stage\assets" | Out-Null
Copy-Item $exeSrc "$stage\exo-switch.exe" -Force
Copy-Item "src-tauri\target\release\exo-switch-ui.exe" "$stage\exo-switch-ui.exe" -Force
if (Test-Path "assets\icon.ico") { Copy-Item "assets\icon.ico" "$stage\assets\icon.ico" -Force }
Copy-Item "install-shortcuts.bat",".env.example","proxy_config.example.json","README.md","LICENSE","THIRD_PARTY_NOTICES.md","CHANGELOG.md" "$stage\" -Force

$zipName = "exo-switch-v$ver-windows-x64.zip"
$zipPath = "dist\$zipName"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path "$stage\*" -DestinationPath $zipPath -Force
Remove-Item -Recurse -Force "dist\stage"

$sums = @()
foreach ($art in @($setupName, "exo-switch.exe", $zipName)) {
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath "dist\$art").Hash.ToLower()
    $sums += "$hash  $art"
}
$sumsText = ($sums -join "`n") + "`n"
[System.IO.File]::WriteAllText((Join-Path (Get-Location) "dist\SHA256SUMS.txt"), $sumsText, (New-Object System.Text.UTF8Encoding($false)))

$notes = @"
# Exo Switch $Tag

Native Rust local AI proxy & multi-tool provider switcher for Codex, Claude Code, OpenCode, Gemini CLI, and DeepSeek Harness.

### SHA-256 Checksums
``````text
$sumsText
``````
"@
$notes | Set-Content -Path "dist\RELEASE_NOTES.md" -Encoding UTF8

Write-Host "      Packaged dist\$setupName, dist\exo-switch.exe, dist\$zipName, dist\SHA256SUMS.txt" -ForegroundColor Green

# 5. Publish (or Dry Run)
if ($DryRun) {
    Write-Host "[5/5] DRY RUN COMPLETE — no GitHub Release created." -ForegroundColor Yellow
    Write-Host "      Verify checksums:"
    Get-Content "dist\SHA256SUMS.txt"
    exit 0
}

if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
    throw "GitHub CLI (gh) is required for live publish. Install from https://cli.github.com/ or push tag '$Tag' to trigger GitHub Actions."
}

$repoArg = if (-not [string]::IsNullOrWhiteSpace($Repo)) { @("--repo", $Repo) } else { @() }
Write-Host "[5/5] Publishing GitHub Release $Tag via gh CLI..." -ForegroundColor Cyan
gh release create $Tag `
    "dist\$setupName" `
    "dist\exo-switch.exe" `
    "dist\$zipName" `
    "dist\SHA256SUMS.txt" `
    --title "Exo Switch $Tag" `
    --notes-file "dist\RELEASE_NOTES.md" `
    @repoArg

Write-Host "Release $Tag published successfully!" -ForegroundColor Green
