# Each hidden GPUI application needs its own Windows process and event loop.
$ErrorActionPreference = 'Stop'
$previousChrome = $env:DSHR_TEST_CHROME
Push-Location (Join-Path $PSScriptRoot '../..')
try {
    if (-not $env:DSHR_TEST_CHROME) {
        $env:DSHR_TEST_CHROME = Join-Path $env:ProgramFiles 'Google/Chrome/Application/chrome.exe'
    }
    if (-not (Test-Path -LiteralPath $env:DSHR_TEST_CHROME -PathType Leaf)) {
        throw 'Set DSHR_TEST_CHROME to the installed Chrome executable for the ReactDOM reference.'
    }

    $messages = cargo test --locked -p dshr-desktop --bin dshr --no-run --message-format=json
    if ($LASTEXITCODE) {
        $messages | ForEach-Object { ($_ | ConvertFrom-Json).message.rendered }
        throw 'Building the desktop tests failed.'
    }
    $binary = $messages | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'dshr' -and $_.executable } |
        Select-Object -ExpandProperty executable -Last 1
    if (-not $binary) { throw 'No dshr test binary was produced.' }
    $tests = & $binary --list --ignored
    if ($LASTEXITCODE) { throw 'Unable to list native tests.' }
    $failures = @()
    foreach ($name in @(
        'installed_react_host_matches_original_layout'
        'installed_input_menu_geometry_uses_the_native_renderer_without_focus'
        'installed_main_window_keeps_header_menu_focus_visible'
        'installed_main_window_keeps_live_docks_and_tools_with_their_sessions'
        'installed_main_window_applies_cordis_theme_and_keeps_the_running_card'
    )) {
        $match = @($tests | Where-Object { $_.EndsWith("::${name}: test") })
        if ($match.Count -ne 1) { throw "Cannot identify test $name" }
        & $binary --ignored --exact ($match[0] -replace ': test$', '') --nocapture
        if ($LASTEXITCODE) { $failures += $name }
    }
    if ($failures.Count) { throw "Native regressions failed: $($failures -join ', ')" }
} finally {
    $env:DSHR_TEST_CHROME = $previousChrome
    Pop-Location
}
