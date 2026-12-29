# Invoked by Exo only after a successful, explicitly requested wiring change.
# No global stop, process-tree operation, cached path or shortcut fallback.
function Test-ExoWindow($Kind, $Process, $Session) {
    if ($Process.SessionId -ne $Session -or $Process.MainWindowHandle -eq 0 -or !$Process.Path) {
        return $false
    }
    switch ($Kind) {
        'codex'    { return $Process.Path -match '\\(OpenAI\.Codex_[^\\]+\\app|Programs\\Codex)\\Codex\.exe$' }
        'claude'   { return $Process.Path -match '\\(AnthropicClaude(?:\\app-[^\\]+)?|Claude\\app-[^\\]+|Programs\\Claude|Claude_[^\\]+\\app)\\Claude\.exe$' }
        'opencode' { return $Process.Path -match '\\(Programs\\)?OpenCode\\OpenCode( Desktop)?\.exe$' }
        'deepseek' { return $Process.Path -match '\\DeepSeek (Harness|Desktop)\\(DeepSeek (Harness|Desktop)|DSH Desktop)\.exe$' }
        default    { return $false }
    }
}

function Restart-ExoDesktop($Kind) {
    $ErrorActionPreference = 'Stop'
    $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
    $windows = @(Get-Process | Where-Object { Test-ExoWindow $Kind $_ $session })
    if ($windows.Count -ne 1) { return }

    $app = $windows[0]
    $path = $app.Path
    $instance = Get-CimInstance Win32_Process -Filter ("ProcessId = " + $app.Id)
    $owner = Invoke-CimMethod -InputObject $instance -MethodName GetOwnerSid
    if ($owner.Sid -ne [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) { return }

    $target = $path
    if ($path -match '\\WindowsApps\\') {
        $package = @(Get-AppxPackage | Where-Object {
            $_.InstallLocation -and $path.StartsWith(($_.InstallLocation + '\'), [StringComparison]::OrdinalIgnoreCase)
        })
        if ($package.Count -ne 1) { return }
        $entries = @(Get-StartApps | Where-Object { $_.AppID -like ($package[0].PackageFamilyName + '!*') })
        if ($entries.Count -ne 1) { return }
        $target = 'shell:AppsFolder\' + $entries[0].AppID
    } elseif (!(Test-Path -LiteralPath $path -PathType Leaf)) {
        return
    }

    # A minimized-to-tray client or a cancelled save prompt stays in charge.
    if ($app.HasExited -or !$app.CloseMainWindow() -or !$app.WaitForExit(15000)) { return }
    Start-Process -FilePath $target
}
