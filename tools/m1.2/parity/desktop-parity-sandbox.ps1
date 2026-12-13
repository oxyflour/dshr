# Stage only the fixture and binaries. Never share the user's DSH profile.
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot\..\..\..").Path
$shared = "$repo\tools\m1.4"
$root = Join-Path $repo ('.tmp\desktop-parity\' + [guid]::NewGuid().ToString('N'))
$stage = "$root\input"
$out = "$root\output"
$official = if ($env:DSHR_DESKTOP_DSH) { Split-Path $env:DSHR_DESKTOP_DSH } else { "$HOME\AppData\Local\Programs\DeepSeek Harness" }
if (Get-Process WindowsSandboxClient -ErrorAction SilentlyContinue) { throw 'An existing Sandbox session is open' }
New-Item -ItemType Directory -Path $out,"$stage\tools\m1.2\parity","$stage\tools\m1.4","$stage\tools\dsh","$stage\tools\m0.5","$stage\docs\progress\evidence\m0.1" | Out-Null
Write-Host $out
Copy-Item "$repo\target\debug\dshr.exe" $stage
Copy-Item "$PSScriptRoot\desktop-parity-guest.py","$PSScriptRoot\desktop-parity-ready.mjs" "$stage\tools\m1.2\parity"
Copy-Item "$shared\desktop_job.py","$shared\desktop_input.py" "$stage\tools\m1.4"
$src = New-Item -ItemType Directory -Path "$stage\crates\plugin-host\src"
foreach ($module in 'code_highlight','executor-protocol','call-frame','attachments') {
    Copy-Item "$repo\crates\plugin-host\src\$module.mjs" $src.FullName
}
Copy-Item "$shared\desktop-startup-fixture.mjs","$shared\desktop-renderer.mjs" "$stage\tools\m1.4"
Copy-Item "$repo\tools\dsh\desktop-asar.mjs" "$stage\tools\dsh"
Copy-Item "$repo\tools\m0.5\session-history-fixture.mjs" "$stage\tools\m0.5"
Copy-Item "$repo\docs\progress\evidence\m0.1\baseline.json" "$stage\docs\progress\evidence\m0.1"
Copy-Item (Get-Command node.exe).Source $stage
$python = if (Test-Path C:\Python312\python.exe) { 'C:\Python312' } else { Split-Path (Get-Command python.exe).Source }
function Copy-TestRuntime($source, $dest, $excluded) {
    robocopy $source $dest /E /XJ /R:1 /W:1 /XD $excluded /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Copy failed: $source" }
}
Copy-TestRuntime $python "$stage\python" @('site-packages','__pycache__','test','Doc','Scripts','libs','include','tcl')
Copy-TestRuntime "$python\Lib\site-packages\PIL" "$stage\PIL" @('__pycache__')
Copy-Item "$env:windir\System32\vcruntime140*.dll","$env:windir\System32\msvcp140*.dll" $stage -Exclude '*d.dll'
# GPUI debug builds load shaders relative to the compile-time crate directory.
$shader = (Resolve-Path "$repo\target\m1-core-cargo-home\registry\src\*\gpui-0.2.2\src\platform\windows").Path
Copy-Item "$shader\*.hlsl" $stage
$shader | Set-Content "$stage\shader-path.txt" -Encoding utf8
# One sequential transfer avoids thousands of round trips to the mapped drive.
tar.exe -cf "$stage\official.tar" -C $official .
if ($LASTEXITCODE) { throw 'Cannot stage official release' }
@'
@echo off
cd /d C:\
mkdir C:\DSH
tar.exe -xf C:\Input\official.tar -C C:\DSH > C:\Result\setup.log 2>&1
if errorlevel 1 goto failed
robocopy C:\Input C:\Run /E /XF official.tar /R:1 /W:1 /NFL /NDL >> C:\Result\setup.log
if errorlevel 8 goto failed
cd /d C:\Run
set PATH=C:\Run;%PATH%
set PYTHONPATH=C:\Run;C:\Run\tools\m1.4
python\python.exe -B -u -X utf8 tools\m1.2\parity\desktop-parity-guest.py > C:\Result\guest.log 2>&1
:failed
echo %errorlevel% > C:\Result\exit.txt
shutdown /s /t 0
'@ | Set-Content "$stage\start.cmd" -Encoding ascii
$maps = foreach ($pair in @(@($stage,'Input'),@($out,'Result'))) {
    $path = [Security.SecurityElement]::Escape($pair[0])
    $ro = if ($pair[1] -eq 'Result') { 'false' } else { 'true' }
    "<MappedFolder><HostFolder>$path</HostFolder><SandboxFolder>C:\$($pair[1])</SandboxFolder><ReadOnly>$ro</ReadOnly></MappedFolder>"
}
@"
<Configuration>
<Networking>Disable</Networking><ClipboardRedirection>Disable</ClipboardRedirection>
<MappedFolders>$maps</MappedFolders>
<LogonCommand><Command>cmd.exe /c C:\Input\start.cmd</Command></LogonCommand>
</Configuration>
"@ | Set-Content "$root\parity.wsb" -Encoding utf8
Start-Process "$env:windir\System32\WindowsSandbox.exe" -ArgumentList ('"' + "$root\parity.wsb" + '"') -WindowStyle Hidden
$end = (Get-Date).AddMinutes(6)
$client = $null
while (!(Test-Path "$out\exit.txt") -and (Get-Date) -lt $end) {
    if (!$client -and (Test-Path "$out\setup.log")) { $client = Get-Process WindowsSandboxClient -ErrorAction SilentlyContinue }
    Start-Sleep 2
}
if (!(Test-Path "$out\exit.txt")) { throw "Sandbox timeout, see $out" }
if ($client -and !$client.WaitForExit(5000)) {
    $client.Refresh()
    if (!$client.HasExited) { [void]$client.CloseMainWindow() }
}
# Drop only this batch's private staging tree, never the writable evidence directory.
if ((Resolve-Path -LiteralPath $stage).Path -eq "$root\input" -and
    $root.StartsWith("$repo\.tmp\desktop-parity\") -and !(Get-Item -LiteralPath $stage).LinkType) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
Get-Content "$out\guest.log" -ErrorAction SilentlyContinue
& "$python\python.exe" -B -X utf8 "$PSScriptRoot\desktop-parity-report.py" $out
if ($LASTEXITCODE -or [int](Get-Content "$out\exit.txt")) { throw "Parity incomplete or failed, see $out\index.html" }
