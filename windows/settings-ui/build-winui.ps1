[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$RustLibDir,
    [string]$OutExeDir,
    [string]$OutPayloadDir,
    [string]$Version = '0.0.0',
    [switch]$ReleaseIds,
    [switch]$Timing,
    [switch]$UpdateTest,
    [ValidateSet('Debug', 'Release')][string]$Configuration = 'Release'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ProjectDir = $PSScriptRoot
$Platform = if ($Arch -eq 'arm64') { 'ARM64' } else { 'x64' }

if ($Version -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    throw "Version must be MAJOR.MINOR.PATCH with no leading zeros (got '$Version')"
}
$verMajor = [int]$Matches[1]
$verMinor = [int]$Matches[2]
$verPatch = [int]$Matches[3]
$verBuild = 0
if ($verMajor -gt 255 -or $verMinor -gt 255 -or $verPatch -gt 65535) {
    throw "Version $Version exceeds Windows PE/MSI limits (255.255.65535)"
}

if (-not $RustLibDir) {
    $cfgLower = $Configuration.ToLowerInvariant()
    if ($Arch -eq 'arm64') {
        $RustLibDir = Join-Path $ProjectDir "..\..\target\aarch64-pc-windows-msvc\$cfgLower"
    } else {
        $RustLibDir = Join-Path $ProjectDir "..\..\target\$cfgLower"
    }
}
function Resolve-FullPath([string]$PathValue) {
    if ([IO.Path]::IsPathRooted($PathValue)) {
        return [IO.Path]::GetFullPath($PathValue)
    }
    return [IO.Path]::GetFullPath([IO.Path]::Combine((Get-Location).Path, $PathValue))
}
$rustLibFull = Resolve-FullPath $RustLibDir
if (-not (Test-Path -LiteralPath (Join-Path $rustLibFull 'shanjie_settings.lib') -PathType Leaf)) {
    throw "Missing Rust staticlib at '$rustLibFull\shanjie_settings.lib'"
}

if (-not $OutExeDir) {
    $OutExeDir = Join-Path $ProjectDir "out\$Platform\$Configuration\exe"
}
$outExeFull = Resolve-FullPath $OutExeDir

if (-not $OutPayloadDir) {
    $OutPayloadDir = Join-Path $ProjectDir "out\$Platform\$Configuration\payload"
}
$outPayloadFull = Resolve-FullPath $OutPayloadDir

$dotnetCmd = Get-Command 'dotnet' -ErrorAction SilentlyContinue
if (-not $dotnetCmd) { throw 'dotnet CLI not found in PATH' }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (-not (Test-Path -LiteralPath $vswhere -PathType Leaf)) {
    throw "vswhere.exe not found at '$vswhere'"
}
$vsInstCandidates = @(& $vswhere -latest -products '*' -requires Microsoft.Component.MSBuild -property installationPath)
if ($LASTEXITCODE -ne 0) {
    throw "vswhere.exe failed to locate Visual Studio installationPath (exit=$LASTEXITCODE)"
}
$vsInstPath = $vsInstCandidates | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -First 1
if (-not $vsInstPath) {
    throw 'vswhere.exe returned an empty Visual Studio installationPath'
}
$vsInstPath = ([string]$vsInstPath).Trim()
$msbuildCandidates = @(& $vswhere -latest -products '*' -requires Microsoft.Component.MSBuild -find 'MSBuild\**\Bin\MSBuild.exe')
if ($LASTEXITCODE -ne 0) { throw "vswhere.exe exited with $LASTEXITCODE" }
$msbuild = $msbuildCandidates | Where-Object { $_ -match '\\amd64\\MSBuild\.exe$' } | Select-Object -First 1
if (-not $msbuild) {
    $msbuild = $msbuildCandidates | Select-Object -First 1
}
if (-not $msbuild -or -not (Test-Path -LiteralPath $msbuild -PathType Leaf)) {
    throw 'MSBuild.exe not found via vswhere.exe'
}

$vcTargetsRoot = Join-Path $vsInstPath 'MSBuild\Microsoft\VC'
$toolsetDirs = @(Get-ChildItem -LiteralPath $vcTargetsRoot -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^v\d+$' } |
    Sort-Object { [int]($_.Name.Substring(1)) } -Descending |
    ForEach-Object {
        $ptDir = Join-Path $_.FullName "Platforms\$Platform\PlatformToolsets"
        if (Test-Path -LiteralPath $ptDir -PathType Container) {
            Get-ChildItem -LiteralPath $ptDir -Directory | Where-Object {
                $_.Name -match '^v14\d+$' -and
                (Test-Path -LiteralPath (Join-Path $_.FullName 'Toolset.targets') -PathType Leaf)
            }
        }
    } | Sort-Object { [int]($_.Name.Substring(1)) } -Descending)
if ($toolsetDirs.Count -eq 0) {
    throw "No MSVC v14x PlatformToolset found for platform '$Platform' under '$vcTargetsRoot'"
}
$platformToolset = $toolsetDirs[0].Name

$nugetPackages = if ($env:NUGET_PACKAGES) { $env:NUGET_PACKAGES } else { Join-Path $env:USERPROFILE '.nuget\packages' }
$nugetPackages = [IO.Path]::GetFullPath($nugetPackages)

$restoreProj = Join-Path $ProjectDir 'RestoreHelper.csproj'
Write-Host "Restoring NuGet packages via $restoreProj ..."
& $dotnetCmd.Source restore $restoreProj --verbosity minimal
if ($LASTEXITCODE -ne 0) { throw "dotnet restore exited with $LASTEXITCODE" }

$assetsPath = Join-Path $ProjectDir 'obj\restore\project.assets.json'
if (-not (Test-Path -LiteralPath $assetsPath -PathType Leaf)) {
    throw "Missing restored assets file at '$assetsPath'"
}
$assets = Get-Content -LiteralPath $assetsPath -Raw -Encoding UTF8 | ConvertFrom-Json

$firstFw = ($assets.project.frameworks.PSObject.Properties | Select-Object -First 1).Value
if (-not $firstFw) { throw 'No frameworks found in project.assets.json' }
$rootDeps = @($firstFw.dependencies.PSObject.Properties | ForEach-Object { $_.Name.ToLowerInvariant() })

$targetProp = $assets.targets.PSObject.Properties | Where-Object { $_.Name -like "*/win-$Arch" } | Select-Object -First 1
if (-not $targetProp) {
    $targetProp = $assets.targets.PSObject.Properties | Where-Object { $_.Name -notlike '*/*' } | Select-Object -First 1
}
if (-not $targetProp) { throw "No matching target entry for win-$Arch in project.assets.json" }
$targetMap = $targetProp.Value

$byName = @{}
$depsMap = @{}
foreach ($p in $targetMap.PSObject.Properties) {
    $pkgKey = $p.Name
    $pkgName = ($pkgKey -split '/', 2)[0].ToLowerInvariant()
    $byName[$pkgName] = $pkgKey
    if ($p.Value.PSObject.Properties['dependencies'] -and $null -ne $p.Value.dependencies) {
        $depsMap[$pkgKey] = @($p.Value.dependencies.PSObject.Properties | ForEach-Object { $_.Name.ToLowerInvariant() })
    } else {
        $depsMap[$pkgKey] = @()
    }
}

$libs = @{}
foreach ($p in $assets.libraries.PSObject.Properties) {
    $libs[$p.Name] = $p.Value
}

$visitState = @{}
$orderedKeys = [Collections.Generic.List[string]]::new()
function Visit-Package([string]$PkgLower) {
    if (-not $byName.ContainsKey($PkgLower)) { return }
    $key = $byName[$PkgLower]
    if ($visitState.ContainsKey($key)) {
        return
    }
    $visitState[$key] = 0
    foreach ($dep in $depsMap[$key]) {
        Visit-Package $dep
    }
    $visitState[$key] = 1
    $orderedKeys.Add($key)
}
foreach ($root in $rootDeps) {
    Visit-Package $root
}

function Select-NativeBuildFiles([string[]]$Files, [string]$PkgId, [string]$Ext) {
    # Exact NuGet entry-file selection per package: <PackageId>.<ext> in strict precedence.
    $escId = [regex]::Escape($PkgId)
    foreach ($pfx in @('build/native/', 'buildTransitive/native/', 'build/', 'buildTransitive/')) {
        $pat = "^" + [regex]::Escape($pfx) + $escId + "\." + $Ext + "$"
        $m = @($Files | Where-Object { $_ -imatch $pat } | Sort-Object)
        if ($m.Count -gt 0) { return $m }
    }
    return @()
}

$propsImports = [Collections.Generic.List[string]]::new()
$targetsImports = [Collections.Generic.List[string]]::new()
foreach ($key in $orderedKeys) {
    if (-not $libs.ContainsKey($key)) { continue }
    $lib = $libs[$key]
    if ($lib.type -ne 'package') { continue }
    $pkgId = ($key -split '/', 2)[0]
    $pkgRoot = Join-Path $nugetPackages ($lib.path -replace '/', '\')
    $files = @($lib.files)
    foreach ($rel in (Select-NativeBuildFiles $files $pkgId 'props')) {
        $full = Join-Path $pkgRoot ($rel -replace '/', '\')
        if (Test-Path -LiteralPath $full -PathType Leaf) { $propsImports.Add($full) }
    }
    foreach ($rel in (Select-NativeBuildFiles $files $pkgId 'targets')) {
        $full = Join-Path $pkgRoot ($rel -replace '/', '\')
        if (Test-Path -LiteralPath $full -PathType Leaf) { $targetsImports.Add($full) }
    }
}

$objDir = Join-Path $ProjectDir 'obj'
New-Item -ItemType Directory -Force $objDir | Out-Null

$escNuget = [Security.SecurityElement]::Escape($nugetPackages)
$propsLines = [Collections.Generic.List[string]]::new()
$propsLines.Add('<?xml version="1.0" encoding="utf-8"?>')
$propsLines.Add('<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">')
$propsLines.Add('  <PropertyGroup>')
$propsLines.Add("    <ShanjieNuGetPackages>$escNuget</ShanjieNuGetPackages>")
$propsLines.Add('  </PropertyGroup>')
foreach ($p in $propsImports) {
    $ep = [Security.SecurityElement]::Escape($p)
    $propsLines.Add("  <Import Project=`"$ep`" Condition=`"Exists('$ep')`" />")
}
$propsLines.Add('</Project>')
[IO.File]::WriteAllText((Join-Path $objDir 'nuget-native.props'), ($propsLines -join "`r`n") + "`r`n", [Text.UTF8Encoding]::new($false))

$targetsLines = [Collections.Generic.List[string]]::new()
$targetsLines.Add('<?xml version="1.0" encoding="utf-8"?>')
$targetsLines.Add('<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">')
foreach ($t in $targetsImports) {
    $et = [Security.SecurityElement]::Escape($t)
    $targetsLines.Add("  <Import Project=`"$et`" Condition=`"Exists('$et')`" />")
}
$targetsLines.Add('</Project>')
[IO.File]::WriteAllText((Join-Path $objDir 'nuget-native.targets'), ($targetsLines -join "`r`n") + "`r`n", [Text.UTF8Encoding]::new($false))

$outBuildDir = (Join-Path $ProjectDir "bin\$Platform\$Configuration\")
if (Test-Path -LiteralPath $outBuildDir) {
    Remove-Item -LiteralPath $outBuildDir -Recurse -Force
}
New-Item -ItemType Directory -Force $outBuildDir | Out-Null

$intBuildDir = Join-Path $ProjectDir "obj\$Platform\$Configuration"
if (Test-Path -LiteralPath $intBuildDir) {
    Get-ChildItem -LiteralPath $intBuildDir -Filter '*.res' -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
    $tlogDir = Join-Path $intBuildDir 'ShanjieSettings.tlog'
    if (Test-Path -LiteralPath $tlogDir) {
        Get-ChildItem -LiteralPath $tlogDir -Filter 'link.*' -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
        Get-ChildItem -LiteralPath $tlogDir -Filter 'rc.*' -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
    }
}

$vcxproj = Join-Path $ProjectDir 'ShanjieSettings.vcxproj'
$msbuildArgs = @(
    $vcxproj,
    '/m',
    '/nologo',
    '/t:Build',
    "/p:Configuration=$Configuration",
    "/p:Platform=$Platform",
    "/p:PlatformToolset=$platformToolset",
    '/p:ResolveNuGetPackages=false',
    "/p:ShanjieNuGetPackages=$nugetPackages",
    "/p:ShanjieRustLibDir=$rustLibFull",
    "/p:ShanjieVersion=$Version",
    "/p:ShanjieVersionMajor=$verMajor",
    "/p:ShanjieVersionMinor=$verMinor",
    "/p:ShanjieVersionPatch=$verPatch",
    "/p:ShanjieVersionBuild=$verBuild",
    "/p:ShanjieReleaseIds=$(if ($ReleaseIds) { '1' } else { '0' })",
    "/p:ShanjieTiming=$(if ($Timing) { '1' } else { '0' })",
    "/p:ShanjieUpdateTest=$(if ($UpdateTest) { '1' } else { '0' })",
    "/p:OutDir=$outBuildDir"
)
Write-Host "Building $vcxproj ($Configuration|$Platform, toolset=$platformToolset, v$Version, ReleaseIds=$($ReleaseIds.IsPresent)) ..."
& $msbuild @msbuildArgs
if ($LASTEXITCODE -ne 0) { throw "MSBuild exited with $LASTEXITCODE" }

$builtExe = Join-Path $outBuildDir 'shanjie-settings.exe'
if (-not (Test-Path -LiteralPath $builtExe -PathType Leaf)) {
    throw "Expected output executable not found at '$builtExe'"
}

$keepLocales = @('zh-TW', 'zh-Hant', 'en-US')
function Test-IsPrunedLocaleDir([string]$DirName) {
    if ($DirName -match '^[a-zA-Z]{2,3}(-[a-zA-Z0-9]{2,8}){1,2}$') {
        return ($keepLocales -notcontains $DirName)
    }
    return $false
}

function Prune-BuildOutput([string]$RootDir) {
    foreach ($item in @(Get-ChildItem -LiteralPath $RootDir -Force)) {
        if ($item.PSIsContainer) {
            if (Test-IsPrunedLocaleDir $item.Name) {
                Remove-Item -LiteralPath $item.FullName -Recurse -Force
            } else {
                Prune-BuildOutput $item.FullName
            }
        } else {
            $n = $item.Name.ToLowerInvariant()
            if ($n.EndsWith('.pdb') -or $n.EndsWith('.lib') -or $n.EndsWith('.exp') -or $n.EndsWith('.ilk') -or $n.EndsWith('.pri.xml') -or $n.EndsWith('.recipe') -or $n.EndsWith('.lastcodeanalysissucceeded')) {
                Remove-Item -LiteralPath $item.FullName -Force
            }
        }
    }
}
Prune-BuildOutput $outBuildDir

New-Item -ItemType Directory -Force $outExeFull | Out-Null
Copy-Item -LiteralPath $builtExe -Destination (Join-Path $outExeFull 'shanjie-settings.exe') -Force

$sameOutDir = ([IO.Path]::GetFullPath($outExeFull).TrimEnd('\') -ieq [IO.Path]::GetFullPath($outPayloadFull).TrimEnd('\'))
if (-not $sameOutDir -and (Test-Path -LiteralPath $outPayloadFull)) {
    Remove-Item -LiteralPath $outPayloadFull -Recurse -Force
}
New-Item -ItemType Directory -Force $outPayloadFull | Out-Null

$rootLen = $outBuildDir.TrimEnd('\').Length + 1
foreach ($file in @(Get-ChildItem -LiteralPath $outBuildDir -Recurse -File -Force)) {
    $rel = $file.FullName.Substring($rootLen)
    if ($rel -ieq 'shanjie-settings.exe') { continue }
    $dest = Join-Path $outPayloadFull $rel
    $destDir = Split-Path -Parent $dest
    if (-not (Test-Path -LiteralPath $destDir)) {
        New-Item -ItemType Directory -Force $destDir | Out-Null
    }
    Copy-Item -LiteralPath $file.FullName -Destination $dest -Force
}

Write-Host "Built exe: $(Join-Path $outExeFull 'shanjie-settings.exe')"
Write-Host "Payload dir: $outPayloadFull"
