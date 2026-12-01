param(
  [Parameter(Mandatory = $true)][string]$Workspace,
  [Parameter(Mandatory = $true)][string]$TrialRoot,
  [string]$Executable = 'target/release/dshr.exe'
)

$ErrorActionPreference = 'Stop'
$run = Join-Path ([IO.Path]::GetFullPath($TrialRoot)) ('cancel-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $run -Force | Out-Null
$model = Join-Path $run 'model.json'
'[{"calls":[{"name":"glob","arguments":{"pattern":"*.txt"}}]},{"text":["done"]}]' | Set-Content -LiteralPath $model -Encoding utf8NoBOM

$start = [Diagnostics.ProcessStartInfo]::new((Resolve-Path -LiteralPath $Executable).Path)
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$null = $start.Environment.Remove('PATH')
foreach ($argument in @('run', '--workspace', (Resolve-Path -LiteralPath $Workspace).Path,
    '--session', 'cancel', '--data-dir', (Join-Path $run 'sessions'), '--script', $model,
    '--allow-tool', 'glob', '--cancel-after-ms', '175', '--json', '--', 'Cancel an active search')) {
  $start.ArgumentList.Add($argument)
}

$child = [Diagnostics.Process]::Start($start)
try {
  $messages = [Collections.Generic.List[object]]::new()
  $reader = $child.StandardOutput
  $stderr = $child.StandardError.ReadToEndAsync()
  while ($null -ne ($line = $reader.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(10)).GetAwaiter().GetResult())) {
    $message = ConvertFrom-Json $line
    $messages.Add($message)
    if ($message.event.type -eq 'tool/call') { break }
  }

  $searchPid = $null
  $timer = [Diagnostics.Stopwatch]::StartNew()
  while (-not $searchPid -and -not $child.HasExited -and $timer.ElapsedMilliseconds -lt 350) {
    $search = Get-Process -Name dshr-rg -ErrorAction SilentlyContinue |
      Where-Object { $_.Parent.Id -eq $child.Id } | Select-Object -First 1
    if ($search) { $searchPid = $search.Id } else { Start-Sleep -Milliseconds 5 }
  }
  while ($null -ne ($line = $reader.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds(10)).GetAwaiter().GetResult())) {
    $messages.Add((ConvertFrom-Json $line))
  }
  if (-not $child.WaitForExit(10000)) { throw 'CLI did not quit after cancellation' }
  $result = $messages | Where-Object { $_.event.type -eq 'tool/result' } | Select-Object -First 1
  $turn = $messages | Where-Object { $_.event.type -eq 'turn/end' } | Select-Object -First 1
  $stillRunning = $searchPid -and (Get-Process -Id $searchPid -ErrorAction SilentlyContinue)
  if ($child.ExitCode -ne 130 -or -not $searchPid -or $stillRunning -or
    $turn.event.data.reason.kind -ne 'aborted' -or -not $result.event.data.message.isError) {
    throw "exit=$($child.ExitCode), observed ripgrep=$searchPid, remaining=$stillRunning, stderr=$($stderr.Result)"
  }

  [ordered]@{
    exitCode = $child.ExitCode
    nativeSearchStarted = $true
    ripgrepGoneBeforeReturn = $true
    turnReason = $turn.event.data.reason.kind
    toolError = $result.event.data.error.code
    usedAdjacentRipgrep = $true
    nodeAbsentFromPath = $true
  } | ConvertTo-Json
} finally {
  if (-not $child.HasExited) {
    $child.Kill()
    $child.WaitForExit()
  }
  $child.Dispose()
}
