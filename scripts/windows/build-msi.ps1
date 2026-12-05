#Requires -Version 7
<#
Builds the Windows installer (windows/installer/shanjie.wxs and windows/setup) in three stages, so that signing steps can sit between them
in the workflow that calls this script (ci.yml's windows-msi job and release.yml's 6-job SignPath pipeline). Signing steps themselves are not
in this script.

  build-msi.ps1 binaries -Out <dir> [-Arch x64|arm64] [-Timing]
      cargo builds shanjie-tip, shanjie-host, shanjie-maintain and shanjie-installer-ca plus shanjie-settings (--lib staticlib)
      with the release identity (`release-ids`; `-Timing` adds `timing`, for the marker check only, never for a package) in
      <dir>\cargo (`--target aarch64-pc-windows-msvc` when `-Arch arm64`), then builds the C++/WinRT WinUI 3 settings UI via
      windows/settings-ui/build-winui.ps1 into <dir>\bin\shanjie-settings.exe and <dir>\winui. <dir>\bin holds the five PEs
      a package takes: shanjie_tip.dll, shanjie-host.exe, shanjie-settings.exe, shanjie-maintain.exe, installer-ca.dll.
      SHANJIE_BUILD_ID, when the caller sets it, goes into the build hash.
      It also builds the evaluation CLI (shanjie-eval, native x64 host build in the repository's own target folder, where check-msi.ps1 finds the same binary) and with it
      <dir>\bin\lexicon-core.sjlx from data\lexicon (docs/spec/lexicon-binary.md §7) and, from that lexicon and data\lm\bigram.sjlm (checked against
      data\bigram.sjlm.sha256 first), <dir>\bin\predidx-core.sjpi (docs/spec/prediction-index-binary.md §5): data, not programs, so nothing signs them.

  build-msi.ps1 msi -Bin <dir> [-WinuiPayload <dir>] -Out <file.msi> [-Arch x64|arm64] [-Variant A|T] [-Source <wxs>] [-SkipValidation]
      Prints and checks the WiX version (the runner's WiX 3, at least 3.14.1), writes the generated files (CC-BY-SA-4.0-attribution.txt
      and winui-payload.wxs; the two dialog bitmaps are windows/installer/assets/*.bmp, made by gen-msi-bitmaps.py, and the icons are WiX's own) into the work folder, and runs candle (-arch $Arch) and light
      (zh-TW, -sice:ICE43 -sice:ICE57 for the per-machine Start Menu shortcut; plus -sice:ICE80 when -Arch arm64 because WiX 3.14
      darice.cub predates ARM64; every other ICE on, including ICE63). -WinuiPayload defaults to <Bin>\..\winui when that folder exists.
      The version is SHANJIE_VERSION and nothing else (MAJOR.MINOR.PATCH within the MSI limits 255.255.65535); without it the build fails.
      When -SkipValidation is not set, any ICE\d+ warning other than ICE61 fails the build. -Source and -SkipValidation (light -sval) are for the check's broken
      copies only (ci.yml), never for a package.

  build-msi.ps1 setup -Msi <file.msi> -Out <file.exe> [-Arch x64|arm64] [-TestFail]
      Builds shanjie-setup.exe (--features release-ids; `-TestFail` adds `test-fail`, for VM Variant-T rollback testing only and strictly
      rejected by check-setup.ps1 and release.yml) with SHANJIE_EMBED_MSI pointing at -Msi, and writes the resulting executable to -Out
      (bopomola-<version>-x64-setup.exe, or bopomola-<version>-arm64-setup.exe for `-Arch arm64`, which builds with
      `--target aarch64-pc-windows-msvc`). The platform in the MSI's SummaryInformation Template must equal -Arch, or the stage fails
      before cargo runs.

Runs in PowerShell 7 on Windows with cargo, and WiX 3 under %WIX%.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)][ValidateSet('binaries', 'msi', 'setup')][string]$Stage,
    [Parameter(Mandatory)][string]$Out,
    [string]$Bin,
    [string]$WinuiPayload,
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$Msi,
    [ValidateSet('A', 'T')][string]$Variant = 'A',
    [string]$Source,
    [switch]$Timing,
    [switch]$TestFail,
    [switch]$SkipValidation
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

function Invoke-Checked([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe exited with $LASTEXITCODE" }
}

function Get-Sha256([string]$Path) { (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant() }

function Get-ValidatedVersion() {
    $v = $env:SHANJIE_VERSION
    if (-not $v -or $v -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
        throw "SHANJIE_VERSION must be MAJOR.MINOR.PATCH with no leading zeros (got '$v')"
    }
    if ([int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 65535) {
        throw "SHANJIE_VERSION $v is beyond the MSI limits 255.255.65535"
    }
    $v
}

# The evaluation CLI cargo builds in the repository's target folder (CARGO_TARGET_DIR when set); check-msi.ps1 has the same function.
function Get-EvalCli([string]$Root) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
    Join-Path $target 'release\shanjie-eval.exe'
}

if ($Stage -eq 'binaries') {
    $version = Get-ValidatedVersion
    if (-not $env:SHANJIE_PRODUCT_NAME) {
        [xml]$wxsXml = Get-Content -LiteralPath (Join-Path $Repo 'windows\installer\shanjie.wxs') -Raw -Encoding UTF8
        $wxsProductName = $wxsXml.Wix.Product.Name
        if (-not $wxsProductName) { throw 'windows/installer/shanjie.wxs is missing Product/@Name' }
        $env:SHANJIE_PRODUCT_NAME = $wxsProductName
    }
    $outDir = [IO.Path]::GetFullPath($Out, (Get-Location).Path)
    $features = if ($Timing) { 'release-ids,timing' } else { 'release-ids' }
    Write-Host "SHANJIE_VERSION=$version SHANJIE_PRODUCT_NAME=$($env:SHANJIE_PRODUCT_NAME) SHANJIE_BUILD_ID=$($env:SHANJIE_BUILD_ID) arch=$Arch features=$features target-dir=$outDir\cargo"
    # Two cargo calls sharing --target-dir: release-ids applies to shanjie-tip, shanjie-host, shanjie-settings (--lib staticlib) and shanjie-maintain (shanjie-installer-ca always uses the release identity's table).
    $cargoBase = @('build', '--release', '--locked', '--target-dir', "$outDir\cargo")
    if ($Arch -eq 'arm64') { $cargoBase += @('--target', 'aarch64-pc-windows-msvc') }
    Invoke-Checked 'cargo' ($cargoBase + @('-p', 'shanjie-tip', '-p', 'shanjie-host', '-p', 'shanjie-maintain', '-p', 'shanjie-installer-ca', '--features', $features))
    Invoke-Checked 'cargo' ($cargoBase + @('-p', 'shanjie-settings', '--lib', '--features', $features))
    $binDir = Join-Path $outDir 'bin'
    New-Item -ItemType Directory -Force $binDir | Out-Null
    $release = if ($Arch -eq 'arm64') { Join-Path $outDir 'cargo\aarch64-pc-windows-msvc\release' } else { Join-Path $outDir 'cargo\release' }
    foreach ($pair in @(
        @('shanjie_tip.dll', 'shanjie_tip.dll'),
        @('shanjie-host.exe', 'shanjie-host.exe'),
        @('shanjie-maintain.exe', 'shanjie-maintain.exe'),
        @('installer_ca.dll', 'installer-ca.dll')
    )) {
        Copy-Item -LiteralPath (Join-Path $release $pair[0]) -Destination (Join-Path $binDir $pair[1]) -Force
        '{0}  {1}' -f (Get-Sha256 (Join-Path $binDir $pair[1])), $pair[1]
    }
    $winuiDir = Join-Path $outDir 'winui'
    $buildWinuiScript = Join-Path $Repo 'windows\settings-ui\build-winui.ps1'
    & $buildWinuiScript -Arch $Arch -RustLibDir $release -OutExeDir $binDir -OutPayloadDir $winuiDir -Version $version -ReleaseIds -Timing:$Timing
    $settingsExe = Join-Path $binDir 'shanjie-settings.exe'
    if (-not (Test-Path -LiteralPath $settingsExe -PathType Leaf)) {
        throw "build-winui.ps1 did not produce $settingsExe"
    }
    $winuiCoreDll = Join-Path $winuiDir 'Microsoft.UI.Xaml.dll'
    if (-not (Test-Path -LiteralPath $winuiCoreDll -PathType Leaf) -or (Get-Item -LiteralPath $winuiCoreDll).Length -le 0) {
        throw "build-winui.ps1 did not produce non-empty $winuiCoreDll"
    }
    $winuiAppPri = Join-Path $winuiDir 'shanjie-settings.pri'
    if (-not (Test-Path -LiteralPath $winuiAppPri -PathType Leaf) -or (Get-Item -LiteralPath $winuiAppPri).Length -le 0) {
        throw "build-winui.ps1 did not produce non-empty $winuiAppPri"
    }
    '{0}  {1}' -f (Get-Sha256 $settingsExe), 'shanjie-settings.exe'
    # The precompiled always-on lexicon (docs/spec/lexicon-binary.md §7), built by the same code as the engine's text route; check-msi.ps1 rebuilds it to compare.
    Invoke-Checked 'cargo' @('build', '--release', '--locked', '--manifest-path', (Join-Path $Repo 'Cargo.toml'), '-p', 'cli', '--bin', 'shanjie-eval')
    Invoke-Checked (Get-EvalCli $Repo) @('lexbin', 'build', '--lexicon', (Join-Path $Repo 'data\lexicon'), '--out', (Join-Path $binDir 'lexicon-core.sjlx'))
    '{0}  {1}' -f (Get-Sha256 (Join-Path $binDir 'lexicon-core.sjlx')), 'lexicon-core.sjlx'
    # The prediction index of that lexicon (docs/spec/prediction-index-binary.md §5), bound to the .sjlx just built and to data\lm\bigram.sjlm, so the model is checked
    # against its recorded hash first (a missing or wrong one stops the build: an index bound to another model is refused at load time on the user's machine, and a
    # package without the file silently builds the index at run time). `predidx build` reads a folder holding the lexicon texts and the .sjlx: data\lexicon copied
    # beside the .sjlx (the repository's data\lexicon must not hold one, the engine would map it). check-msi.ps1 rebuilds the file to compare.
    $bigram = Join-Path $Repo 'data\lm\bigram.sjlm'
    if (-not (Test-Path -LiteralPath $bigram -PathType Leaf)) { throw 'data\lm\bigram.sjlm is missing (scripts/fetch-models.sh)' }
    $bigramWant = ([IO.File]::ReadAllText((Join-Path $Repo 'data\bigram.sjlm.sha256')).Trim() -split '\s+')[0].ToLowerInvariant()
    if ((Get-Sha256 $bigram) -ne $bigramWant) { throw 'data\lm\bigram.sjlm does not match data\bigram.sjlm.sha256' }
    $predSrc = Join-Path $outDir 'predidx-src'
    if (Test-Path -LiteralPath $predSrc) { Remove-Item -LiteralPath $predSrc -Recurse -Force }
    Copy-Item -LiteralPath (Join-Path $Repo 'data\lexicon') -Destination $predSrc -Recurse
    Copy-Item -LiteralPath (Join-Path $binDir 'lexicon-core.sjlx') -Destination $predSrc -Force
    Invoke-Checked (Get-EvalCli $Repo) @('predidx', 'build', '--lexicon', $predSrc, '--lm', $bigram, '--out', (Join-Path $binDir 'predidx-core.sjpi'))
    Remove-Item -LiteralPath $predSrc -Recurse -Force
    '{0}  {1}' -f (Get-Sha256 (Join-Path $binDir 'predidx-core.sjpi')), 'predidx-core.sjpi'
    return
}

# The platform half of an MSI's SummaryInformation Template (PID_TEMPLATE, "x64;1028" or "Arm64;1028"), read through the Windows Installer COM object
# (the same way check-msi.ps1 does).
function Get-MsiPlatform([string]$Path) {
    $installer = $null; $db = $null; $summary = $null
    try {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $db = $installer.GetType().InvokeMember('OpenDatabase', [Reflection.BindingFlags]::InvokeMethod, $null, $installer, [object[]]@([string]$Path, [int]0))
        $summary = $db.GetType().InvokeMember('SummaryInformation', [Reflection.BindingFlags]::GetProperty, $null, $db, [object[]]@([int]0))
        $tpl = [string]$summary.GetType().InvokeMember('Property', [Reflection.BindingFlags]::GetProperty, $null, $summary, [object[]]@([int]7))
        ($tpl -split ';', 2)[0].Trim()
    } finally {
        foreach ($o in $summary, $db, $installer) {
            if ($null -ne $o -and [Runtime.InteropServices.Marshal]::IsComObject($o)) { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($o) }
        }
    }
}

if ($Stage -eq 'setup') {
    if (-not $Msi) { throw '-Msi is required for the setup stage' }
    $msiPath = (Resolve-Path $Msi).Path
    $wantPlatform = if ($Arch -eq 'arm64') { 'Arm64' } else { 'x64' }
    $gotPlatform = Get-MsiPlatform $msiPath
    if ($gotPlatform -ine $wantPlatform) {
        throw "input MSI $msiPath is built for '$gotPlatform' but -Arch $Arch needs '$wantPlatform'"
    }
    $msiItem = Get-Item -LiteralPath $msiPath
    if ($msiItem.Length -le 0 -or $msiItem.Length -gt 268435456) {
        throw "embedded MSI size $($msiItem.Length) is out of range (1..268435456)"
    }
    $magic = [byte[]]::new(8)
    $fs = [IO.File]::OpenRead($msiPath)
    try { $read = $fs.Read($magic, 0, 8) } finally { $fs.Dispose() }
    $wantMagic = [byte[]]@(0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1)
    if ($read -ne 8 -or ([BitConverter]::ToString($magic) -cne [BitConverter]::ToString($wantMagic))) {
        throw "input MSI $msiPath does not begin with OLE2 magic D0-CF-11-E0-A1-B1-1A-E1"
    }
    $version = Get-ValidatedVersion
    $setupOut = [IO.Path]::GetFullPath($Out, (Get-Location).Path)
    New-Item -ItemType Directory -Force ([IO.Path]::GetDirectoryName($setupOut)) | Out-Null
    $work = "$setupOut.work"
    $cargoDir = Join-Path $work 'cargo'
    New-Item -ItemType Directory -Force $cargoDir | Out-Null
    $features = if ($TestFail) { 'release-ids,test-fail' } else { 'release-ids' }
    $cargoArgs = @('build', '--release', '--locked', '--target-dir', $cargoDir)
    if ($Arch -eq 'arm64') { $cargoArgs += @('--target', 'aarch64-pc-windows-msvc') }
    $cargoArgs += @('-p', 'shanjie-setup', '--features', $features)
    Write-Host "SHANJIE_VERSION=$version SHANJIE_EMBED_MSI=$msiPath arch=$Arch features=$features target-dir=$cargoDir"
    $prevEmbed = $env:SHANJIE_EMBED_MSI
    $env:SHANJIE_EMBED_MSI = $msiPath
    try {
        Invoke-Checked 'cargo' $cargoArgs
    } finally {
        if ($null -eq $prevEmbed) {
            Remove-Item Env:SHANJIE_EMBED_MSI -ErrorAction SilentlyContinue
        } else {
            $env:SHANJIE_EMBED_MSI = $prevEmbed
        }
    }
    $built = if ($Arch -eq 'arm64') { Join-Path $cargoDir 'aarch64-pc-windows-msvc\release\shanjie-setup.exe' } else { Join-Path $cargoDir 'release\shanjie-setup.exe' }
    Copy-Item -LiteralPath $built -Destination $setupOut -Force
    Write-Host ('{0}  {1}  (embedded MSI {2})' -f (Get-Sha256 $setupOut), [IO.Path]::GetFileName($setupOut), (Get-Sha256 $msiPath))
    return
}

# ---- msi ----
if (-not $Bin) { throw '-Bin is required for the msi stage' }
$binDir = (Resolve-Path $Bin).Path
foreach ($f in 'shanjie_tip.dll', 'shanjie-host.exe', 'shanjie-settings.exe', 'shanjie-maintain.exe', 'installer-ca.dll', 'lexicon-core.sjlx', 'predidx-core.sjpi') {
    if (-not (Test-Path -LiteralPath (Join-Path $binDir $f) -PathType Leaf)) { throw "missing $f in $binDir" }
}
if (-not $WinuiPayload) {
    $defaultWinui = Join-Path (Split-Path -Parent $binDir) 'winui'
    if (Test-Path -LiteralPath $defaultWinui -PathType Container) {
        $WinuiPayload = $defaultWinui
    } else {
        throw "-WinuiPayload is required (or expected at $defaultWinui)"
    }
}
if (-not (Test-Path -LiteralPath $WinuiPayload -PathType Container)) {
    throw "WinUI payload directory does not exist: $WinuiPayload"
}
$winuiPayloadDir = (Resolve-Path $WinuiPayload).Path
$winuiCore = Join-Path $winuiPayloadDir 'Microsoft.UI.Xaml.dll'
if (-not (Test-Path -LiteralPath $winuiCore -PathType Leaf) -or (Get-Item -LiteralPath $winuiCore).Length -le 0) {
    throw "missing or empty Microsoft.UI.Xaml.dll in $winuiPayloadDir"
}
if (-not $Source) { $Source = Join-Path $Repo 'windows\installer\shanjie.wxs' }
$Source = (Resolve-Path $Source).Path

$version = Get-ValidatedVersion

if (-not $env:WIX) { throw 'WIX is not set (the runner image sets it to the WiX 3 folder)' }
$wixBin = Join-Path $env:WIX 'bin'
$candle = Join-Path $wixBin 'candle.exe'
$light = Join-Path $wixBin 'light.exe'
$wixVersion = [version](Get-Item -LiteralPath $candle).VersionInfo.FileVersion
Write-Host "WiX: $candle file version $wixVersion"
if ($wixVersion -lt [version]'3.14.1') { throw "WiX $wixVersion is older than 3.14.1" }

$msi = [IO.Path]::GetFullPath($Out, (Get-Location).Path)
New-Item -ItemType Directory -Force ([IO.Path]::GetDirectoryName($msi)) | Out-Null
$work = "$msi.work"
if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
$gen = Join-Path $work 'gen'
New-Item -ItemType Directory -Force $gen | Out-Null

# ---- CC-BY-SA-4.0-attribution.txt: the text of scripts/build-app.sh (one copy of it), plus the Rust crates linked into the Windows binaries ----
$buildApp = [IO.File]::ReadAllLines((Join-Path $Repo 'scripts\build-app.sh'))
$open = 'cat > "$RES/LICENSES/CC-BY-SA-4.0-attribution.txt" <<''EOF'''
$starts = @(0..($buildApp.Count - 1) | Where-Object { $buildApp[$_] -ceq $open })
if ($starts.Count -ne 1) { throw "build-app.sh: expected one line '$open', found $($starts.Count)" }
$end = $starts[0] + 1
while ($end -lt $buildApp.Count -and $buildApp[$end] -cne 'EOF') { $end++ }
if ($end -ge $buildApp.Count) { throw 'build-app.sh: the attribution text has no closing EOF' }
$appendNsi = 'cat LICENSES/name-suggestion-index-BSD-3-Clause.txt >> "$RES/LICENSES/CC-BY-SA-4.0-attribution.txt"'
if ($end + 1 -ge $buildApp.Count -or $buildApp[$end + 1] -cne $appendNsi) { throw "build-app.sh: the line after the attribution text is not '$appendNsi'" }
$body = [Collections.Generic.List[string]]::new()
foreach ($line in $buildApp[($starts[0] + 1)..($end - 1)]) {
    $body.Add($line)
    if ($line.EndsWith('Details: data.md.')) {
        $body.Add('')
        $body.Add('The Windows programs (shanjie_tip.dll, shanjie-host.exe, shanjie-maintain.exe) and the installer''s installer-ca.dll statically link the Rust standard')
        $body.Add('library and the Rust crates windows, windows-core and windows-sys with the other windows-* crates they use, each under the')
        $body.Add('MIT license or the Apache License 2.0. shanjie-settings.exe is built with C++/WinRT and the Windows App SDK (WinUI 3, modular self-contained)')
        $body.Add('and statically links the Rust settings backend (using the same Rust standard library and windows-* crates).')
    }
}
if (@($body | Where-Object { $_.EndsWith('Details: data.md.') }).Count -ne 1) { throw 'build-app.sh: expected one line ending "Details: data.md."' }
$attribution = ($body -join "`n") + "`n" + ([IO.File]::ReadAllText((Join-Path $Repo 'LICENSES\name-suggestion-index-BSD-3-Clause.txt')) -replace "`r`n", "`n")
# The Windows package ships all five packs (including the meme pack, whose 3 filenames and CC BY-SA 4.0 paragraph stay intact)
# and ships english.tsv (English typing is on on Windows). Assert both stay intact in the attribution text.
$memeBlock = [regex]'(?m)^packs/meme-add\.tsv: .*\n(?:  .*\n)*'
if ($memeBlock.Matches($attribution).Count -ne 1) { throw 'the attribution text must retain exactly one packs/meme-add.tsv paragraph' }
foreach ($name in 'packs/meme-add.tsv', 'packs/meme-sources.tsv', 'packs/meme.json', 'english.tsv') {
    if ($attribution -notmatch [regex]::Escape($name)) { throw "the attribution text does not name $name, which the Windows package ships" }
}
if ($attribution -match 'Sparkle') { throw 'the attribution text names Sparkle, which the Windows package does not ship' }
[IO.File]::WriteAllText((Join-Path $gen 'CC-BY-SA-4.0-attribution.txt'), $attribution, [Text.UTF8Encoding]::new($false))

# ---- winui-payload.wxs (deterministic WiX 3.14 fragment for modular self-contained WinUI 3 payload) ----
$winuiRootPrefixLen = $winuiPayloadDir.TrimEnd('\', '/').Length + 1
$winuiFiles = @(Get-ChildItem -LiteralPath $winuiPayloadDir -Recurse -File -Force | ForEach-Object {
    $rel = ($_.FullName.Substring($winuiRootPrefixLen) -replace '/', '\')
    [pscustomobject]@{ Rel = $rel; Full = $_.FullName }
} | Sort-Object { $_.Rel.ToLowerInvariant() }, { $_.Rel })
if ($winuiFiles.Count -eq 0) { throw "WinUI payload directory has no files: $winuiPayloadDir" }
foreach ($wf in $winuiFiles) {
    $rl = $wf.Rel.ToLowerInvariant()
    if ($rl -in @('shanjie-settings.exe', 'shanjie_tip.dll', 'shanjie-host.exe', 'shanjie-maintain.exe', 'license') -or
        $rl.StartsWith('data\') -or $rl.StartsWith('licenses\')) {
        throw "WinUI payload must not contain core package file '$($wf.Rel)'"
    }
}

$sha256 = [Security.Cryptography.SHA256]::Create()
$usedWixIds = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
function New-WixId([string]$Prefix, [string]$RelPath) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($RelPath.ToLowerInvariant())
    $hashBytes = $sha256.ComputeHash($bytes)
    $hex = ([BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant().Substring(0, 12)
    $san = ($RelPath -replace '[^A-Za-z0-9_.]', '_')
    if ($san.Length -gt 40) { $san = $san.Substring(0, 40) }
    $id = "${Prefix}_${san}_${hex}"
    if (-not $usedWixIds.Add($id)) { throw "WiX Id collision for '$RelPath': $id" }
    $id
}

$winuiWxs = Join-Path $work 'winui-payload.wxs'
try {
    $dirChildren = @{ '' = [Collections.Generic.List[string]]::new() }
    $dirIdMap = @{ '' = 'InstallDir' }
    $dirNameMap = @{}
    foreach ($wf in $winuiFiles) {
        $relDir = Split-Path -Parent $wf.Rel
        if (-not $relDir) { continue }
        $cur = ''
        foreach ($seg in ($relDir -split '\\')) {
            $next = if ($cur) { "$cur\$seg" } else { $seg }
            if (-not $dirIdMap.ContainsKey($next)) {
                $dirIdMap[$next] = New-WixId 'DWinUI' $next
                $dirNameMap[$next] = $seg
                $dirChildren[$next] = [Collections.Generic.List[string]]::new()
                $dirChildren[$cur].Add($next)
            }
            $cur = $next
        }
    }

    $wxsLines = [Collections.Generic.List[string]]::new()
    $wxsLines.Add('<?xml version="1.0" encoding="UTF-8"?>')
    $wxsLines.Add('<Wix xmlns="http://schemas.microsoft.com/wix/2006/wi">')
    $wxsLines.Add('  <Fragment>')
    if ($dirChildren[''].Count -gt 0) {
        $wxsLines.Add('    <DirectoryRef Id="InstallDir">')
        function Write-WinuiDirTree([string]$Key, [int]$Depth) {
            if ($dirChildren[$Key].Count -eq 0) { return }
            foreach ($child in @($dirChildren[$Key] | Sort-Object { $_.ToLowerInvariant() }, { $_ })) {
                $indent = '  ' * $Depth
                $eid = [Security.SecurityElement]::Escape($dirIdMap[$child])
                $ename = [Security.SecurityElement]::Escape($dirNameMap[$child])
                if ($dirChildren[$child].Count -eq 0) {
                    $wxsLines.Add("$indent<Directory Id=`"$eid`" Name=`"$ename`" />")
                } else {
                    $wxsLines.Add("$indent<Directory Id=`"$eid`" Name=`"$ename`">")
                    Write-WinuiDirTree $child ($Depth + 1)
                    $wxsLines.Add("$indent</Directory>")
                }
            }
        }
        Write-WinuiDirTree '' 3
        $wxsLines.Add('    </DirectoryRef>')
    }
    $wxsLines.Add('    <ComponentGroup Id="WinUIPayload">')
    foreach ($wf in $winuiFiles) {
        $relDir = Split-Path -Parent $wf.Rel
        $parentDirId = if ($relDir) { $dirIdMap[$relDir] } else { 'InstallDir' }
        $cid = [Security.SecurityElement]::Escape((New-WixId 'CWinUI' $wf.Rel))
        $fid = [Security.SecurityElement]::Escape((New-WixId 'FWinUI' $wf.Rel))
        $did = [Security.SecurityElement]::Escape($parentDirId)
        $src = [Security.SecurityElement]::Escape($wf.Full)
        $wxsLines.Add("      <Component Id=`"$cid`" Directory=`"$did`" Guid=`"*`" Win64=`"yes`">")
        $wxsLines.Add("        <File Id=`"$fid`" Source=`"$src`" KeyPath=`"yes`" />")
        $wxsLines.Add('      </Component>')
    }
    $wxsLines.Add('    </ComponentGroup>')
    $wxsLines.Add('  </Fragment>')
    $wxsLines.Add('</Wix>')
    [IO.File]::WriteAllText($winuiWxs, ($wxsLines -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
} finally {
    $sha256.Dispose()
}

# ---- candle and light ----
$ext = @('-ext', 'WixUIExtension')
$wixobj = Join-Path $work 'shanjie.wixobj'
$winuiObj = Join-Path $work 'winui-payload.wixobj'
Invoke-Checked $candle (@('-nologo', '-arch', $Arch) + $ext + @("-dVariant=$Variant", "-dVersion=$version", "-dRepo=$Repo", "-dBin=$binDir", "-dGen=$gen", '-out', $wixobj, $Source))
Invoke-Checked $candle (@('-nologo', '-arch', $Arch) + $ext + @('-out', $winuiObj, $winuiWxs))
# WiX 3.14 darice.cub classifies ProgramMenuFolder as a per-user directory regardless of InstallScope="perMachine", so a per-machine
# non-advertised Start Menu shortcut with zero HKCU registry rows triggers ICE43 and ICE57. Suppress only those two (never -sval on
# shipping builds); check-msi.ps1 enforces the closed-world Directory/Component/Shortcut/Package/Property backstop.
# On -Arch arm64, WiX 3.14 darice.cub also triggers ICE80 because it predates ARM64 packages when checking 64-bit components and ProgramFiles64Folder;
# suppress ICE80 only for arm64 (ICE63 and all other ICEs stay fatal), and check-msi.ps1 verifies MSI SummaryInformation PID_TEMPLATE, Win64="yes" and PE AA64 headers.
$lightArgs = @('-nologo') + $ext + @('-cultures:zh-TW', '-sice:ICE43', '-sice:ICE57')
if ($Arch -eq 'arm64') { $lightArgs += '-sice:ICE80' }
if ($SkipValidation) { $lightArgs += '-sval' }
$lightOut = & $light @($lightArgs + @('-out', $msi, $wixobj, $winuiObj)) 2>&1
$lightRc = $LASTEXITCODE
$lightOut | ForEach-Object { Write-Host $_ }
if ($lightRc -ne 0) { throw "light exited with $lightRc" }
# ICE61 (same-version upgrade) is the only expected ICE warning. Fail on any other ICE\d+ warning (e.g. ICE63/ICE64/ICE69/ICE91).
if (-not $SkipValidation) {
    $lightText = $lightOut | Out-String
    $badIces = @([regex]::Matches($lightText, '\bICE(?!61\b)\d+\b') | ForEach-Object { $_.Value } | Sort-Object -Unique)
    if ($badIces.Count -gt 0) { throw "light reported unexpected ICE warning(s): $($badIces -join ', ')" }
}
Write-Host ('{0}  {1}  (Variant {2}, arch {3}, version {4})' -f (Get-Sha256 $msi), [IO.Path]::GetFileName($msi), $Variant, $Arch, $version)
