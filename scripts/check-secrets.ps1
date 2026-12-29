# Print paths only. Scan tracked text, including the plugin sources and workflows.
$patterns = @(
    'sk-(proj|ant|or-v1)-[A-Za-z0-9_-]{20,}'
    'AIzaSy[A-Za-z0-9_-]{25,}'
    'gh[pousr]_[A-Za-z0-9]{20,}'
    'github_pat_[A-Za-z0-9_]{30,}'
    'AKIA[0-9A-Z]{16}'
)
$files = git grep -I -l -E -e ($patterns -join '|') -- :/
switch ($LASTEXITCODE) {
    0 { throw "Possible credentials in tracked files: $($files -join ', ')" }
    1 { Write-Host "Secret hygiene check passed." }
    default { throw "git grep failed with exit code $LASTEXITCODE" }
}
exit 0
