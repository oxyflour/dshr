param(
    [Parameter(Mandatory)][string]$Installer,
    [string]$UpgradeInstaller,
    [string]$OfficialDesktop,
    [switch]$OpenDesktop,
    [switch]$ProbeDesktop
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$fixture = Join-Path $repo ('target\m1-desktop-preview\verify-' + [guid]::NewGuid().ToString('N'))
$targetFolder = Join-Path $fixture 'installed app'
$dataFolder = Join-Path $fixture 'dshr-data'
$workspace = Join-Path $fixture 'workspace'
$sessions = Join-Path $dataFolder 'sessions'
$script = Join-Path $fixture 'scripted-model.json'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'DSHR Desktop Preview.lnk'
$msiexec = Join-Path $env:SystemRoot 'System32\msiexec.exe'
$windowsInstaller = New-Object -ComObject WindowsInstaller.Installer

function Read-Product($inputPath) {
    $path = (Resolve-Path -LiteralPath $inputPath).Path
    $database = $windowsInstaller.OpenDatabase($path, 0)
    $view = $database.OpenView('SELECT `Property`, `Value` FROM `Property`')
    [void]$view.Execute()
    $properties = @{}
    while ($record = $view.Fetch()) { $properties[$record.StringData(1)] = $record.StringData(2) }
    [void]$view.Close()
    $view = $database.OpenView('SELECT `Arguments` FROM `Shortcut` WHERE `Shortcut` = ''LaunchDSHR''')
    [void]$view.Execute()
    $launch = $view.Fetch()
    [pscustomobject]@{
        Path = $path; Code = $properties.ProductCode; UpgradeCode = $properties.UpgradeCode; Version = $properties.ProductVersion
        Unified = ($launch.StringData(1) -eq '--profile desktop')
    }
}

function Run-Installer($operation, $value, $phase, $expected = 0) {
    $log = Join-Path $fixture "$phase.log"
    $arguments = @($operation, ('"{0}"' -f $value), '/qn', '/norestart', '/L*v', ('"{0}"' -f $log))
    if ($phase -eq 'install') { $arguments += ('INSTALLFOLDER="{0}"' -f $targetFolder) }
    $process = Start-Process -FilePath $msiexec -ArgumentList $arguments -PassThru -Wait -WindowStyle Hidden
    if ($process.ExitCode -ne $expected) { throw "$phase returned $($process.ExitCode). See $log" }
}

function Desktop-Executable($product) {
    Join-Path $targetFolder $(if ($product.Unified) { 'dshr.exe' } else { 'dshr-desktop.exe' })
}

function Check-Installed($product) {
    if ($windowsInstaller.ProductState($product.Code) -ne 5 -or
        $windowsInstaller.ProductInfo($product.Code, 'AssignmentType') -ne '0') {
        throw 'Expected a registered per-user product.'
    }
    $files = @('dshr.exe','dshr-rg.exe','RIPGREP-LICENSE.txt','RUST-THIRD-PARTY-NOTICES.txt','README.md')
    if ($product.Unified) {
        $files += @('libnode.dll','NODE-LICENSE.txt','resources\app.asar','resources\runtime\primary-runtime\runtime.json')
        if (-not (Test-Path -LiteralPath (Join-Path $targetFolder 'resources\app.asar.unpacked') -PathType Container)) { throw 'Missing resources\app.asar.unpacked' }
        if (Test-Path -LiteralPath (Join-Path $targetFolder 'dshr-desktop.exe')) { throw 'The former desktop executable is still installed.' }
        if (Test-Path -LiteralPath (Join-Path $targetFolder 'DeepSeek Harness.exe')) { throw 'Official DeepSeek Harness.exe must not be installed.' }
        if (Test-Path -LiteralPath (Join-Path $targetFolder 'libcef.dll')) { throw 'CEF libcef.dll must not be installed; external browsing uses system WebView2.' }
    } else {
        $files += 'dshr-desktop.exe'
    }
    foreach ($file in $files) {
        if (-not (Test-Path -LiteralPath (Join-Path $targetFolder $file) -PathType Leaf)) { throw "Missing $file" }
    }
    if (-not (Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Missing Start menu shortcut.' }
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut)
    if ($link.TargetPath -ne (Desktop-Executable $product)) { throw 'Wrong Start menu target.' }
    if ($product.Unified -and $link.Arguments -ne '--profile desktop') { throw 'Wrong Start menu arguments.' }
}

function Open-InstalledDesktop($phase, $product, $route = 'shortcut') {
    $savedData = $env:DSHR_DESKTOP_HOME
    $savedScript = $env:DSHR_DESKTOP_SCRIPT
    $savedOfficial = $env:DSHR_DESKTOP_DSH
    try {
        $env:DSHR_DESKTOP_HOME = $dataFolder
        $env:DSHR_DESKTOP_SCRIPT = $script
        if ($OfficialDesktop) { $env:DSHR_DESKTOP_DSH = (Resolve-Path -LiteralPath $OfficialDesktop).Path }
        else { $env:DSHR_DESKTOP_DSH = $null }
        $exe = Desktop-Executable $product
        $start = [Diagnostics.ProcessStartInfo]::new($(if ($route -eq 'shortcut') { $shortcut } else { $exe }))
        $start.UseShellExecute = ($route -ne 'profile')
        if ($route -ne 'shortcut') { $start.WorkingDirectory = $workspace }
        if ($route -eq 'profile') { $start.Arguments = '--profile desktop' }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $desktop = [Diagnostics.Process]::Start($start)
        if ($OpenDesktop) {
            Write-Host "Installed preview $phase PID $($desktop.Id). Fixture: $fixture"
            $desktop.WaitForExit()
            if ($desktop.ExitCode -ne 0) { throw "The installed desktop returned $($desktop.ExitCode)." }
            return
        }

        try {
            do {
                $desktop.Refresh()
                if ($desktop.HasExited) { throw "$phase exited before creating its window with code $($desktop.ExitCode)." }
                if ($desktop.MainWindowHandle -ne 0 -and $desktop.Responding) { break }
                Start-Sleep -Milliseconds 50
            } while ($clock.Elapsed.TotalSeconds -lt 20)
            if ($desktop.MainWindowHandle -eq 0 -or -not $desktop.Responding) {
                throw "$phase did not create a responsive main window."
            }
            $readyMs = $clock.ElapsedMilliseconds
            $title = $desktop.MainWindowTitle
            if ($title -ne 'DSHR') { throw "$phase opened unexpected window '$title'." }
            if ($desktop.MainModule.FileName -ne $exe) { throw "$phase used the wrong executable." }
            $cefLoaded = @($desktop.Modules | Where-Object ModuleName -eq 'libcef.dll').Count -gt 0
            $webview2Loaded = @(Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue).Count -gt 0
            if ($product.Unified -and $cefLoaded) { throw "$phase unexpectedly loaded libcef.dll." }
            if ($product.Unified -and $webview2Loaded) { throw "$phase spawned msedgewebview2.exe before opening the external browser." }
            Start-Sleep -Milliseconds 250
            $desktop.Refresh()
            if (!$desktop.CloseMainWindow()) { throw "$phase could not close the main window." }
            if (!$desktop.WaitForExit(15000)) { throw "$phase did not exit after closing its main window." }
            if ($desktop.ExitCode -ne 0) {
                throw "$phase returned $($desktop.ExitCode) after closing its main window."
            }
            [pscustomobject]@{ Phase = $phase; Route = $route; WindowTitle = $title; WindowReadyMs = $readyMs; ExitCode = $desktop.ExitCode; CefLoaded = $cefLoaded; WebView2Loaded = $webview2Loaded }
        } finally {
            if (-not $desktop.HasExited) {
                $desktop.Kill()
                [void]$desktop.WaitForExit(5000)
            }
            $desktop.Dispose()
        }
    } finally {
        $env:DSHR_DESKTOP_HOME = $savedData
        $env:DSHR_DESKTOP_SCRIPT = $savedScript
        $env:DSHR_DESKTOP_DSH = $savedOfficial
    }
}

function Read-FixtureHistory($cli) {
    $history = & $cli history --data-dir $sessions --workspace $workspace --session 'installed-fixture' | Out-String
    if ($LASTEXITCODE -ne 0 -or $history -notmatch 'installed-fixture\.md' -or $history -notmatch 'finished the smoke test') {
        throw 'The installed CLI could not read the native tool result and final reply.'
    }
}

if ($OpenDesktop -and $ProbeDesktop) { throw 'Choose manual or automated desktop launch verification.' }

$current = Read-Product $Installer
$upgrade = if ($UpgradeInstaller) { Read-Product $UpgradeInstaller } else { $null }
if (-not $current.Code -or -not $current.UpgradeCode -or
    ($upgrade -and ($upgrade.UpgradeCode -ne $current.UpgradeCode -or [version]$upgrade.Version -le [version]$current.Version))) {
    throw 'Expected DSHR products in strictly increasing MSI version order.'
}
$related = @(foreach ($code in $windowsInstaller.RelatedProducts($current.UpgradeCode)) { $code })
if ($related.Count -ne 0 -or (Test-Path -LiteralPath $shortcut)) {
    throw 'Use a Windows account without an existing DSHR Desktop Preview product or shortcut.'
}
New-Item -ItemType Directory -Path $workspace, $dataFolder -Force | Out-Null
Set-Content -LiteralPath (Join-Path $workspace 'installed-fixture.md') -Value 'DSHR installed runtime fixture' -Encoding Ascii
Set-Content -LiteralPath $script -Value '[{"calls":[{"name":"glob","arguments":{"pattern":"*.md"}}]},{"text":["The installed Rust Core finished the smoke test."]}]' -Encoding Ascii

try {
    Run-Installer '/i' $current.Path 'install'
    Check-Installed $current
    $ownedFiles = @(Get-ChildItem -LiteralPath $targetFolder -File -Recurse | Select-Object -ExpandProperty FullName)
    $cli = Join-Path $targetFolder 'dshr.exe'
    $previousPath = $env:PATH
    $previousDshDirectory = $env:DSH_HOME
    try {
        $env:PATH = ''
        $env:DSH_HOME = $dataFolder
        & $cli run --data-dir $sessions --workspace $workspace --session 'installed-fixture' --script $script --allow-tool glob -- 'Find the installed fixture.' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'The installed CLI failed with a cleared PATH.' }
        Read-FixtureHistory $cli
    } finally {
        $env:PATH = $previousPath
        $env:DSH_HOME = $previousDshDirectory
    }

    $logFile = Get-ChildItem -LiteralPath $sessions -File -Recurse -Filter 'session.v4.jsonl.zstd' | Select-Object -First 1
    $before = (Get-FileHash -LiteralPath $logFile.FullName).Hash
    $launches = @()
    if ($OpenDesktop -or $ProbeDesktop) { $launches += @(Open-InstalledDesktop 'first-launch' $current) }
    if ($upgrade) {
        Run-Installer '/i' $upgrade.Path 'upgrade'
        Check-Installed $upgrade
        $ownedFiles += @(Get-ChildItem -LiteralPath $targetFolder -File -Recurse | Select-Object -ExpandProperty FullName)
        if ($windowsInstaller.ProductState($current.Code) -eq 5) { throw 'The upgrade retained the former product.' }
        Run-Installer '/i' $current.Path 'downgrade-refusal' 1603
        $refusal = Join-Path $fixture 'downgrade-refusal.log'
        if (-not (Select-String -LiteralPath $refusal -SimpleMatch "DSHRNEWERPRODUCT = $($upgrade.Code)" -Quiet)) {
            throw 'The installer did not report the detected newer product.'
        }
        Check-Installed $upgrade
    }

    $installed = if ($upgrade) { $upgrade } else { $current }
    if ($OpenDesktop -or $ProbeDesktop) { $launches += @(Open-InstalledDesktop 'reopen' $installed) }
    if ($ProbeDesktop -and $installed.Unified) {
        $launches += @(Open-InstalledDesktop 'explicit-profile' $installed 'profile')
        $launches += @(Open-InstalledDesktop 'double-click' $installed 'default')
    }
    Read-FixtureHistory $cli

    $permissionEvidence = $null
    $sidebarEvidence = $null
    if ($OfficialDesktop) {
        $official = (Resolve-Path -LiteralPath $OfficialDesktop).Path
        $desktop = Desktop-Executable $installed
        $probe = Join-Path $PSScriptRoot '..\m1.1\desktop-host-baseline.mjs'
        $result = & node $probe --bridge $official $cli $desktop
        if ($LASTEXITCODE -ne 0) { throw 'The installed original-plugin permission bridge test failed.' }
        $permissionEvidence = Join-Path $fixture 'official-permission-bridge.json'
        $result | Set-Content -LiteralPath $permissionEvidence -Encoding utf8
    }

    Run-Installer '/x' $installed.Code 'uninstall'
    if ($windowsInstaller.ProductState($installed.Code) -eq 5 -or (Test-Path -LiteralPath $shortcut) -or
        @($ownedFiles | Where-Object { Test-Path -LiteralPath $_ }).Count -gt 0) { throw 'The installer left owned app files or registration.' }
    if ((Get-FileHash -LiteralPath $logFile.FullName).Hash -ne $before) { throw 'The installer changed the independent session data.' }
    [pscustomobject]@{
        Fixture = $fixture
        PerUserInstall = $true
        StartMenu = $true
        EmptyPathCli = $true
        UpgradeAndDowngrade = [bool]$upgrade
        DesktopOpened = [bool]($OpenDesktop -or $ProbeDesktop)
        DesktopLaunches = $launches
        ReopenedSession = $true
        OfficialPermissionBridge = $permissionEvidence
        InstalledSidebar = $sidebarEvidence
        Uninstalled = $true
        SessionSha256 = $before
    }
} finally {
    foreach ($product in @($upgrade, $current)) {
        if ($product -and $windowsInstaller.ProductState($product.Code) -eq 5) {
            Run-Installer '/x' $product.Code "cleanup-$($product.Version)"
        }
    }
}
