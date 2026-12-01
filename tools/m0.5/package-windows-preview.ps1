param(
    [Parameter(Mandatory)][string]$DshInstall,
    [string]$OutputDirectory,
    [string]$RustNotices
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$installRoot = (Resolve-Path -LiteralPath $DshInstall).Path
$package = Join-Path $installRoot 'node_modules\@vscode\ripgrep-win32-x64'
$ripgrep = Join-Path $package 'bin\rg.exe'
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $ripgrep).Hash
if ($hash -ne 'F9DDE63498B3193F098355DBEC97AF99DC4F6B8FA0DF5ED04114A03012C042CB') {
    throw 'Expected the pinned Windows x64 ripgrep binary.'
}

$output = if ($OutputDirectory) { $OutputDirectory } else { Join-Path $repo 'target\preview' }
$stage = Join-Path $output ('stage-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $repo 'target\release\dshr.exe') -Destination $stage
Copy-Item -LiteralPath $ripgrep -Destination (Join-Path $stage 'dshr-rg.exe')
Copy-Item -LiteralPath (Join-Path $package 'LICENSE') -Destination (Join-Path $stage 'RIPGREP-LICENSE.txt')
Copy-Item -LiteralPath (Join-Path $repo 'crates\agent-core\src\fs_search\read-language-license.txt') -Destination (Join-Path $stage 'DSH-CODE-LANGUAGE-LICENSE.txt')
Copy-Item -LiteralPath (Join-Path $repo 'crates\agent-core\src\fs_search\mutation\jsdiff-license.txt') -Destination (Join-Path $stage 'JSDIFF-LICENSE.txt')
$preview = Join-Path $PSScriptRoot 'windows-preview'
Copy-Item -LiteralPath (Join-Path $preview 'README.md'),(Join-Path $preview 'try.ps1') -Destination $stage
Copy-Item -LiteralPath (Join-Path $preview 'IMAGE-CODECS-LICENSES.txt') -Destination $stage
Copy-Item -LiteralPath (Join-Path $preview 'WEB-MARKDOWN-LICENSE.txt') -Destination $stage
if ($RustNotices) {
    Copy-Item -LiteralPath (Resolve-Path -LiteralPath $RustNotices).Path -Destination (Join-Path $stage 'RUST-THIRD-PARTY-NOTICES.txt')
}

$archive = Join-Path $output 'dshr-m0-windows-x64-preview.zip'
$entries = Get-ChildItem -LiteralPath $stage -File | Select-Object -ExpandProperty FullName
Compress-Archive -LiteralPath $entries -DestinationPath $archive -Force
[PSCustomObject]@{
    Archive = $archive
    SHA256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash
}
