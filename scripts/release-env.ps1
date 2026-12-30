# Dot-source before release builds. Encoded flags keep paths containing spaces intact.
param([switch]$Package)
& {
    $ErrorActionPreference = "Stop"
    if ($Package) {
        # MSVC's __FILE__ in native dependencies ignores rustc's path remaps.
        # Package from a clean cache, never copying user Cargo credentials.
        $cache = $env:EXO_RELEASE_CARGO_HOME
        if (!$cache) {
            $base = if ($env:GITHUB_ACTIONS -eq 'true') { $env:RUNNER_TEMP } else {
                Join-Path (Resolve-Path "$PSScriptRoot\..").Path 'target'
            }
            $cache = Join-Path $base 'exo-release-cargo'
        }
        if (![IO.Path]::IsPathRooted($cache) -or [IO.Path]::GetFullPath($cache) -match '(?i)^[a-z]:[\\/]users[\\/]') {
            throw 'Set EXO_RELEASE_CARGO_HOME to a clean absolute cache directory outside the Windows Users folder.'
        }
        $env:CARGO_HOME = [IO.Path]::GetFullPath($cache)
    }
    $flags = @()
    if ($env:CARGO_ENCODED_RUSTFLAGS) {
        $flags += $env:CARGO_ENCODED_RUSTFLAGS.Split([char]31)
    } elseif ($env:RUSTFLAGS) {
        $flags += $env:RUSTFLAGS.Trim() -split '\s+'
    }
    # Encoded flags override .cargo/config.toml. Keep the static MSVC runtime
    # in package builds so Windows does not need a separate VC redistributable.
    $flags += '-Ctarget-feature=+crt-static'
    $prefixes = [ordered]@{}
    $prefixes[$env:USERPROFILE] = "/home/builder"
    # Some toolchains use the DOS short name of the profile in debug locations.
    $short = & "$env:SystemRoot\System32\cmd.exe" /d /v:off /c 'for %I in ("%USERPROFILE%") do @echo %~sI'
    if ($LASTEXITCODE -eq 0 -and $short) { $prefixes[$short] = "/home/builder" }
    if ($env:CARGO_HOME) { $prefixes[$env:CARGO_HOME] = "/cargo" }
    $prefixes[(Resolve-Path "$PSScriptRoot\..").Path] = "/src/exo-switch"
    if ($env:CARGO_TARGET_DIR -and [IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) {
        $prefixes[$env:CARGO_TARGET_DIR] = "/build/exo-switch"
    }
    foreach ($path in $prefixes.Keys) {
        $flags += "--remap-path-prefix=$path=$($prefixes[$path])"
        $flags += "--remap-path-prefix=$($path.Replace('\','/'))=$($prefixes[$path])"
    }
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
}
