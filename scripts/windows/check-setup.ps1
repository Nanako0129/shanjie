#Requires -Version 7
<#
Static security & packaging gate for the custom Win32 installer `bopomola-<ver>-x64-setup.exe` / `bopomola-<ver>-arm64-setup.exe` (WIN-W11 S1, S2, S8, S9, S11).

  check-setup.ps1 -Setup <file.exe> -Msi <file.msi> [-Arch x64|arm64] [-ExpectedVersion <M.m.p>] [-Work <dir>]

Prints every finding as "FAIL [<Area>] ..." and exits 1 on any mismatch.
Checks:
  [Imports]      S1 strict static import allowlist: ONLY kernel32, user32, gdi32, advapi32, ntdll, comctl32,
                 and non-CRT / non-network api-ms-win-core-* API sets. Rejects CRT DLLs, delay-load imports,
                 network DLLs, imm32, msi, uxtheme, dwmapi, bcrypt, bcryptprimitives, shell32, ole32, oleaut32, userenv.
  [Headers]      machine 8664 for -Arch x64 (default) or AA64 for -Arch arm64, Windows GUI subsystem, /DYNAMICBASE (ASLR), /HIGHENTROPYVA, /NXCOMPAT (DEP).
  [Exports]      SjMarkReleaseIds present; SjMarkTiming, SjMarkUpdateTest, SjMarkTestFail all absent.
  [VersionInfo]  ProductName == '善解輸入法'; ProductVersion, FileVersion, and numeric versions match ExpectedVersion.
  [Manifest]     RT_MANIFEST ID 1 exact XML: asInvoker, uiAccess="false", Common-Controls 6.0.0.0, PerMonitorV2, Win10/11 supportedOS.
  [EmbeddedMsi]  RT_RCDATA ID 101 present, 0 < size <= 256 MiB, OLE2 magic D0-CF-11-E0-A1-B1-1A-E1, SHA-256 == SHA-256(-Msi), and that MSI's SummaryInformation
                 Template platform (x64 / Arm64) equals -Arch.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][string]$Msi,
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$ExpectedVersion,
    [string]$Work
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Setup = (Resolve-Path $Setup).Path
$Msi = (Resolve-Path $Msi).Path
if (-not $Work) { $Work = "$Setup.check" }
$Work = [IO.Path]::GetFullPath($Work)
if (Test-Path -LiteralPath $Work) { Remove-Item -LiteralPath $Work -Recurse -Force }
New-Item -ItemType Directory -Force $Work | Out-Null

$script:failures = [Collections.Generic.List[string]]::new()
function Fail([string]$Area, [string]$Message) {
    $line = "FAIL [$Area] $Message"
    $script:failures.Add($line)
    Write-Host $line
}
function Section([string]$Title) { Write-Host ''; Write-Host "==== $Title" }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$dumpbin = @(& $vswhere -latest -products '*' -find 'VC/Tools/MSVC/**/bin/Hostx64/x64/dumpbin.exe') | Select-Object -First 1
if (-not $dumpbin) { throw 'dumpbin.exe not found' }
function Invoke-Dumpbin([string]$Option, [string]$Path) {
    $o = & $dumpbin -nologo $Option $Path
    if ($LASTEXITCODE -ne 0) { throw "dumpbin $Option $Path exited with $LASTEXITCODE" }
    @($o | ForEach-Object { $_.TrimEnd("`r") })
}

# ---- [Imports] S1 strict static import allowlist ----
Section 'Imports (S1 allowlist)'
$deps = Invoke-Dumpbin '/dependents' $Setup
$deps | ForEach-Object { Write-Host "  $_" }
$imports = Invoke-Dumpbin '/imports' $Setup
if ($deps -match '(?i)vcruntime|msvcp|ucrtbase|api-ms-win-crt') {
    Fail 'Imports' 'setup executable imports a C runtime DLL'
}
if ($deps -match '(?i)delay load' -or $imports -match '(?i)delay load') {
    Fail 'Imports' 'setup executable has delay-loaded imports'
}
$seenDlls = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($line in @($deps) + @($imports)) {
    if ($line -match '(?i)^\s+(\S+\.dll)$') {
        $null = $seenDlls.Add($Matches[1].Trim().ToLowerInvariant())
    }
}
if (-not $seenDlls.Contains('kernel32.dll')) {
    Fail 'Imports' 'no kernel32.dll import read'
}
$allowedStatic = @('kernel32.dll', 'user32.dll', 'gdi32.dll', 'advapi32.dll', 'ntdll.dll', 'comctl32.dll')
$forbiddenExplicit = @(
    'imm32.dll', 'msi.dll', 'uxtheme.dll', 'dwmapi.dll', 'bcrypt.dll', 'bcryptprimitives.dll',
    'shell32.dll', 'ole32.dll', 'oleaut32.dll', 'userenv.dll',
    'winhttp.dll', 'wininet.dll', 'ws2_32.dll', 'wsock32.dll', 'dnsapi.dll', 'urlmon.dll',
    'iphlpapi.dll', 'mswsock.dll', 'cryptnet.dll', 'httpapi.dll', 'webservices.dll',
    'secur32.dll', 'schannel.dll', 'wintrust.dll'
)
foreach ($d in ($seenDlls | Sort-Object)) {
    if ($forbiddenExplicit -contains $d -or $d -match '^api-ms-win-crt-' -or $d -match '^api-ms-win-net-' -or $d -match '^api-ms-win-.*winhttp') {
        Fail 'Imports' "imports forbidden DLL $d"
        continue
    }
    $okCoreApi = ($d -match '^api-ms-win-core-')
    if ($allowedStatic -notcontains $d -and -not $okCoreApi) {
        Fail 'Imports' "imports disallowed DLL $d (outside S1 allowlist)"
    }
}

# ---- [Headers] machine for -Arch, GUI subsystem, ASLR, High-Entropy VA, DEP ----
Section 'Headers'
$headers = Invoke-Dumpbin '/headers' $Setup
$sub = @($headers -match 'subsystem \(')
Write-Host "  $($sub -join '; ')"
$wantMachine = if ($Arch -eq 'arm64') { 'AA64' } else { '8664' }
if (-not ($headers -match "^\s*$wantMachine\s+machine\b")) {
    Fail 'Headers' "setup executable is not $Arch ($wantMachine machine)"
}
if (-not ($headers -match 'subsystem \(Windows GUI\)')) {
    Fail 'Headers' 'setup executable is not Windows GUI subsystem'
}
if (-not ($headers -match 'Dynamic base')) {
    Fail 'Headers' 'setup executable lacks /DYNAMICBASE (ASLR)'
}
if (-not ($headers -match 'High entropy virtual addresses')) {
    Fail 'Headers' 'setup executable lacks /HIGHENTROPYVA'
}
if (-not ($headers -match 'NX compatible')) {
    Fail 'Headers' 'setup executable lacks /NXCOMPAT (DEP)'
}

# ---- [Exports] release marker present; test/timing markers absent ----
Section 'Exports'
$exports = Invoke-Dumpbin '/exports' $Setup
if (-not ($exports -match '\sSjMarkReleaseIds(\s|$)')) {
    Fail 'Exports' 'missing SjMarkReleaseIds export (not a release-ids build)'
}
foreach ($forbidden in 'SjMarkTiming', 'SjMarkUpdateTest', 'SjMarkTestFail') {
    if ($exports -match "\s$forbidden(\s|$)") {
        Fail 'Exports' "exports forbidden non-shipping marker $forbidden"
    }
}

# ---- [VersionInfo] S8 unified ProductName and version ----
Section 'VersionInfo'
$vi = [Diagnostics.FileVersionInfo]::GetVersionInfo($Setup)
$numFile = "$($vi.FileMajorPart).$($vi.FileMinorPart).$($vi.FileBuildPart)"
$numProd = "$($vi.ProductMajorPart).$($vi.ProductMinorPart).$($vi.ProductBuildPart)"
Write-Host "  ProductName='$($vi.ProductName)' ProductVersion='$($vi.ProductVersion)' FileVersion='$($vi.FileVersion)' NumFile=$numFile NumProd=$numProd"
if ($vi.ProductName -cne '善解輸入法') {
    Fail 'VersionInfo' "ProductName is '$($vi.ProductName)', expected '善解輸入法'"
}
$wantVer = if ($ExpectedVersion) { $ExpectedVersion } else { $vi.ProductVersion }
if ($wantVer -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    Fail 'VersionInfo' "version '$wantVer' is not strict MAJOR.MINOR.PATCH"
} else {
    if ($vi.ProductVersion -cne $wantVer) { Fail 'VersionInfo' "ProductVersion is '$($vi.ProductVersion)', expected '$wantVer'" }
    if ($vi.FileVersion -cne $wantVer) { Fail 'VersionInfo' "FileVersion is '$($vi.FileVersion)', expected '$wantVer'" }
    if ($numFile -cne $wantVer) { Fail 'VersionInfo' "numeric FileVersion is '$numFile', expected '$wantVer'" }
    if ($numProd -cne $wantVer) { Fail 'VersionInfo' "numeric ProductVersion is '$numProd', expected '$wantVer'" }
}

# ---- Win32 PE resource reader (RT_MANIFEST ID 1 & RT_RCDATA ID 101) ----
if (-not ('SetupPeResourceReader' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class SetupPeResourceReader {
    private const uint LOAD_LIBRARY_AS_DATAFILE = 0x00000002;
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr LoadLibraryExW(string lpLibFileName, IntPtr hFile, uint dwFlags);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool FreeLibrary(IntPtr hModule);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr FindResourceW(IntPtr hModule, IntPtr lpName, IntPtr lpType);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint SizeofResource(IntPtr hModule, IntPtr hResInfo);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LoadResource(IntPtr hModule, IntPtr hResInfo);
    [DllImport("kernel32.dll")]
    private static extern IntPtr LockResource(IntPtr hResData);
    public static byte[] ReadResource(string path, int resId, int resType) {
        IntPtr hMod = LoadLibraryExW(path, IntPtr.Zero, LOAD_LIBRARY_AS_DATAFILE);
        if (hMod == IntPtr.Zero) return null;
        try {
            IntPtr hRes = FindResourceW(hMod, new IntPtr(resId), new IntPtr(resType));
            if (hRes == IntPtr.Zero) return null;
            uint size = SizeofResource(hMod, hRes);
            if (size == 0) return null;
            IntPtr hData = LoadResource(hMod, hRes);
            if (hData == IntPtr.Zero) return null;
            IntPtr ptr = LockResource(hData);
            if (ptr == IntPtr.Zero) return null;
            byte[] buf = new byte[size];
            Marshal.Copy(ptr, buf, 0, (int)size);
            return buf;
        } finally {
            FreeLibrary(hMod);
        }
    }
}
'@
}

# ---- [Manifest] RT_MANIFEST ID 1 exact XML ----
Section 'Manifest (RT_MANIFEST ID 1)'
$mBytes = [SetupPeResourceReader]::ReadResource($Setup, 1, 24)
if (-not $mBytes) {
    Fail 'Manifest' 'missing embedded RT_MANIFEST ID 1'
} else {
    try {
        $mText = [Text.Encoding]::UTF8.GetString($mBytes).TrimStart([char]0xFEFF)
        [xml]$mXml = $mText
        $execNodes = @($mXml.SelectNodes("//*[local-name()='requestedExecutionLevel']"))
        if ($execNodes.Count -ne 1) {
            Fail 'Manifest' "expected 1 requestedExecutionLevel element, found $($execNodes.Count)"
        } else {
            $lvl = $execNodes[0].GetAttribute('level')
            $uia = $execNodes[0].GetAttribute('uiAccess')
            Write-Host "  requestedExecutionLevel: level=$lvl uiAccess=$uia"
            if ($lvl -cne 'asInvoker' -or $uia -cne 'false') {
                Fail 'Manifest' "requestedExecutionLevel is level='$lvl' uiAccess='$uia', expected asInvoker/false"
            }
        }
        $ccNodes = @($mXml.SelectNodes("//*[local-name()='assemblyIdentity' and @name='Microsoft.Windows.Common-Controls' and @version='6.0.0.0']"))
        if ($ccNodes.Count -lt 1) {
            Fail 'Manifest' 'missing Microsoft.Windows.Common-Controls 6.0.0.0'
        }
        $dpiNodes = @($mXml.SelectNodes("//*[local-name()='dpiAwareness']"))
        if ($dpiNodes.Count -ne 1 -or $dpiNodes[0].InnerText.Trim() -cne 'PerMonitorV2') {
            Fail 'Manifest' 'missing dpiAwareness=PerMonitorV2'
        }
        $osNodes = @($mXml.SelectNodes("//*[local-name()='supportedOS' and @Id='{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}']"))
        if ($osNodes.Count -lt 1) {
            Fail 'Manifest' 'missing Win10/11 supportedOS GUID {8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}'
        }
    } catch {
        Fail 'Manifest' "RT_MANIFEST XML parse failed: $($_.Exception.Message)"
    }
}

# ---- [Icon] RT_GROUP_ICON ID 1 ----
Section 'Icon (RT_GROUP_ICON ID 1)'
$icoBytes = [SetupPeResourceReader]::ReadResource($Setup, 1, 14)
if (-not $icoBytes -or $icoBytes.Length -lt 6) {
    Fail 'Icon' 'missing or truncated embedded RT_GROUP_ICON ID 1'
} else {
    $icoRes = [BitConverter]::ToUInt16($icoBytes, 0)
    $icoType = [BitConverter]::ToUInt16($icoBytes, 2)
    $icoCount = [BitConverter]::ToUInt16($icoBytes, 4)
    Write-Host "  RT_GROUP_ICON(1): reserved=$icoRes type=$icoType count=$icoCount bytes=$($icoBytes.Length)"
    if ($icoRes -ne 0 -or $icoType -ne 1 -or $icoCount -ne 8 -or $icoBytes.Length -ne (6 + $icoCount * 14)) {
        Fail 'Icon' "unexpected RT_GROUP_ICON(1) layout: reserved=$icoRes type=$icoType count=$icoCount len=$($icoBytes.Length)"
    }
}

# ---- [EmbeddedMsi] RT_RCDATA ID 101 SHA-256 == input MSI ----
Section 'EmbeddedMsi (RT_RCDATA ID 101)'
$rcBytes = [SetupPeResourceReader]::ReadResource($Setup, 101, 10)
if (-not $rcBytes) {
    Fail 'EmbeddedMsi' 'missing embedded RT_RCDATA ID 101'
} else {
    if ($rcBytes.Length -le 0 -or $rcBytes.Length -gt 268435456) {
        Fail 'EmbeddedMsi' "embedded MSI size $($rcBytes.Length) is out of bounds"
    }
    $wantMagic = [byte[]]@(0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1)
    if ($rcBytes.Length -lt 8 -or ([BitConverter]::ToString($rcBytes[0..7]) -cne [BitConverter]::ToString($wantMagic))) {
        Fail 'EmbeddedMsi' 'embedded RT_RCDATA ID 101 does not begin with OLE2 MSI magic'
    }
    $extractedPath = Join-Path $Work 'extracted.msi'
    [IO.File]::WriteAllBytes($extractedPath, $rcBytes)
    $gotSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $extractedPath).Hash.ToLowerInvariant()
    $wantSha = (Get-FileHash -Algorithm SHA256 -LiteralPath $Msi).Hash.ToLowerInvariant()
    Write-Host "  extracted RT_RCDATA(101) SHA-256: $gotSha"
    Write-Host "  expected input MSI       SHA-256: $wantSha"
    if ($gotSha -cne $wantSha) {
        Fail 'EmbeddedMsi' "embedded MSI SHA-256 $gotSha does not match input MSI $wantSha"
    }
    # The platform of the embedded MSI (SummaryInformation PID_TEMPLATE, "x64;1028" / "Arm64;1028") must be the one of -Arch.
    $installer = $null; $db = $null; $summary = $null; $tpl = ''
    try {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $db = $installer.GetType().InvokeMember('OpenDatabase', [Reflection.BindingFlags]::InvokeMethod, $null, $installer, [object[]]@([string]$extractedPath, [int]0))
        $summary = $db.GetType().InvokeMember('SummaryInformation', [Reflection.BindingFlags]::GetProperty, $null, $db, [object[]]@([int]0))
        $tpl = [string]$summary.GetType().InvokeMember('Property', [Reflection.BindingFlags]::GetProperty, $null, $summary, [object[]]@([int]7))
    } finally {
        foreach ($o in $summary, $db, $installer) {
            if ($null -ne $o -and [Runtime.InteropServices.Marshal]::IsComObject($o)) { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($o) }
        }
    }
    $tplPlat = ($tpl -split ';', 2)[0].Trim()
    $wantPlat = if ($Arch -eq 'arm64') { 'Arm64' } else { 'x64' }
    Write-Host "  embedded MSI PID_TEMPLATE=$tpl (expected platform $wantPlat)"
    if ($tplPlat -ine $wantPlat) {
        Fail 'EmbeddedMsi' "embedded MSI platform is '$tplPlat' (raw '$tpl'), expected '$wantPlat' for -Arch $Arch"
    }
}

Write-Host ''
if ($script:failures.Count -gt 0) {
    Write-Host "check-setup: $($script:failures.Count) failure(s) in $Setup"
    exit 1
}
Write-Host "check-setup: $Setup matches the contract"
