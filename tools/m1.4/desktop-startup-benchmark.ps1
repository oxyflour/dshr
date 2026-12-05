#Requires -Version 7.0
param(
    [Parameter(Mandatory)][string]$OfficialDesktop,
    [Parameter(Mandatory)][string]$NativeDesktop,
    [Parameter(Mandatory)][string]$NativeCli,
    [ValidateRange(3, 30)][int]$Samples = 5,
    [ValidateRange(2, 2000)][int]$Turns = 1000,
    [switch]$MeasureRender,
    [Parameter(Mandatory)][string]$Report
)

$ErrorActionPreference = 'Stop'
$official = (Resolve-Path -LiteralPath $OfficialDesktop).Path
$native = (Resolve-Path -LiteralPath $NativeDesktop).Path
$cli = (Resolve-Path -LiteralPath $NativeCli).Path
$resources = Join-Path (Split-Path -Parent $official) 'resources'
$reportPath = [IO.Path]::GetFullPath($Report)
$reportDirectory = Split-Path -Parent $reportPath
$fixturePath = Join-Path $reportDirectory ('fixture-' + [guid]::NewGuid().ToString('N'))
$officialProfile = Join-Path $fixturePath 'electron'
$officialHome = Join-Path $fixturePath 'original'
$nativeHome = Join-Path $fixturePath 'native'
New-Item -ItemType Directory -Path $officialProfile -Force | Out-Null

# Avoid changing the installed product's registered protocol or forwarding the test to a live instance.
$protocol = Get-Item -LiteralPath 'Registry::HKEY_CURRENT_USER\Software\Classes\dsh\shell\open\command' -ErrorAction SilentlyContinue
if (-not $protocol -or $protocol.GetValue('') -ne ('"{0}" "%1"' -f $official)) {
    throw 'The installed Desktop is not the configured dsh protocol handler.'
}
$officialProcessesAtStart = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($official)) -ErrorAction SilentlyContinue).Count

$shell = [Diagnostics.ProcessStartInfo]::new($official)
$shell.ArgumentList.Add((Join-Path $PSScriptRoot 'desktop-startup-fixture.mjs'))
$shell.ArgumentList.Add($resources)
$shell.ArgumentList.Add($fixturePath)
$shell.ArgumentList.Add("$Turns")
$shell.UseShellExecute = $false
$shell.CreateNoWindow = $true
$shell.RedirectStandardOutput = $true
$shell.Environment['ELECTRON_RUN_AS_NODE'] = '1'
$generator = [Diagnostics.Process]::Start($shell)
$fixtureOutput = $generator.StandardOutput.ReadToEnd()
$generator.WaitForExit()
if ($generator.ExitCode -ne 0) { throw 'The original persistence plugin could not write the benchmark fixture.' }
$fixture = $fixtureOutput | ConvertFrom-Json

$previousNativeHome = $env:DSH_HOME
try {
    $env:DSH_HOME = $nativeHome
    $restored = (& $cli history --data-dir (Join-Path $nativeHome 'sessions') --workspace $fixture.workspace --session $fixture.sessionId) | ConvertFrom-Json
} finally {
    $env:DSH_HOME = $previousNativeHome
}
if ($LASTEXITCODE -ne 0 -or $restored.header.id -ne $fixture.sessionId -or $restored.events.Count -ne $fixture.events) {
    throw 'The native CLI could not read the shared history fixture.'
}

function Read-ProcessTreeMemory($id) {
    try {
        $processes = @(Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,CreationDate,WorkingSetSize)
    } catch {
        return $null
    }
    $rootProcess = $processes | Where-Object ProcessId -eq $id | Select-Object -First 1
    if (-not $rootProcess) { return $null }
    $tree = @{ ([uint32]$id) = $rootProcess.CreationDate }
    do {
        $before = $tree.Count
        foreach ($entry in $processes) {
            $parentStarted = $tree[$entry.ParentProcessId]
            if ($null -ne $parentStarted -and $entry.CreationDate -ge $parentStarted) {
                $tree[$entry.ProcessId] = $entry.CreationDate
            }
        }
    } while ($before -ne $tree.Count)
    $running = @($processes | Where-Object { $tree.ContainsKey($_.ProcessId) })
    [pscustomobject]@{ processes = $running.Count; workingSetBytes = ($running | Measure-Object -Property WorkingSetSize -Sum).Sum }
}

function Measure-Startup($engine, $pair) {
    $path = if ($engine -eq 'native') { $native } else { $official }
    $start = [Diagnostics.ProcessStartInfo]::new($path)
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WorkingDirectory = $fixture.workspace
    [void]$start.Environment.Remove('ELECTRON_RUN_AS_NODE')
    $start.Environment['DSH_TELEMETRY_DISABLED'] = '1'
    $start.Environment['DSHR_BENCHMARK_MODEL_KEY'] = 'synthetic-dshr-desktop-benchmark'
    foreach ($proxy in @('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY')) {
        $start.Environment[$proxy] = 'http://127.0.0.1:9'
    }
    $start.Environment['NO_PROXY'] = 'localhost,127.0.0.1'
    [void]$start.Environment.Remove('DSHR_RENDER_PROBE_CONFIG')
    if ($MeasureRender) {
        $configPath = Join-Path $fixturePath "$engine-$pair-render-config.json"
        $framesPath = Join-Path $fixturePath "$engine-$pair-frames.json"
        [pscustomobject]@{
            sessionId = $fixture.sessionId
            firstTurn = 1
            lastTurn = $Turns
            oldestPrefix = '第 1 轮的问题。'
            newestPrefix = "保存并验证会话历史。$Turns"
            reportPath = $framesPath
        } | ConvertTo-Json | Set-Content -LiteralPath $configPath -Encoding utf8
    }
    if ($engine -eq 'native') {
        $start.Environment['DSHR_DESKTOP_HOME'] = $nativeHome
        $start.Environment['DSHR_DESKTOP_DSH'] = $official
        $start.Environment['DSH_HOME'] = $nativeHome
        [void]$start.Environment.Remove('DSHR_DESKTOP_SCRIPT')
        if ($MeasureRender) { $start.Environment['DSHR_RENDER_PROBE_CONFIG'] = $configPath }
    } else {
        $start.Environment['DSH_HOME'] = $officialHome
        $start.Environment['DSH_AGENTS_HOME'] = Join-Path $officialHome 'agents'
        $start.ArgumentList.Add("--user-data-dir=$officialProfile")
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
        $listener.Start()
        $inspector = $listener.LocalEndpoint.Port
        $listener.Stop()
        $start.ArgumentList.Add("--inspect=127.0.0.1:$inspector")
        if ($MeasureRender) {
            $portFile = Join-Path $officialProfile 'DevToolsActivePort'
            if (Test-Path -LiteralPath $portFile) { Remove-Item -LiteralPath $portFile }
            $start.ArgumentList.Add('--remote-debugging-port=0')
        }
        $start.ArgumentList.Add('--disable-background-networking')
        $start.ArgumentList.Add('--proxy-server=http://127.0.0.1:9')
    }

    $startedAt = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($start)
    try {
        do {
            $process.Refresh()
            if ($process.HasExited) { throw "$engine exited before initially showing a window ($($process.ExitCode))." }
            if ($process.MainWindowHandle -ne 0 -and $process.Responding) { break }
            Start-Sleep -Milliseconds 25
        } while ($clock.ElapsedMilliseconds -lt 45000)
        if ($process.MainWindowHandle -eq 0 -or -not $process.Responding) { throw "$engine did not show a responsive window." }
        $ready = [Math]::Round($clock.Elapsed.TotalMilliseconds, 1)
        $title = $process.MainWindowTitle
        if ($engine -eq 'native' -and $title -ne 'DSHR') { throw "Unexpected native window $title." }
        $observation = [ordered]@{ engine = $engine; pair = $pair; readyMs = $ready; window = $title }
        if ($MeasureRender) {
            if ($engine -eq 'native') {
                while (-not (Test-Path -LiteralPath $framesPath) -and -not $process.HasExited -and $clock.ElapsedMilliseconds -lt 45000) {
                    Start-Sleep -Milliseconds 35
                }
                if (-not (Test-Path -LiteralPath $framesPath)) { throw 'The render-probe build did not paint the expected native session rows.' }
                $frames = Get-Content -LiteralPath $framesPath -Raw | ConvertFrom-Json
            } else {
                $screenshot = if ($pair -eq 0) { Join-Path $fixturePath 'official-latest.png' } else { '' }
                $capture = & node (Join-Path $PSScriptRoot 'desktop-render-probe.mjs') $officialProfile $configPath $screenshot
                if ($LASTEXITCODE -ne 0) { throw 'The official Desktop did not display the expected session.' }
                $frames = $capture | ConvertFrom-Json
                $capture | Set-Content -LiteralPath $framesPath -Encoding utf8
            }
            $observation.startToNewestFrameMs = $frames.newestFrameMs - $startedAt
            $observation.jumpToOldestMs = $frames.oldestFrameMs - $frames.jumpRequestedMs
            $observation.returnToNewestMs = $frames.returnedFrameMs - $frames.returnRequestedMs
            $memoryNotBefore = $frames.returnedFrameMs + 750
            $remaining = $memoryNotBefore - [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
            if ($remaining -gt 0) { Start-Sleep -Milliseconds $remaining }
            $observation.memoryAfterReturn = Read-ProcessTreeMemory $process.Id
        }
        if ($engine -eq 'native') {
            if (-not $process.CloseMainWindow()) { throw 'DSHR did not accept a normal window close.' }
        } else {
            & node (Join-Path $PSScriptRoot 'desktop-startup-fixture.mjs') --quit $inspector $process.Id
            if ($LASTEXITCODE -ne 0) { throw 'The isolated official Desktop did not accept an application quit.' }
        }
        if (-not $process.WaitForExit(10000) -or $process.ExitCode -ne 0) {
            throw "$engine could not exit its benchmark instance normally."
        }
        $observation.exitCode = $process.ExitCode
        [pscustomobject]$observation
    } finally {
        if (-not $process.HasExited) { $process.Kill($true); [void]$process.WaitForExit(5000) }
        $process.Dispose()
    }
}

function Summarize($rows, $engine, $field = 'readyMs') {
    $sorted = @($rows | Where-Object engine -eq $engine | ForEach-Object { $_.$field } | Sort-Object)
    $middle = ($sorted.Count - 1) / 2.0
    [pscustomobject]@{
        minimum = $sorted[0]
        median = [Math]::Round(($sorted[[Math]::Floor($middle)] + $sorted[[Math]::Ceiling($middle)]) / 2.0, 1)
        maximum = $sorted[-1]
    }
}

$launches = @(foreach ($pair in 0..$Samples) {
    $order = if ($pair % 2 -eq 0) { @('native', 'official') } else { @('official', 'native') }
    foreach ($engine in $order) { Measure-Startup $engine $pair }
})
$warm = @($launches | Where-Object pair -gt 0)
$result = [pscustomobject]@{
    metric = 'process start to the first visible and responsive Win32 main window'
    fixturePath = $fixturePath
    fixture = $fixture
    windows = [Environment]::OSVersion.VersionString
    otherOfficialProcessesAtStart = $officialProcessesAtStart
    nativeDesktopSha256 = (Get-FileHash -LiteralPath $native).Hash
    officialDesktopSha256 = (Get-FileHash -LiteralPath $official).Hash
    firstLaunch = @($launches | Where-Object pair -eq 0)
    warmLaunches = $warm
    warmSummaryMs = [pscustomobject]@{ native = Summarize $warm 'native'; official = Summarize $warm 'official' }
}
if ($MeasureRender) {
    $measurements = [ordered]@{}
    foreach ($field in @('startToNewestFrameMs', 'jumpToOldestMs', 'returnToNewestMs')) {
        $measurements[$field] = [pscustomobject]@{ native = Summarize $warm 'native' $field; official = Summarize $warm 'official' $field }
    }
    $result | Add-Member -NotePropertyName renderSummaryMs -NotePropertyValue ([pscustomobject]$measurements)
}
$result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $reportPath -Encoding utf8
$result | ConvertTo-Json -Depth 8
