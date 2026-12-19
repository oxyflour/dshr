param(
    [Parameter(Mandatory)][string]$OfficialDesktop,
    [Parameter(Mandatory)][string]$RustNotices,
    [string]$BinaryDirectory,
    [string]$OutputDirectory,
    [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+$')][string]$Version = '0.1.0'
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$parsedVersion = [version]$Version
if ($parsedVersion.Major -gt 255 -or $parsedVersion.Minor -gt 255 -or $parsedVersion.Build -gt 65535) {
    throw 'Windows Installer requires an MSI version in the range 255.255.65535.'
}
$Version = $parsedVersion.ToString(3)
$binaries = if ($BinaryDirectory) { (Resolve-Path -LiteralPath $BinaryDirectory).Path } else { Join-Path $repo 'target\m1-static-release\x86_64-pc-windows-msvc\release' }
$output = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $repo 'target\m1-desktop-preview' }
$stage = Join-Path $output ('stage-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage -Force | Out-Null

$payload = [ordered]@{
    CliExe = 'dshr.exe'
    LibNodeLibrary = 'libnode.dll'
    RipgrepExe = 'dshr-rg.exe'
    Readme = 'README.md'
    RipgrepLicense = 'RIPGREP-LICENSE.txt'
    NodeLicense = 'NODE-LICENSE.txt'
    LanguageLicense = 'DSH-CODE-LANGUAGE-LICENSE.txt'
    JsdiffLicense = 'JSDIFF-LICENSE.txt'
    ImageLicenses = 'IMAGE-CODECS-LICENSES.txt'
    MarkdownLicense = 'WEB-MARKDOWN-LICENSE.txt'
    RustNotices = 'RUST-THIRD-PARTY-NOTICES.txt'
}
Copy-Item -LiteralPath (Join-Path $binaries $payload.CliExe) -Destination $stage
$bytes = [IO.File]::ReadAllBytes((Join-Path $stage $payload.CliExe))
if ([BitConverter]::ToUInt16($bytes, 0) -ne 0x5a4d -or
    [BitConverter]::ToUInt32($bytes, [BitConverter]::ToInt32($bytes, 60)) -ne 0x4550 -or
    [BitConverter]::ToUInt16($bytes, [BitConverter]::ToInt32($bytes, 60) + 4) -ne 0x8664) {
    throw 'Expected a Windows x64 dshr.exe.'
}
$libnodeSource = Join-Path $binaries $payload.LibNodeLibrary
if (-not (Test-Path -LiteralPath $libnodeSource -PathType Leaf)) {
    $libnodeSource = Join-Path $repo 'target\libnode-v24.10.0\libnode.dll'
}
if (-not (Test-Path -LiteralPath $libnodeSource -PathType Leaf)) {
    throw "Missing libnode.dll at $binaries or target\libnode-v24.10.0."
}
Copy-Item -LiteralPath $libnodeSource -Destination (Join-Path $stage $payload.LibNodeLibrary)
$libnodeBytes = [IO.File]::ReadAllBytes((Join-Path $stage $payload.LibNodeLibrary))
if ([BitConverter]::ToUInt16($libnodeBytes, 0) -ne 0x5a4d -or
    [BitConverter]::ToUInt32($libnodeBytes, [BitConverter]::ToInt32($libnodeBytes, 60)) -ne 0x4550 -or
    [BitConverter]::ToUInt16($libnodeBytes, [BitConverter]::ToInt32($libnodeBytes, 60) + 4) -ne 0x8664) {
    throw 'Expected a Windows x64 libnode.dll.'
}
$nodeLicenseSource = Join-Path $binaries $payload.NodeLicense
if (-not (Test-Path -LiteralPath $nodeLicenseSource -PathType Leaf)) {
    $nodeLicenseSource = Join-Path $repo 'target\libnode-v24.10.0\node-v24.10.0\LICENSE'
}
if (-not (Test-Path -LiteralPath $nodeLicenseSource -PathType Leaf)) {
    throw 'Missing Node.js LICENSE for NODE-LICENSE.txt.'
}
Copy-Item -LiteralPath $nodeLicenseSource -Destination (Join-Path $stage $payload.NodeLicense)
if ($payload.Values -contains 'DeepSeek Harness.exe') {
    throw 'D-07/P-0012: DeepSeek Harness.exe must not be packaged.'
}
$cef = if ($env:CEF_PATH) { (Resolve-Path -LiteralPath $env:CEF_PATH).Path } else { $binaries }
$cefDll = Get-Item -LiteralPath (Join-Path $cef 'libcef.dll')
if ($cefDll.VersionInfo.FileVersion -notmatch '^154\.0\.33(?:[.+]|$)') {
    throw 'Use the pinned CEF 154.0.33 runtime.'
}
$cefFiles = [ordered]@{
    CefLibrary = 'libcef.dll'
    CefElf = 'chrome_elf.dll'
    CefD3d = 'd3dcompiler_47.dll'
    CefDxCompiler = 'dxcompiler.dll'
    CefDxil = 'dxil.dll'
    CefIcu = 'icudtl.dat'
    CefResources = 'resources.pak'
    CefScale100 = 'chrome_100_percent.pak'
    CefScale200 = 'chrome_200_percent.pak'
    CefV8 = 'v8_context_snapshot.bin'
    CefVulkan = 'vulkan-1.dll'
    CefSwiftshader = 'vk_swiftshader.dll'
    CefSwiftshaderManifest = 'vk_swiftshader_icd.json'
}
foreach ($entry in $cefFiles.GetEnumerator()) {
    Copy-Item -LiteralPath (Join-Path $cef $entry.Value) -Destination $stage
    $payload.Add($entry.Key, $entry.Value)
}
Copy-Item -LiteralPath (Join-Path $cef 'LICENSE.txt') -Destination (Join-Path $stage 'CEF-LICENSE.txt')
Copy-Item -LiteralPath (Join-Path $cef 'CREDITS.html') -Destination (Join-Path $stage 'CEF-CREDITS.html')
$payload.Add('CefLicense', 'CEF-LICENSE.txt')
$payload.Add('CefCredits', 'CEF-CREDITS.html')
$localeSource = Join-Path $cef 'locales'
if (-not (Test-Path -LiteralPath (Join-Path $localeSource 'en-US.pak') -PathType Leaf)) {
    throw 'The CEF runtime must include locales.'
}
$localeStage = Join-Path $stage 'locales'
New-Item -ItemType Directory -Path $localeStage | Out-Null
foreach ($locale in (Get-ChildItem -LiteralPath $localeSource -Filter '*.pak' -File | Sort-Object Name)) {
    Copy-Item -LiteralPath $locale.FullName -Destination $localeStage
    $payload.Add(('CefLocale_' + ($locale.BaseName -replace '-', '_')), ('locales\' + $locale.Name))
}
$mt = Get-Command mt.exe -ErrorAction SilentlyContinue
if ($mt) {
    $manifestTool = $mt.Source
} else {
    $sdkBin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $manifestTool = Get-ChildItem -LiteralPath $sdkBin -Directory |
        Where-Object Name -match '^\d+\.\d+\.\d+\.\d+$' |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName 'x64\mt.exe' } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
        Select-Object -First 1
}
if (!$manifestTool) { throw 'The Windows SDK manifest tool (mt.exe) is required.' }
# GPUI already embeds its DPI and common-controls settings. Merge into the
# staged application before the installer packages or signs it.
$manifest = Join-Path $repo 'crates\desktop\dshr.manifest'
$application = Join-Path $stage $payload.CliExe
& $manifestTool '-nologo' "-inputresource:$application;#1" '-manifest' $manifest "-outputresource:$application;#1"
if ($LASTEXITCODE -ne 0) { throw 'Could not merge the application console manifest.' }
$official = (Resolve-Path -LiteralPath $OfficialDesktop).Path
& node (Join-Path $PSScriptRoot 'desktop-preview-assets.mjs') $official $stage
if ($LASTEXITCODE -ne 0) { throw 'Could not stage the pinned Desktop ripgrep.' }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'windows-preview\README.md') -Destination $stage
Copy-Item -LiteralPath (Join-Path $repo 'crates\agent-core\src\fs_search\read-language-license.txt') -Destination (Join-Path $stage $payload.LanguageLicense)
Copy-Item -LiteralPath (Join-Path $repo 'crates\agent-core\src\fs_search\mutation\jsdiff-license.txt') -Destination (Join-Path $stage $payload.JsdiffLicense)
Copy-Item -LiteralPath (Join-Path $repo "tools\m0.5\windows-preview\$($payload.ImageLicenses)"), (Join-Path $repo "tools\m0.5\windows-preview\$($payload.MarkdownLicense)") -Destination $stage
Copy-Item -LiteralPath (Resolve-Path -LiteralPath $RustNotices).Path -Destination (Join-Path $stage $payload.RustNotices)

function InstallerGuid([string]$name) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([Text.Encoding]::UTF8.GetBytes("DSHR Desktop Windows x64/$name"))
        [guid]::new([byte[]]$bytes[0..15]).ToString('B').ToUpperInvariant()
    } finally { $sha.Dispose() }
}

$cabinet = 'dshr.cab'
$directive = Join-Path $stage 'payload.ddf'
@(
    '.OPTION EXPLICIT'
    '.Set Cabinet=ON'
    '.Set Compress=ON'
    '.Set CompressionType=MSZIP'
    '.Set MaxDiskSize=0'
    '.Set MaxCabinetSize=0'
    '.Set InfFileName=nul'
    '.Set RptFileName=nul'
    ".Set CabinetNameTemplate=$cabinet"
    '.Set DiskDirectoryTemplate=.'
    foreach ($entry in $payload.GetEnumerator()) {
        '"{0}" {1}' -f $entry.Value, $entry.Key
    }
) | Set-Content -LiteralPath $directive -Encoding Ascii
Push-Location -LiteralPath $stage
try {
    & (Join-Path $env:SystemRoot 'System32\makecab.exe') /V0 /F 'payload.ddf' | Out-Null
} finally { Pop-Location }
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $stage $cabinet))) {
    throw 'Could not build the application cabinet.'
}

$productCode = InstallerGuid "product/$Version"
$upgradeCode = InstallerGuid 'upgrade'
$productName = 'DSHR Desktop Preview'
$packagePath = Join-Path $stage 'desktop.msi'
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($packagePath, 3)

function Import-InstallerTable($name, $columns, $types, $keys, $rows) {
    $idt = "$name.idt"
    $text = @(($columns -join "`t"), ($types -join "`t"), ((@($name) + $keys) -join "`t"))
    $text += foreach ($row in $rows) { $row -join "`t" }
    Set-Content -LiteralPath (Join-Path $stage $idt) -Encoding Ascii -Value $text
    [void]$database.Import($stage, $idt)
}

Import-InstallerTable 'Property' @('Property','Value') @('s72','l0') @('Property') @(
    @('ProductName',$productName), @('Manufacturer','DSHR'), @('ProductLanguage','1033'),
    @('ProductCode',$productCode), @('ProductVersion',$Version), @('UpgradeCode',$upgradeCode),
    @('ARPNOMODIFY','1'), @('SecureCustomProperties','DSHROLDPRODUCTS;DSHRNEWERPRODUCT;INSTALLFOLDER')
)
Import-InstallerTable 'Directory' @('Directory','Directory_Parent','DefaultDir') @('s72','S72','l255') @('Directory') @(
    @('TARGETDIR','','SourceDir'), @('LocalAppDataFolder','TARGETDIR','.'),
    @('LocalPrograms','LocalAppDataFolder','Programs'), @('INSTALLFOLDER','LocalPrograms','DSHR'),
    @('CefLocales','INSTALLFOLDER','locales'),
    @('ProgramMenuFolder','TARGETDIR','.'), @('PersonalFolder','TARGETDIR','.')
)
Import-InstallerTable 'Feature' @('Feature','Feature_Parent','Title','Description','Display','Level','Directory_','Attributes') @('s38','S38','L64','L255','I2','i2','S72','i2') @('Feature') @(
    ,@('Desktop','',$productName,'',1,1,'INSTALLFOLDER',0)
)

$components = [Collections.Generic.List[object[]]]::new()
$featureComponents = [Collections.Generic.List[object[]]]::new()
$registry = [Collections.Generic.List[object[]]]::new()
$files = [Collections.Generic.List[object[]]]::new()
foreach ($entry in $payload.GetEnumerator()) {
    $id = $entry.Key
    $file = Get-Item -LiteralPath (Join-Path $stage $entry.Value)
    $directory = if ($id.StartsWith('CefLocale_')) { 'CefLocales' } else { 'INSTALLFOLDER' }
    $components.Add(@($id, (InstallerGuid "component/$id"), $directory, 260, '', $id))
    $featureComponents.Add(@('Desktop', $id))
    $registry.Add(@($id, 1, 'Software\DSHR\DesktopInstaller', $id, '[INSTALLFOLDER]', $id))
    $files.Add(@($id, $id, $file.Name, $file.Length, '', '', 16384, ($files.Count + 1)))
}
# Keep the installation-directory lookup used by the two-executable MSI.
$registry.Add(@('LegacyDesktopDirectory',1,'Software\DSHR\DesktopInstaller','DesktopExe','[INSTALLFOLDER]','CliExe'))
$components.Add(@('StartShortcut', (InstallerGuid 'component/StartShortcut'), 'ProgramMenuFolder', 260, '', 'StartShortcut'))
$featureComponents.Add(@('Desktop','StartShortcut'))
$registry.Add(@('StartShortcut',1,'Software\DSHR\DesktopInstaller','StartShortcut','#1','StartShortcut'))
Import-InstallerTable 'Component' @('Component','ComponentId','Directory_','Attributes','Condition','KeyPath') @('s72','S38','s72','i2','S255','S72') @('Component') $components
Import-InstallerTable 'FeatureComponents' @('Feature_','Component_') @('s38','s72') @('Feature_','Component_') $featureComponents
Import-InstallerTable 'Registry' @('Registry','Root','Key','Name','Value','Component_') @('s72','i2','l255','L255','L0','s72') @('Registry') $registry
Import-InstallerTable 'File' @('File','Component_','FileName','FileSize','Version','Language','Attributes','Sequence') @('s72','s72','l255','i4','S72','S20','I2','i2') @('File') $files
Import-InstallerTable 'Media' @('DiskId','LastSequence','DiskPrompt','Cabinet','VolumeLabel','Source') @('i2','i2','L64','S255','S32','S72') @('DiskId') @(
    ,@(1,$files.Count,'',"#$cabinet",'','')
)
Import-InstallerTable 'Shortcut' @('Shortcut','Directory_','Name','Component_','Target','Arguments','Description','Hotkey','Icon_','IconIndex','ShowCmd','WkDir','DisplayResourceDLL','DisplayResourceId','DescriptionResourceDLL','DescriptionResourceId') @('s72','s72','l128','s72','s72','S255','L255','I2','S72','I2','I2','S72','S255','I2','S255','I2') @('Shortcut') @(
    ,@('LaunchDSHR','ProgramMenuFolder',$productName,'StartShortcut','[#CliExe]','--profile desktop','DSHR Desktop','', '', '', 1,'PersonalFolder','','','','')
)
Import-InstallerTable 'LaunchCondition' @('Condition','Description') @('s255','l255') @('Condition') @(
    @('NOT ALLUSERS OR Installed','This package installs for the current Windows user.'),
    @('NOT DSHRNEWERPRODUCT OR Installed','A newer DSHR Desktop Preview is already installed.')
)
Import-InstallerTable 'Upgrade' @('UpgradeCode','VersionMin','VersionMax','Language','Attributes','Remove','ActionProperty') @('s38','S20','S20','S255','i4','S255','s72') @('UpgradeCode','VersionMin','VersionMax','Language','Attributes') @(
    @($upgradeCode,'',$Version,'',0,'','DSHROLDPRODUCTS'),
    @($upgradeCode,$Version,'','',2,'','DSHRNEWERPRODUCT')
)
# Remember a previous install directory before costing, including during uninstall.
Import-InstallerTable 'Signature' @('Signature','FileName','MinVersion','MaxVersion','MinSize','MaxSize','MinDate','MaxDate','Languages') @('s72','l255','S20','S20','I4','I4','I4','I4','S255') @('Signature') @()
Import-InstallerTable 'RegLocator' @('Signature_','Root','Key','Name','Type') @('s72','i2','s255','S255','I2') @('Signature_') @(
    ,@('InstalledDirectory',1,'Software\DSHR\DesktopInstaller','DesktopExe',18)
)
Import-InstallerTable 'AppSearch' @('Property','Signature_') @('s72','s72') @('Property') @(
    ,@('INSTALLFOLDER','InstalledDirectory')
)
Import-InstallerTable 'InstallExecuteSequence' @('Action','Condition','Sequence') @('s72','S255','I2') @('Action') @(
    @('FindRelatedProducts','',25), @('LaunchConditions','',100), @('AppSearch','',400), @('CostInitialize','',800),
    @('FileCost','',900), @('CostFinalize','',1000), @('InstallValidate','',1400),
    @('InstallInitialize','',1500), @('RemoveExistingProducts','DSHROLDPRODUCTS',1525), @('ProcessComponents','',1600),
    @('UnpublishFeatures','',1800), @('RemoveRegistryValues','',2600), @('RemoveShortcuts','',3200),
    @('RemoveFiles','',3500), @('InstallFiles','',4000), @('CreateShortcuts','',4500), @('WriteRegistryValues','',5000),
    @('RegisterUser','',6000), @('RegisterProduct','',6100), @('PublishFeatures','',6300),
    @('PublishProduct','',6400), @('InstallFinalize','',6600)
)
Import-InstallerTable 'AdminExecuteSequence' @('Action','Condition','Sequence') @('s72','S255','I2') @('Action') @(
    @('CostInitialize','',800), @('FileCost','',900), @('CostFinalize','',1000), @('InstallValidate','',1400),
    @('InstallInitialize','',1500), @('InstallAdminPackage','',3900), @('InstallFiles','',4000), @('InstallFinalize','',6600)
)

$stream = $installer.CreateRecord(2)
$stream.StringData(1) = $cabinet
[void]$stream.SetStream(2, (Join-Path $stage $cabinet))
$view = $database.OpenView('INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)')
[void]$view.Execute($stream)
[void]$view.Close()
$summary = $database.SummaryInformation(20)
$summary.Property(2) = 'Installation Database'
$summary.Property(3) = $productName
$summary.Property(4) = 'DSHR'
$summary.Property(7) = 'x64;1033'
$summary.Property(9) = [guid]::NewGuid().ToString('B').ToUpperInvariant()
$summary.Property(14) = 500
$summary.Property(15) = 10
[void]$summary.Persist()
[void]$database.Commit()

$archive = Join-Path $output "dshr-desktop-preview-$Version-windows-x64.msi"
[IO.File]::Copy($packagePath, $archive, $true)

# Publish the packaged runtime at a predictable path after the full payload is ready.
$outputRoot = (Resolve-Path -LiteralPath $output).Path
$stageRoot = (Resolve-Path -LiteralPath $stage).Path
if ((Split-Path -Parent $stageRoot) -ne $outputRoot) {
    throw 'The staging directory must be directly inside the output directory.'
}
$preview = Join-Path $outputRoot 'current'
$ready = Join-Path $stageRoot 'preview'
$previous = Join-Path $stageRoot 'previous-preview'
New-Item -ItemType Directory -Path (Join-Path $ready 'locales') -Force | Out-Null
foreach ($relativePath in $payload.Values) {
    Copy-Item -LiteralPath (Join-Path $stage $relativePath) -Destination (Join-Path $ready $relativePath)
}
if (Test-Path -LiteralPath $preview) {
    $current = Get-Item -LiteralPath $preview -Force
    if (!$current.PSIsContainer -or $current.FullName -ne $preview -or
        ($current.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "The preview path must be a local directory: $preview"
    }
    [IO.Directory]::Move($current.FullName, $previous)
}
try {
    [IO.Directory]::Move((Resolve-Path -LiteralPath $ready).Path, $preview)
} catch {
    if ((Test-Path -LiteralPath $previous) -and !(Test-Path -LiteralPath $preview)) {
        [IO.Directory]::Move($previous, $preview)
    }
    throw
}

[pscustomobject]@{
    Archive = $archive
    SHA256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash
    ProductCode = $productCode
    Version = $Version
    PreviewExecutable = Join-Path $preview $payload.CliExe
}
