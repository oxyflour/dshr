param(
    [ValidatePattern('^v?\d+\.\d+\.\d+$')][string]$NodeVersion = 'v24.22.3',
    [string]$SourceRoot,
    [string]$OutputDirectory
)

# Reproducible CI/release build script for Windows x64 shared libnode.dll matching DSH's pinned Node 24 LTS version.
# Produces: libnode.dll, libnode.lib, include/node/, LICENSE, and sha256.json.

$ErrorActionPreference = 'Stop'
$tag = if ($NodeVersion.StartsWith('v')) { $NodeVersion } else { "v$NodeVersion" }
$ver = $tag.Substring(1)
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$outDir = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $repo "target\libnode-$tag" }
$srcDir = if ($SourceRoot) { (Resolve-Path -LiteralPath $SourceRoot).Path } else { Join-Path $repo "target\node-src-$tag" }

if (-not (Test-Path -LiteralPath (Join-Path $srcDir 'vcbuild.bat') -PathType Leaf)) {
    throw @"
Node.js source tree not found at $srcDir.
Clone or extract https://nodejs.org/dist/$tag/node-$tag.tar.gz into $srcDir (or pass -SourceRoot), then re-run:
  powershell -File tools/uc/build-libnode.ps1 -NodeVersion $tag -SourceRoot <path>
"@
}

Write-Host "Building shared libnode.dll for Node.js $tag (Windows x64 Release, /MD, no pointer compression)..."
Push-Location -LiteralPath $srcDir
try {
    & .\vcbuild.bat x64 release dll nosign nobuild-v8-with-gn
    if ($LASTEXITCODE -ne 0) {
        throw "vcbuild.bat failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

$releaseDir = Join-Path $srcDir 'Release'
$dll = Join-Path $releaseDir 'libnode.dll'
$lib = Join-Path $releaseDir 'libnode.lib'
if (-not (Test-Path -LiteralPath $dll -PathType Leaf) -or -not (Test-Path -LiteralPath $lib -PathType Leaf)) {
    throw "Expected $dll and $lib after vcbuild.bat."
}

New-Item -ItemType Directory -Path $outDir -Force | Out-Null
Copy-Item -LiteralPath $dll -Destination (Join-Path $outDir 'libnode.dll') -Force
Copy-Item -LiteralPath $lib -Destination (Join-Path $outDir 'libnode.lib') -Force
if (Test-Path -LiteralPath (Join-Path $releaseDir 'libnode.pdb')) {
    Copy-Item -LiteralPath (Join-Path $releaseDir 'libnode.pdb') -Destination (Join-Path $outDir 'libnode.pdb') -Force
}
Copy-Item -LiteralPath (Join-Path $srcDir 'LICENSE') -Destination (Join-Path $outDir 'LICENSE') -Force

$includeTarget = Join-Path $outDir "node-$tag\include\node"
New-Item -ItemType Directory -Path $includeTarget -Force | Out-Null
Copy-Item -Path (Join-Path $srcDir 'src\*.h') -Destination $includeTarget -Force
foreach ($sub in @('deps\v8\include\*', 'deps\uv\include\*', 'deps\openssl\openssl\include\*')) {
    $p = Join-Path $srcDir $sub
    if (Test-Path -Path $p) {
        Copy-Item -Path $p -Destination $includeTarget -Recurse -Force
    }
}

# Verify exported Node embedding symbols when dumpbin is available.
$dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
if ($dumpbin) {
    $exports = & $dumpbin.Source /EXPORTS (Join-Path $outDir 'libnode.dll') | Out-String
    if ($exports -notmatch 'CommonEnvironmentSetup' -or $exports -notmatch 'Start@node') {
        throw 'Built libnode.dll is missing expected node::Start / CommonEnvironmentSetup exports.'
    }
}

$dllHash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $outDir 'libnode.dll')).Hash.ToLowerInvariant()
$libHash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $outDir 'libnode.lib')).Hash.ToLowerInvariant()
$manifest = [ordered]@{
    nodeVersion = $tag
    abi = 137
    platform = 'win32-x64'
    crt = 'MD'
    shared = $true
    libnodeDllSha256 = $dllHash
    libnodeDllBytes = (Get-Item -LiteralPath (Join-Path $outDir 'libnode.dll')).Length
    libnodeLibSha256 = $libHash
}
$manifest | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $outDir 'sha256.json') -Encoding UTF8
Write-Host "Staged libnode $tag to $outDir (SHA-256: $dllHash)"
