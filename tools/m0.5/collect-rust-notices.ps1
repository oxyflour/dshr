param(
    [Parameter(Mandatory)][string]$Output,
    [string]$Cargo = 'cargo'
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$metadata = & $Cargo metadata --manifest-path (Join-Path $repo 'Cargo.toml') --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata could not resolve the Windows build' }
$graph = $metadata | ConvertFrom-Json
$root = $graph.packages | Where-Object name -eq 'dshr-agent-core'
$nodes = @{}
foreach ($node in $graph.resolve.nodes) { $nodes[$node.id] = $node }

$queue = [Collections.Generic.Queue[string]]::new()
$seen = [Collections.Generic.HashSet[string]]::new()
$queue.Enqueue($root.id)
$id = ''
while ($queue.TryDequeue([ref]$id)) {
    if (-not $seen.Add($id)) { continue }
    foreach ($dep in $nodes[$id].deps) {
        if ($dep.dep_kinds | Where-Object { $_.kind -ne 'dev' }) { $queue.Enqueue($dep.pkg) }
    }
}

$packages = $graph.packages | Where-Object { $_.source -and $seen.Contains($_.id) } | Sort-Object name, version
$notices = [Text.StringBuilder]::new()
$null = $notices.AppendLine('Rust third-party notices for the Windows x64 dshr executable')
foreach ($crate in $packages) {
    $null = $notices.AppendLine().AppendLine("$($crate.name) $($crate.version)")
    if ($crate.license) { $null = $notices.AppendLine("Declared license: $($crate.license)") }
    $directory = Split-Path -LiteralPath $crate.manifest_path
    $files = Get-ChildItem -LiteralPath $directory -File | Where-Object {
        $_.Name -match '^(LICENSE|COPYING|NOTICE|COPYRIGHT)([._-].*)?$'
    } | Sort-Object Name
    if ($crate.license_file) {
        $file = Get-Item -LiteralPath (Join-Path $directory $crate.license_file)
        if ($files.FullName -notcontains $file.FullName) { $files = @($files) + $file }
    }
    foreach ($file in $files) {
        $null = $notices.AppendLine().AppendLine($file.Name).AppendLine(
            [IO.File]::ReadAllText($file.FullName).TrimEnd())
    }
}
$notices.ToString() | Set-Content -LiteralPath $Output -Encoding utf8
