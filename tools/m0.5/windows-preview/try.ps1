param([string]$DshInstall)

$ErrorActionPreference = 'Stop'
$cli = Join-Path $PSScriptRoot 'dshr.exe'
$trial = Join-Path ([IO.Path]::GetTempPath()) ('dshr-preview-' + [Guid]::NewGuid().ToString('N'))
$workspace = Join-Path $trial 'workspace'
$sessions = Join-Path $trial 'sessions'
New-Item -ItemType Directory -Path $workspace | Out-Null
$fixture = @('Example file', 'needle is on line two', 'The last line.') -join [Environment]::NewLine
[IO.File]::WriteAllText((Join-Path $workspace 'sample.txt'), $fixture)
$model = Join-Path $trial 'model.json'
$steps = @(@{ calls = @(
    @{ name = 'glob'; arguments = @{ pattern = '*.txt' } }
    @{ name = 'grep'; arguments = @{ pattern = 'needle'; path = 'sample.txt' } }
) })
$grants = @('--allow-tool', 'glob', '--allow-tool', 'grep', '--allow-tool', 'read', '--allow-tool', 'write', '--allow-tool', 'edit', '--allow-tool', 'todo_write', '--allow-tool', 'working_directory', '--allow-tool', 'skill')
$expectedToolResults = 8
$expectedCwd = Join-Path $workspace 'nested'
New-Item -ItemType Directory -Path $expectedCwd | Out-Null
if ($DshInstall) {
    $installation = (Resolve-Path -LiteralPath $DshInstall).Path
    $grants += @('--dsh-install', $installation, '--read-backend', 'dsh', '--mutation-backend', 'dsh', '--working-directory-backend', 'dsh', '--skill-backend', 'dsh', '--dsh-tools')
}
$skill = Join-Path $workspace '.dsh\skills\dshr-preview-fixture'
New-Item -ItemType Directory -Path $skill | Out-Null
[IO.File]::WriteAllText((Join-Path $workspace '.git'), 'Preview project marker')
[IO.File]::WriteAllText((Join-Path $skill 'SKILL.md'), @'
---
name: dshr-preview-fixture
description: Preview skill catalog fixture
---
The preview skill body was loaded.
'@)
$steps += @{ calls = @(@{ name = 'read'; arguments = @{ file_path = 'sample.txt'; offset = 2; limit = 1 } }) }
$steps += @{ calls = @(@{ name = 'write'; arguments = @{ file_path = 'created.txt'; content = 'Created by write.' } }) }
$steps += @{ calls = @(@{ name = 'edit'; arguments = @{ file_path = 'created.txt'; old_string = 'write'; new_string = 'write and edit' } }) }
$steps += @{ calls = @(@{ name = 'skill'; arguments = @{ name = 'dshr-preview-fixture' } }) }
$steps += @{ calls = @(@{ name = 'working_directory'; arguments = @{ cd = 'nested' } }) }
$steps += @{ calls = @(@{ name = 'todo_write'; arguments = @{ todos = @(@{ content = 'Verify preview'; status = 'completed' }) } }) }
$steps += @{ text = @('Offline workflow passed.') }
[IO.File]::WriteAllText($model, (ConvertTo-Json -InputObject $steps -Depth 10))

$options = @('--data-dir', $sessions, '--session', 'preview')
$previousHome = $env:DSH_HOME
$previousAgentsHome = $env:DSH_AGENTS_HOME
$previousBundled = $env:DSH_BUNDLED_SKILL_DIR
try {
    $env:DSH_HOME = Join-Path $trial 'home'
    $env:DSH_AGENTS_HOME = Join-Path $trial 'agents-home'
    $env:DSH_BUNDLED_SKILL_DIR = $null
    & $cli run @options --workspace $workspace --permission-mode workspace-write --script $model @grants -- 'Search the sample workspace.'
    if ($LASTEXITCODE -ne 0) { throw "dshr run exited $LASTEXITCODE" }
} finally {
    $env:DSH_HOME = $previousHome
    $env:DSH_AGENTS_HOME = $previousAgentsHome
    $env:DSH_BUNDLED_SKILL_DIR = $previousBundled
}

$nextModel = Join-Path $trial 'next.json'
[IO.File]::WriteAllText($nextModel, '[{"text":["History resumed."]}]')
& $cli run @options --script $nextModel -- 'Resume the preview session.'
if ($LASTEXITCODE -ne 0) { throw "dshr resume exited $LASTEXITCODE" }

$document = & $cli history @options
if ($LASTEXITCODE -ne 0) { throw "dshr history exited $LASTEXITCODE" }
$history = ($document -join [Environment]::NewLine) | ConvertFrom-Json
$turns = @($history.events | Where-Object type -eq 'turn/start')
$toolResults = @($history.events | Where-Object type -eq 'tool/result')
if ($turns.Count -ne 2 -or $toolResults.Count -ne $expectedToolResults -or @($toolResults | Where-Object { $_.data.message.isError }).Count -gt 0) {
    throw 'Preview session verification failed.'
}
if ([IO.File]::ReadAllText((Join-Path $workspace 'created.txt')) -cne 'Created by write and edit.') {
    throw 'Preview file mutation verification failed.'
}
$projectionText = & $cli projections @options
if ($LASTEXITCODE -ne 0) { throw "dshr projections exited $LASTEXITCODE" }
$projection = ($projectionText -join [Environment]::NewLine) | ConvertFrom-Json
if ($projection.asOfSeq -ne ($history.events.Count - 1) -or $projection.values.workingDirectory -ine $expectedCwd) {
    throw 'Preview session projections did not match the stored history.'
}
$todoWrites = @($history.events | Where-Object type -eq 'todo/write')
if ($todoWrites.Count -ne 1 -or $todoWrites[0].data.todos[0].content -cne 'Verify preview') {
    throw 'Preview todo tool did not write its result to history.'
}
$directoryChanges = @($history.events | Where-Object type -eq 'working-directory/change')
$directoryNotices = @($history.events | Where-Object { $_.type -eq 'user/message' -and $_.data.source.kind -eq 'working-directory' })
if ($directoryChanges.Count -ne 1 -or $directoryChanges[0].data.cwd -ine $expectedCwd -or
    $directoryNotices.Count -ne 1 -or $directoryNotices[0].data.content[0].text -cnotlike '*nested*') {
    throw 'Preview working directory change or notification did not match the stored history.'
}
$skillCatalog = @($history.events | Where-Object { $_.type -eq 'user/message' -and $_.data.source.kind -eq 'skill-catalog' })
$skillResult = @($toolResults | Where-Object { $_.data.message.content[0].text -clike '*The preview skill body was loaded.*' })
if (@($skillCatalog[0].data.source.entries | Where-Object name -ceq 'dshr-preview-fixture').Count -ne 1 -or $skillResult.Count -ne 1) {
    throw 'Preview skill catalog or loaded skill did not match the stored history.'
}
$queryInput = @(
    '{"op":"readSurface","args":["preview"]}',
    '{"op":"searchSessions","args":[{"query":"needle"}]}'
)
$nativeQuery = @($queryInput | & $cli query --data-dir $sessions --query-backend rust)
if ($LASTEXITCODE -ne 0 -or $nativeQuery.Count -ne 2) { throw 'Preview native session query failed.' }
$surface = $nativeQuery[0] | ConvertFrom-Json
$search = $nativeQuery[1] | ConvertFrom-Json
if (!$surface.ok -or $surface.result.session.id -cne 'preview' -or
    $surface.result.capturedThroughSeq -ne ($history.events.Count - 1) -or
    $search.error.code -cne 'SESSION_QUERY_SEARCH_DISABLED') {
    throw 'Preview native session query did not match the stored history.'
}
if ($DshInstall) {
    $fallbackProjection = & $cli projections @options --dsh-install $installation --persistence dsh
    if ($LASTEXITCODE -ne 0 -or ($fallbackProjection -join '') -cne ($projectionText -join '')) {
        throw 'Preview original session projections did not match the native result.'
    }
    $queryOutput = @($queryInput | & $cli query --data-dir $sessions --dsh-install $installation --query-backend dsh)
    if ($LASTEXITCODE -ne 0 -or $queryOutput.Count -ne 2) { throw 'Preview session query failed.' }
    $surface = $queryOutput[0] | ConvertFrom-Json
    $search = $queryOutput[1] | ConvertFrom-Json
    if (!$surface.ok -or $surface.result.session.id -cne 'preview' -or $search.error.code -cne 'SESSION_QUERY_SEARCH_DISABLED') {
        throw 'Preview session query did not match the default profile.'
    }
}
$copy = Join-Path $trial 'headless-copy'
$exportText = & $cli export-headless @options --output-data-dir $copy
if ($LASTEXITCODE -ne 0) { throw "dshr export-headless exited $LASTEXITCODE" }
$export = ($exportText -join [Environment]::NewLine) | ConvertFrom-Json
$firstSurface = $history.events | Where-Object surfaceOp | Select-Object -First 1
if ($export.sessionId -cne 'preview' -or $export.cwd -cne $workspace -or $export.systemHeadAdded -ne $false -or
    $export.events -ne $history.events.Count -or $firstSurface.type -cne 'system/message') {
    throw 'Preview Headless session export did not preserve the session and its system head.'
}
$copiedHistory = & $cli history --data-dir $copy --session preview
if ($LASTEXITCODE -ne 0 -or ($copiedHistory -join '') -cne ($document -join '')) {
    throw 'Preview Headless session export did not preserve history.'
}
$headless = & $cli headless --data-dir $sessions --workspace $workspace --script $nextModel --json -- 'Run the Headless example.'
if ($LASTEXITCODE -ne 0) { throw 'Preview Headless run failed.' }
$records = @($headless | ForEach-Object { ConvertFrom-Json -InputObject $_ })
$headlessId = $records[0].sessionId
if ($records[0].type -cne 'session' -or !$headlessId -or $records[-1].type -cne 'final' -or
    $records[-1].reason.kind -cne 'completed' -or $records[-1].text -cne 'History resumed.') {
    throw 'Preview Headless event stream did not match the workflow.'
}
$headless = 'Continue the Headless example.' | & $cli headless --data-dir $sessions --workspace $workspace --script $nextModel --json --session-id $headlessId -
if ($LASTEXITCODE -ne 0) { throw 'Preview Headless resume from stdin failed.' }
$records = @($headless | ForEach-Object { ConvertFrom-Json -InputObject $_ })
$newTurn = @($records | Where-Object phase -ceq 'turn_start')
if ($records[-1].sessionId -cne $headlessId -or $newTurn.Count -ne 1 -or $newTurn[0].turn -ne 2 -or
    $records[-1].reason.kind -cne 'completed') {
    throw 'Preview Headless resume did not preserve the session.'
}
Write-Output "Session directory: $sessions"
Write-Output "Headless copy: $copy"
