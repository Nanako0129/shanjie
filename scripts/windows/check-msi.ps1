#Requires -Version 7
<#
Checks a built installer against the installer contract: decompiles it with WiX's dark.exe (-sras: every action with its sequence number;
-x: the installed files and the Binary table extracted) and reads that XML, then the extracted files with dumpbin. Prints every row it
reads, one line per finding, and exits 1 when anything differs. Every failure line starts with "FAIL [<area>]" so a broken copy can be
matched to the place it was broken (ci.yml's windows-msi job builds nineteen broken copies and the test package T and expects each to fail).

  check-msi.ps1 -Msi <file.msi> [-Arch x64|arm64] [-Work <dir>]

The expected tables below are the ones of windows/installer/shanjie.wxs: change both together. Runs in PowerShell 7 on Windows with WiX 3
under %WIX% and Visual Studio's dumpbin.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Msi,
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$Work
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Msi = (Resolve-Path $Msi).Path
if (-not $Work) { $Work = "$Msi.check" }
# dark writes the extraction folder into each Source as given: a relative -Work gave relative paths (first CI runs), so always pass a full one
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

# ---- tools ----
if (-not $env:WIX) { throw 'WIX is not set' }
$dark = Join-Path $env:WIX 'bin\dark.exe'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$dumpbin = @(& $vswhere -latest -products '*' -find 'VC/Tools/MSVC/**/bin/Hostx64/x64/dumpbin.exe') | Select-Object -First 1
if (-not $dumpbin) { throw 'dumpbin.exe not found' }
function Invoke-Dumpbin([string]$Option, [string]$Path) {
    $o = & $dumpbin -nologo $Option $Path
    if ($LASTEXITCODE -ne 0) { throw "dumpbin $Option $Path exited with $LASTEXITCODE" }
    @($o | ForEach-Object { $_.TrimEnd("`r") })
}

# ---- decompile ----
$x = Join-Path $Work 'x'
$wxs = Join-Path $Work 'decompiled.wxs'
New-Item -ItemType Directory -Force $x | Out-Null
& $dark -nologo -sras -x $x $Msi $wxs
if ($LASTEXITCODE -ne 0) { throw "dark exited with $LASTEXITCODE" }
[xml]$doc = [IO.File]::ReadAllText($wxs)
$ns = [Xml.XmlNamespaceManager]::new($doc.NameTable)
$ns.AddNamespace('w', 'http://schemas.microsoft.com/wix/2006/wi')
function Nodes([string]$XPath, [Xml.XmlNode]$From = $doc) { @($From.SelectNodes($XPath, $ns)) }
function Attr([Xml.XmlNode]$Node, [string]$Name) { $a = $Node.Attributes[$Name]; if ($a) { $a.Value } else { $null } }
function Extracted([Xml.XmlNode]$Node) {
    $src = Attr $Node 'Source'
    if (-not $src) { $src = Attr $Node 'SourceFile' }
    if (-not $src) { return $null }
    # dark -x writes absolute paths into Source (first CI run); a relative SourceDir\ path is joined to the extraction folder
    if ([IO.Path]::IsPathRooted($src)) { return $src }
    Join-Path $x ($src -replace '^SourceDir\\', '')
}

Section 'CustomAction'
Nodes '//w:CustomAction' | ForEach-Object { Write-Host $_.OuterXml }
foreach ($seq in 'InstallExecuteSequence', 'InstallUISequence', 'AdminExecuteSequence', 'AdminUISequence', 'AdvertiseExecuteSequence') {
    Section $seq
    Nodes "//w:$seq/*" | Sort-Object { [int](Attr $_ 'Sequence') } | ForEach-Object { Write-Host $_.OuterXml }
}
Section 'Dialogs (id, then controls with their events and conditions)'
foreach ($d in Nodes '//w:Dialog') {
    Write-Host "Dialog $(Attr $d 'Id')"
    foreach ($c in Nodes 'w:Control' $d) {
        $inner = @(Nodes 'w:Publish|w:Condition' $c | ForEach-Object { $_.OuterXml }) -join ' '
        Write-Host "  Control $(Attr $c 'Id') Type=$(Attr $c 'Type') $inner"
    }
}
Nodes '//w:Publish[@Dialog]' | ForEach-Object { Write-Host $_.OuterXml }
Section 'Property'
Nodes '//w:Property' | ForEach-Object { Write-Host $_.OuterXml }
Section 'LaunchCondition'
Nodes '/w:Wix/w:Product/w:Condition' | ForEach-Object { Write-Host $_.OuterXml }
Section 'Registry'
Nodes '//w:RegistryKey|//w:RegistryValue|//w:RemoveRegistryKey|//w:RemoveRegistryValue' | ForEach-Object { Write-Host $_.OuterXml }
Section 'Binary'
Nodes '//w:Binary' | ForEach-Object { Write-Host $_.OuterXml }
Section 'Upgrade'
Nodes '//w:Upgrade' | ForEach-Object { Write-Host $_.OuterXml }
Section 'Package'
$pkgNodes = @(Nodes '/w:Wix/w:Product/w:Package')
if ($pkgNodes.Count -ne 1) {
    Fail 'Package' "expected 1 Package element, found $($pkgNodes.Count)"
} else {
    $pkg = $pkgNodes[0]
    Write-Host $pkg.OuterXml
    $plat = Attr $pkg 'Platforms'
    if (-not $plat) { $plat = Attr $pkg 'Platform' }
    $pkgScope = Attr $pkg 'InstallScope'
    $pkgPriv = Attr $pkg 'InstallPrivileges'
    # WiX 3.14 dark.exe omits Platforms/Platform on ARM64 MSIs, so read the authoritative Summary Information Stream PID_TEMPLATE (Property 7) via COM.
    $installer = $null
    $db = $null
    $summary = $null
    $tpl = ''
    try {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $db = $installer.GetType().InvokeMember('OpenDatabase', [Reflection.BindingFlags]::InvokeMethod, $null, $installer, [object[]]@([string]$Msi, [int]0))
        $summary = $db.GetType().InvokeMember('SummaryInformation', [Reflection.BindingFlags]::GetProperty, $null, $db, [object[]]@([int]0))
        $tplRaw = $summary.GetType().InvokeMember('Property', [Reflection.BindingFlags]::GetProperty, $null, $summary, [object[]]@([int]7))
        if ($null -ne $tplRaw) { $tpl = [string]$tplRaw }
    } finally {
        if ($null -ne $summary -and [Runtime.InteropServices.Marshal]::IsComObject($summary)) { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary) }
        if ($null -ne $db -and [Runtime.InteropServices.Marshal]::IsComObject($db)) { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) }
        if ($null -ne $installer -and [Runtime.InteropServices.Marshal]::IsComObject($installer)) { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer) }
    }
    Write-Host "  PID_TEMPLATE=$tpl"
    $tplParts = @($tpl -split ';', 2)
    $tplPlat = $tplParts[0].Trim()
    $tplLang = if ($tplParts.Count -ge 2) { $tplParts[1].Trim() } else { '' }
    $expectedTplPlat = if ($Arch -eq 'arm64') { 'Arm64' } else { 'x64' }
    if ($tplPlat -ine $expectedTplPlat) {
        Fail 'Arch' "MSI SummaryInformation PID_TEMPLATE platform is '$tplPlat' (raw '$tpl'), expected '$Arch'"
    }
    if ($tplLang -cne '1028') {
        Fail 'Package' "MSI SummaryInformation PID_TEMPLATE language is '$tplLang' (raw '$tpl'), expected '1028'"
    }
    if ($plat -and $plat -cne $Arch) { Fail 'Arch' "Package Platforms/Platform is '$plat', expected '$Arch'" }
    if ($null -ne $pkgScope -and $pkgScope -cne 'perMachine') { Fail 'Package' "InstallScope is '$pkgScope', expected absent or 'perMachine'" }
    # WiX 3.14 dark.exe omits InstallPrivileges when WordCount bit 3 is 0 (default elevated) and emits InstallPrivileges="limited" when bit 3 is 1.
    if ($null -ne $pkgPriv -and $pkgPriv -cne 'elevated') { Fail 'Package' "InstallPrivileges is '$pkgPriv', expected absent or 'elevated'" }
}

Section 'Directory'
$allDirs = @(Nodes '//w:Directory')
$allDirs | ForEach-Object {
    $parentId = if ($_.ParentNode.LocalName -eq 'Directory') { Attr $_.ParentNode 'Id' } else { '(root)' }
    Write-Host "  $(Attr $_ 'Id')  Parent=$parentId  Name=$(Attr $_ 'Name')"
}
$expectedDirs = [Collections.Specialized.OrderedDictionary]::new([StringComparer]::Ordinal)
$expectedDirs.Add('TARGETDIR',            @{ Parent = $null;                  Name = 'SourceDir'; ExactName = $true })
$expectedDirs.Add('ProgramFiles64Folder', @{ Parent = 'TARGETDIR';            Name = '.';         ExactName = $false })
$expectedDirs.Add('ProgramMenuFolder',    @{ Parent = 'TARGETDIR';            Name = '.';         ExactName = $false })
$expectedDirs.Add('InstallDir',           @{ Parent = 'ProgramFiles64Folder'; Name = 'Shanjie';   ExactName = $true })
$expectedDirs.Add('DataDir',              @{ Parent = 'InstallDir';           Name = 'data';      ExactName = $true })
$expectedDirs.Add('LexiconDir',           @{ Parent = 'DataDir';              Name = 'lexicon';   ExactName = $true })
$expectedDirs.Add('PacksDir',             @{ Parent = 'DataDir';              Name = 'packs';     ExactName = $true })
$expectedDirs.Add('LmDir',                @{ Parent = 'DataDir';              Name = 'lm';        ExactName = $true })
$expectedDirs.Add('LicensesDir',          @{ Parent = 'InstallDir';           Name = 'LICENSES';  ExactName = $true })
$seenDirs = [Collections.Generic.Dictionary[string, Xml.XmlNode]]::new([StringComparer]::Ordinal)
$winuiDirIds = [Collections.Generic.List[string]]::new()
foreach ($d in $allDirs) {
    $id = Attr $d 'Id'
    if (-not $id) { Fail 'Directory' "Directory without Id: $($d.OuterXml)"; continue }
    if ($seenDirs.ContainsKey($id)) { Fail 'Directory' "duplicate Directory Id '$id'"; continue }
    $seenDirs[$id] = $d
    if (-not $expectedDirs.Contains($id)) {
        if ($id -cnotmatch '[a-z]') {
            Fail 'Directory' "unexpected Directory '$id' has no lower-case letter (public property)"
            continue
        }
        $allowedWinuiDirAttrs = @('Id', 'Name', 'ShortName')
        foreach ($a in $d.Attributes) {
            if ($allowedWinuiDirAttrs -cnotcontains $a.Name) {
                Fail 'Directory' "WinUI Directory '$id' has unexpected attribute '$($a.Name)'='$($a.Value)'"
            }
        }
        $segs = [Collections.Generic.List[string]]::new()
        $cur = $d
        $underInstallDir = $false
        while ($null -ne $cur -and $cur.LocalName -eq 'Directory') {
            $curId = Attr $cur 'Id'
            if ($curId -ceq 'InstallDir') {
                $underInstallDir = $true
                break
            }
            $curName = Attr $cur 'Name'
            if (-not $curName -or $curName -eq '.' -or $curName -eq '..' -or $curName -match '[\\/]') {
                $segs.Clear()
                break
            }
            $segs.Insert(0, $curName)
            $cur = $cur.ParentNode
        }
        if (-not $underInstallDir -or $segs.Count -eq 0) {
            Fail 'Directory' "unexpected Directory '$id' (Name='$(Attr $d 'Name')') outside InstallDir WinUI subtree"
            continue
        }
        $relDir = $segs -join '\'
        if ($relDir -inotmatch '^(zh-TW|zh-Hant|en-US|Microsoft\.UI\.Xaml(\\[A-Za-z0-9_.-]+)*)$') {
            Fail 'Directory' "unexpected Directory '$id' at '$relDir' (not in WinUI 3 allowlist: zh-TW, zh-Hant, en-US, Microsoft.UI.Xaml)"
            continue
        }
        $winuiDirIds.Add($id)
        continue
    }
    $spec = $expectedDirs[$id]
    $parentId = if ($d.ParentNode.LocalName -eq 'Directory') { Attr $d.ParentNode 'Id' } else { $null }
    if ($parentId -cne $spec.Parent) {
        Fail 'Directory' "Directory '$id' has parent '$parentId', expected '$($spec.Parent)'"
    }
    $name = Attr $d 'Name'
    if ($spec.ExactName) {
        if ($name -cne $spec.Name) {
            Fail 'Directory' "Directory '$id' has Name '$name', expected '$($spec.Name)'"
        }
    } else {
        if ($null -ne $name -and $name -cne '.') {
            Fail 'Directory' "Directory '$id' has Name '$name', expected absent or '.'"
        }
        $allowedDirAttrs = @('Id', 'Name')
        foreach ($a in $d.Attributes) {
            if ($allowedDirAttrs -cnotcontains $a.Name) {
                Fail 'Directory' "Directory '$id' has unexpected attribute '$($a.Name)'='$($a.Value)'"
            }
        }
    }
}
foreach ($id in $expectedDirs.Keys) {
    if (-not $seenDirs.ContainsKey($id)) {
        Fail 'Directory' "missing expected Directory '$id'"
    }
}
if ($seenDirs.ContainsKey('ProgramMenuFolder')) {
    $pmf = $seenDirs['ProgramMenuFolder']
    $pmfChildDirs = @(Nodes 'w:Directory' $pmf)
    $pmfChildComps = @(Nodes 'w:Component' $pmf)
    if ($pmfChildDirs.Count -gt 0) {
        Fail 'Directory' "ProgramMenuFolder has $($pmfChildDirs.Count) child Directory element(s)"
    }
    if ($pmfChildComps.Count -gt 0) {
        Fail 'Directory' "ProgramMenuFolder has $($pmfChildComps.Count) child Component element(s)"
    }
}

Section 'Files (id, install path, extracted as)'

# ---- the install folder and the files ----
$installId = $null
if ($seenDirs.ContainsKey('InstallDir')) {
    $installId = Attr $seenDirs['InstallDir'] 'Id'
    if ($installId -cnotmatch '[a-z]') { Fail 'Directory' "the install folder's id $installId has no lower-case letter (a public property can be set from the command line)" }
}
$expectedFiles = @(
    'shanjie_tip.dll', 'shanjie-host.exe', 'shanjie-settings.exe', 'shanjie-maintain.exe', 'LICENSE', 'data\models.tsv',
    'data\lexicon\mcbpmf-data.txt', 'data\lexicon\overlay-add.tsv', 'data\lexicon\sandhi-add.tsv', 'data\lexicon\names-add.tsv', 'data\lexicon\lexicon-core.sjlx', 'data\lexicon\predidx-core.sjpi', 'data\lexicon\demote.tsv',
    'data\lexicon\variant-order.tsv', 'data\lexicon\std-exempt.tsv', 'data\lexicon\rerank-protect.tsv', 'data\lexicon\word-boost.tsv', 'data\lexicon\digits.tsv', 'data\lexicon\english.tsv', 'data\lexicon\mixed-words.tsv',
    'data\packs\acg-add.tsv', 'data\packs\acg-sources.tsv', 'data\packs\acg.json',
    'data\packs\quotes-add.tsv', 'data\packs\quotes.json',
    'data\packs\it-add.tsv', 'data\packs\it-sources.tsv', 'data\packs\it.json',
    'data\packs\meme-add.tsv', 'data\packs\meme-sources.tsv', 'data\packs\meme.json',
    'data\packs\beauty-add.tsv', 'data\packs\beauty-sources.tsv', 'data\packs\beauty.json',
    'data\lm\bigram.sjlm', 'data\lm\classes.sjc', 'data\lm\kn.sjkn', 'data\lm\trigram.sjt3', 'data\lm\trigram-chat.sjt3', 'data\lm\tinylm.sjtl', 'data\lm\colloquial.sjlm',
    'LICENSES\McBopomofo-MIT.txt', 'LICENSES\data.md', 'LICENSES\name-suggestion-index-BSD-3-Clause.txt', 'LICENSES\colloquial-attribution.tsv',
    'LICENSES\MOE-dict-revised-terms.txt', 'LICENSES\MOE-dict-concised-terms.txt',
    'LICENSES\CC-BY-SA-4.0-attribution.txt'
)
$files = @{}
foreach ($f in Nodes '//w:File') {
    $dirs = [Collections.Generic.List[Xml.XmlNode]]::new()
    for ($p = $f.ParentNode; $p -is [Xml.XmlElement]; $p = $p.ParentNode) { if ($p.LocalName -eq 'Directory') { $dirs.Insert(0, $p) } }
    $at = -1
    for ($i = 0; $i -lt $dirs.Count; $i++) { if ($installId -and (Attr $dirs[$i] 'Id') -ceq $installId) { $at = $i } }
    $name = Attr $f 'Name'
    if ($at -lt 0) { Fail 'Files' "file $(Attr $f 'Id') ($name) is outside the install folder"; continue }
    $rel = (@($dirs | Select-Object -Skip ($at + 1) | ForEach-Object { Attr $_ 'Name' }) + $name) -join '\'
    $path = Extracted $f
    Write-Host "$(Attr $f 'Id')  $rel  <-  $path"
    if ($files.ContainsKey($rel)) { Fail 'Files' "$rel is listed twice" }
    $files[$rel] = $path
    if ($null -ne (Attr $f 'SelfRegCost')) { Fail 'SelfReg' "$rel has SelfRegCost" }
}
foreach ($e in $expectedFiles) { if (-not $files.ContainsKey($e)) { Fail 'Files' "missing $e" } }
$winuiFiles = [Collections.Generic.List[string]]::new()
foreach ($k in ($files.Keys | Sort-Object)) {
    if ($expectedFiles -contains $k) { continue }
    $inWinuiRoot = ($k -notlike '*\*')
    $inWinuiDir = ($k -ilike 'zh-TW\*' -or $k -ilike 'zh-Hant\*' -or $k -ilike 'en-US\*' -or $k -ilike 'Microsoft.UI.Xaml\*')
    if (-not $inWinuiRoot -and -not $inWinuiDir) {
        Fail 'Files' "not in the list: $k"
        continue
    }
    $leafLower = (Split-Path -Leaf $k).ToLowerInvariant()
    if ($leafLower -eq 'onnxruntime.dll' -or $leafLower -eq 'directml.dll' -or
        $leafLower -like '*widgets*' -or $leafLower -like '*appsdk.ai*' -or $leafLower -like '*windowsappsdk.ai*' -or
        $leafLower -like '*.pdb' -or $leafLower -like '*.lib' -or $leafLower -like '*.exp' -or
        $leafLower -like '*.ilk' -or $leafLower -like '*.pri.xml' -or $leafLower -like '*.recipe' -or
        $leafLower -like '*.lastcodeanalysissucceeded') {
        Fail 'Files' "forbidden non-modular or debug file in MSI: $k"
        continue
    }
    $winuiFiles.Add($k)
}
foreach ($k in @($files.Keys)) { if (-not $files[$k] -or -not (Test-Path -LiteralPath $files[$k] -PathType Leaf)) { Fail 'Files' "$k was not extracted"; $files.Remove($k) } }
Write-Host "WinUI payload files: $($winuiFiles.Count)"
if ($winuiFiles.Count -eq 0) {
    Fail 'Files' 'missing WinUI 3 payload files'
} else {
    if (-not $files.ContainsKey('Microsoft.UI.Xaml.dll')) {
        Fail 'Files' 'missing WinUI 3 core runtime Microsoft.UI.Xaml.dll'
    } elseif ((Get-Item -LiteralPath $files['Microsoft.UI.Xaml.dll']).Length -le 0) {
        Fail 'Files' 'Microsoft.UI.Xaml.dll is empty'
    }
    if (-not $files.ContainsKey('shanjie-settings.pri')) {
        Fail 'Files' 'missing unpackaged WinUI 3 merged PRI file shanjie-settings.pri'
    } elseif ((Get-Item -LiteralPath $files['shanjie-settings.pri']).Length -le 0) {
        Fail 'Files' 'shanjie-settings.pri is empty'
    }
    if (@($winuiFiles | Where-Object { $_ -ilike 'zh-TW\*' }).Count -lt 1) {
        Fail 'Files' 'missing zh-TW WinUI 3 resource files'
    }
}

# The models and the colloquial attribution list equal data/*.sha256.
$hashFiles = @{
    'data\lm\bigram.sjlm' = 'bigram.sjlm'; 'data\lm\classes.sjc' = 'classes.sjc'; 'data\lm\kn.sjkn' = 'kn.sjkn'; 'data\lm\trigram.sjt3' = 'trigram.sjt3'
    'data\lm\trigram-chat.sjt3' = 'trigram-chat.sjt3'; 'data\lm\tinylm.sjtl' = 'tinylm.sjtl'; 'data\lm\colloquial.sjlm' = 'colloquial.sjlm'
    'LICENSES\colloquial-attribution.tsv' = 'colloquial-attribution.tsv'
}
Section 'Model hashes'
foreach ($rel in $hashFiles.Keys) {
    $want = ([IO.File]::ReadAllText((Join-Path $Repo "data\$($hashFiles[$rel]).sha256")).Trim() -split '\s+')[0].ToLowerInvariant()
    if (-not $files.ContainsKey($rel)) { continue }
    $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $files[$rel]).Hash.ToLowerInvariant()
    Write-Host "$got  $rel (want $want)"
    if ($got -ne $want) { Fail 'Files' "$rel has SHA-256 $got, data/$($hashFiles[$rel]).sha256 says $want" }
}

# data\models.tsv equals the repository's data\models.tsv byte for byte, and every row's SHA-256 matches data\*.sha256 (WIN-W9 §1.6).
Section 'data\models.tsv'
if ($files.ContainsKey('data\models.tsv')) {
    $repoModels = Join-Path $Repo 'data\models.tsv'
    $gotHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $files['data\models.tsv']).Hash.ToLowerInvariant()
    $wantHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $repoModels).Hash.ToLowerInvariant()
    Write-Host "$gotHash  data\models.tsv (repo $wantHash)"
    if ($gotHash -ne $wantHash) { Fail 'Files' 'data\models.tsv differs from repository data\models.tsv' }
    $rows = @([IO.File]::ReadAllLines($files['data\models.tsv']) | Where-Object { $_ -and -not $_.StartsWith('#') })
    if ($rows.Count -ne 7) { Fail 'Files' "data\models.tsv has $($rows.Count) rows, expected 7" }
    foreach ($row in $rows) {
        $cols = $row -split "`t"
        if ($cols.Count -ne 4) { Fail 'Files' "data\models.tsv malformed row: $row"; continue }
        $shaPath = Join-Path $Repo "data\$($cols[0]).sha256"
        if (-not (Test-Path -LiteralPath $shaPath -PathType Leaf)) { Fail 'Files' "data\models.tsv references unknown model $($cols[0])"; continue }
        $wantRow = ([IO.File]::ReadAllText($shaPath).Trim() -split '\s+')[0].ToLowerInvariant()
        if ($cols[1].ToLowerInvariant() -ne $wantRow) { Fail 'Files' "data\models.tsv hash for $($cols[0]) is $($cols[1]), data/$($cols[0]).sha256 says $wantRow" }
    }
}

# lexicon-core.sjlx (docs/spec/lexicon-binary.md §7) is optional for the core: rebuilt from the repository's data\lexicon by the same evaluation CLI
# (scripts/windows/build-msi.ps1 built it in the repository's target folder; cargo is a no-op when it is current), it must equal the installed one byte for byte.
Section 'lexicon-core.sjlx'
if ($files.ContainsKey('data\lexicon\lexicon-core.sjlx')) {
    & cargo build --release --locked --manifest-path (Join-Path $Repo 'Cargo.toml') -p cli --bin shanjie-eval
    if ($LASTEXITCODE -ne 0) { throw "cargo build of shanjie-eval exited with $LASTEXITCODE" }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Repo 'target' }
    $rebuilt = Join-Path $Work 'lexicon-core.sjlx'
    & (Join-Path $target 'release\shanjie-eval.exe') lexbin build --lexicon (Join-Path $Repo 'data\lexicon') --out $rebuilt
    if ($LASTEXITCODE -ne 0) { throw "shanjie-eval lexbin build exited with $LASTEXITCODE" }
    $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $files['data\lexicon\lexicon-core.sjlx']).Hash.ToLowerInvariant()
    $want = (Get-FileHash -Algorithm SHA256 -LiteralPath $rebuilt).Hash.ToLowerInvariant()
    Write-Host "$got  data\lexicon\lexicon-core.sjlx (rebuilt $want)"
    if ($got -ne $want) { Fail 'Files' "data\lexicon\lexicon-core.sjlx differs from the one rebuilt from data\lexicon" }
}

# predidx-core.sjpi (docs/spec/prediction-index-binary.md §5) is optional for the core the same way: rebuilt by the same evaluation CLI from the lexicon rebuilt above
# (copied beside the repository's data\lexicon texts, which `predidx build` reads) and the repository's data\lm\bigram.sjlm, checked against its recorded hash first.
Section 'predidx-core.sjpi'
if ($files.ContainsKey('data\lexicon\predidx-core.sjpi')) {
    $rebuiltLex = Join-Path $Work 'lexicon-core.sjlx'
    $bigram = Join-Path $Repo 'data\lm\bigram.sjlm'
    $bigramWant = ([IO.File]::ReadAllText((Join-Path $Repo 'data\bigram.sjlm.sha256')).Trim() -split '\s+')[0].ToLowerInvariant()
    if (-not (Test-Path -LiteralPath $rebuiltLex -PathType Leaf)) {
        Fail 'Files' 'cannot rebuild predidx-core.sjpi: the rebuilt lexicon-core.sjlx is missing'
    } elseif (-not (Test-Path -LiteralPath $bigram -PathType Leaf) -or (Get-FileHash -Algorithm SHA256 -LiteralPath $bigram).Hash.ToLowerInvariant() -ne $bigramWant) {
        Fail 'Files' 'cannot rebuild predidx-core.sjpi: data\lm\bigram.sjlm is missing or does not match data\bigram.sjlm.sha256'
    } else {
        $predSrc = Join-Path $Work 'predidx-src'
        if (Test-Path -LiteralPath $predSrc) { Remove-Item -LiteralPath $predSrc -Recurse -Force }
        Copy-Item -LiteralPath (Join-Path $Repo 'data\lexicon') -Destination $predSrc -Recurse
        Copy-Item -LiteralPath $rebuiltLex -Destination $predSrc -Force
        $rebuiltPred = Join-Path $Work 'predidx-core.sjpi'
        & (Join-Path $target 'release\shanjie-eval.exe') predidx build --lexicon $predSrc --lm $bigram --out $rebuiltPred
        if ($LASTEXITCODE -ne 0) { throw "shanjie-eval predidx build exited with $LASTEXITCODE" }
        Remove-Item -LiteralPath $predSrc -Recurse -Force
        $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $files['data\lexicon\predidx-core.sjpi']).Hash.ToLowerInvariant()
        $want = (Get-FileHash -Algorithm SHA256 -LiteralPath $rebuiltPred).Hash.ToLowerInvariant()
        Write-Host "$got  data\lexicon\predidx-core.sjpi (rebuilt $want)"
        if ($got -ne $want) { Fail 'Files' 'data\lexicon\predidx-core.sjpi differs from the one rebuilt from data\lexicon and data\lm\bigram.sjlm' }
    }
}

# The attribution file's first paragraph names exactly these files (as scripts/build-app.sh writes them).
$attributed = @('overlay-add.tsv', 'names-add.tsv', 'lexicon-core.sjlx', 'predidx-core.sjpi', 'packs/acg-add.tsv', 'packs/acg-sources.tsv', 'packs/acg.json', 'packs/it-add.tsv', 'packs/it-sources.tsv', 'packs/it.json',
    'packs/meme-add.tsv', 'packs/meme-sources.tsv', 'packs/meme.json',
    'demote.tsv', 'std-exempt.tsv', 'digits.tsv', 'english.tsv', 'bigram.sjlm', 'classes.sjc', 'kn.sjkn', 'trigram.sjt3', 'trigram-chat.sjt3', 'tinylm.sjtl', 'colloquial.sjlm')
Section 'CC-BY-SA-4.0-attribution.txt'
if ($files.ContainsKey('LICENSES\CC-BY-SA-4.0-attribution.txt')) {
    $text = [IO.File]::ReadAllText($files['LICENSES\CC-BY-SA-4.0-attribution.txt']) -replace "`r`n", "`n"
    $i = $text.IndexOf('are licensed')
    if ($i -lt 0) { Fail 'Attribution' 'no "are licensed" in the attribution file' }
    else {
        $named = @(($text.Substring(0, $i) -replace '\s+', ' ') -split ',| and ' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        Write-Host ($named -join ' | ')
        foreach ($n in $attributed) { if ($named -cnotcontains $n) { Fail 'Attribution' "the first paragraph does not name $n" } }
        foreach ($n in $named) { if ($attributed -cnotcontains $n) { Fail 'Attribution' "the first paragraph names $n, which is not in the list" } }
        if ($named.Count -ne $attributed.Count) { Fail 'Attribution' "the first paragraph names $($named.Count) files, the list has $($attributed.Count)" }
    }
    $memeMatch = [regex]::Match($text, '(?m)^packs/meme-add\.tsv:.*\n(?:  .*\n?)*')
    if (-not $memeMatch.Success) {
        Fail 'Attribution' 'missing packs/meme-add.tsv: attribution paragraph'
    } else {
        $para = $memeMatch.Value
        foreach ($req in 'Fandom 迷因 Wiki', 'PTT 鄉民百科', 'Wikipedia') {
            if ($para -notmatch [regex]::Escape($req)) {
                Fail 'Attribution' "packs/meme-add.tsv paragraph missing attribution for '$req'"
            }
        }
    }
}

# ---- the binaries ----
$productNode = @(Nodes '/w:Wix/w:Product')
$msiProductName = if ($productNode.Count -eq 1) { Attr $productNode[0] 'Name' } else { '' }
$msiVersion = if ($productNode.Count -eq 1) { Attr $productNode[0] 'Version' } else { '' }
Write-Host "MSI Product: Name='$msiProductName' Version='$msiVersion'"
if ($msiProductName -cne '善解輸入法') { Fail 'Product' "MSI Product/@Name is '$msiProductName', expected '善解輸入法'" }

$forbiddenNetDlls = @(
    'winhttp.dll', 'wininet.dll', 'ws2_32.dll', 'wsock32.dll', 'dnsapi.dll', 'urlmon.dll',
    'iphlpapi.dll', 'mswsock.dll', 'cryptnet.dll', 'httpapi.dll', 'webservices.dll',
    'secur32.dll', 'schannel.dll', 'wintrust.dll'
)
function Check-NetworkDlls([string]$Area, [string]$Label, [string[]]$Deps, [string[]]$Imports, [bool]$AllowWinHttp) {
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($line in @($Deps) + @($Imports)) {
        if ($line -match '(?i)^\s+(\S+\.dll)$') {
            $null = $seen.Add($Matches[1].Trim().ToLowerInvariant())
        }
    }
    foreach ($dll in $seen) {
        if ($AllowWinHttp -and $dll -eq 'winhttp.dll') { continue }
        if ($forbiddenNetDlls -contains $dll -or $dll -match '^api-ms-win-.*winhttp' -or $dll -match '^api-ms-win-net-') {
            Fail $Area "$Label imports forbidden network DLL $dll"
        }
    }
}
function Check-PeVersionInfo([string]$Area, [string]$Label, [string]$Path, [string]$WantName, [string]$WantVersion) {
    $vi = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    $numFile = "$($vi.FileMajorPart).$($vi.FileMinorPart).$($vi.FileBuildPart)"
    $numProd = "$($vi.ProductMajorPart).$($vi.ProductMinorPart).$($vi.ProductBuildPart)"
    Write-Host "  $Label VERSIONINFO: ProductName='$($vi.ProductName)' ProductVersion='$($vi.ProductVersion)' FileVersion='$($vi.FileVersion)' NumFile=$numFile NumProd=$numProd"
    if ($vi.ProductName -cne $WantName) { Fail $Area "$Label ProductName is '$($vi.ProductName)', expected '$WantName'" }
    if ($vi.ProductVersion -cne $WantVersion) { Fail $Area "$Label ProductVersion is '$($vi.ProductVersion)', expected '$WantVersion'" }
    if ($vi.FileVersion -cne $WantVersion) { Fail $Area "$Label FileVersion is '$($vi.FileVersion)', expected '$WantVersion'" }
    if ($numFile -cne $WantVersion) { Fail $Area "$Label numeric FileVersion is '$numFile', expected '$WantVersion'" }
    if ($numProd -cne $WantVersion) { Fail $Area "$Label numeric ProductVersion is '$numProd', expected '$WantVersion'" }
}

$expectedMachine = if ($Arch -eq 'arm64') { 'AA64' } else { '8664' }
function Check-PeMachine([string]$Label, [string[]]$Headers) {
    $m = @($Headers | Where-Object { $_ -match '^\s*([0-9A-Fa-f]+)\s+machine\b' })
    if ($m.Count -ne 1) {
        Fail 'Arch' "$Label`: could not read PE machine header"
        return
    }
    $null = $m[0] -match '^\s*([0-9A-Fa-f]+)\s+machine\b'
    $machine = $Matches[1].ToUpperInvariant()
    Write-Host "  $Label`: machine=$machine (expected $expectedMachine)"
    if ($machine -cne $expectedMachine) {
        Fail 'Arch' "$Label`: PE machine is '$machine', expected '$expectedMachine'"
    }
}

Section 'shanjie_tip.dll, shanjie-host.exe, shanjie-settings.exe and shanjie-maintain.exe'
$s1AllowedImports = @('kernel32.dll', 'user32.dll', 'gdi32.dll', 'advapi32.dll', 'ntdll.dll', 'comctl32.dll')
foreach ($rel in 'shanjie_tip.dll', 'shanjie-host.exe', 'shanjie-settings.exe', 'shanjie-maintain.exe') {
    if (-not $files.ContainsKey($rel)) { continue }
    $headers = Invoke-Dumpbin '/headers' $files[$rel]
    Check-PeMachine $rel $headers
    if ($rel -cne 'shanjie_tip.dll') {
        $sub = @($headers -match 'subsystem \(')
        Write-Host "  $rel`: $($sub -join '; ')"
        if (-not ($headers -match 'subsystem \(Windows GUI\)')) { Fail 'Binaries' "$rel is not a windows-subsystem program" }
        if ($rel -ceq 'shanjie-maintain.exe') {
            if (-not ($headers -match 'Dynamic base')) { Fail 'Binaries' 'shanjie-maintain.exe lacks /DYNAMICBASE (ASLR)' }
            if (-not ($headers -match 'High entropy virtual addresses')) { Fail 'Binaries' 'shanjie-maintain.exe lacks /HIGHENTROPYVA' }
            if (-not ($headers -match 'NX compatible')) { Fail 'Binaries' 'shanjie-maintain.exe lacks /NXCOMPAT (DEP)' }
        }
    }
    $deps = Invoke-Dumpbin '/dependents' $files[$rel]
    $deps | ForEach-Object { Write-Host "  $_" }
    if (-not ($deps -match '(?i)^\s+kernel32\.dll$')) { Fail 'Binaries' "$rel`: no import list read" }
    if ($deps -match '(?i)vcruntime|msvcp|ucrtbase|api-ms-win-crt') { Fail 'Binaries' "$rel imports a C runtime DLL" }
    if ($deps -match '(?i)delay load') { Fail 'Binaries' "$rel has delay-loaded imports" }
    $imports = Invoke-Dumpbin '/imports' $files[$rel]
    if ($imports -match '(?i)delay load') { Fail 'Binaries' "$rel has delay-loaded imports" }
    Check-NetworkDlls 'Binaries' $rel $deps $imports ($rel -ceq 'shanjie-settings.exe')
    if ($rel -cin @('shanjie_tip.dll', 'shanjie-host.exe')) {
        if ($deps -match '(?i)\bcomctl32\.dll\b' -or $imports -match '(?i)\bcomctl32\.dll\b') {
            Fail 'Binaries' "$rel imports forbidden UI DLL comctl32.dll"
        }
        if ($imports -match '(?i)\bShellExecute(?:Ex)?[AW]\b') {
            Fail 'Binaries' "$rel imports forbidden ShellExecute* symbol"
        }
    }
    if ($rel -ceq 'shanjie-maintain.exe') {
        $mDlls = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($line in @($deps) + @($imports)) {
            if ($line -match '(?i)^\s+(\S+\.dll)$') { $null = $mDlls.Add($Matches[1].Trim().ToLowerInvariant()) }
        }
        foreach ($d in $mDlls) {
            $okCoreApi = ($d -match '^api-ms-win-core-') -and ($d -notmatch '^api-ms-win-crt-|^api-ms-win-net-|^api-ms-win-.*winhttp')
            if ($s1AllowedImports -notcontains $d -and -not $okCoreApi) {
                Fail 'Binaries' "shanjie-maintain.exe imports disallowed DLL $d (violates S1 allowlist)"
            }
        }
    }
    $exports = Invoke-Dumpbin '/exports' $files[$rel]
    if (-not ($exports -match '\sSjMarkReleaseIds(\s|$)')) { Fail 'Binaries' "$rel has no SjMarkReleaseIds export (not a release-ids build)" }
    if ($exports -match '\sSjMarkTiming(\s|$)') { Fail 'Binaries' "$rel exports SjMarkTiming (a timing build)" }
    if ($exports -match '\sSjMarkUpdateTest(\s|$)') { Fail 'Binaries' "$rel exports SjMarkUpdateTest (an update-test build)" }
    if ($exports -match '\sSjMarkTestFail(\s|$)') { Fail 'Binaries' "$rel exports SjMarkTestFail (a test-fail build)" }
    Check-PeVersionInfo 'Binaries' $rel $files[$rel] $msiProductName $msiVersion
}
# Embedded RT_MANIFEST ID 1 (shanjie-settings.exe, shanjie-maintain.exe) and absence of RT_RCDATA ID 101 (shanjie-maintain.exe).
if ($files.ContainsKey('shanjie-settings.exe') -or $files.ContainsKey('shanjie-maintain.exe')) {
    if (-not ('ShanjieResourceReader' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ShanjieResourceReader {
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
    foreach ($rel in 'shanjie-settings.exe', 'shanjie-maintain.exe') {
        if (-not $files.ContainsKey($rel)) { continue }
        $mBytes = [ShanjieResourceReader]::ReadResource($files[$rel], 1, 24)
        if (-not $mBytes) {
            Fail 'Binaries' "$rel has no embedded RT_MANIFEST ID 1"
        } else {
            try {
                $mText = [Text.Encoding]::UTF8.GetString($mBytes).TrimStart([char]0xFEFF)
                [xml]$mXml = $mText
                $execNodes = @($mXml.SelectNodes("//*[local-name()='requestedExecutionLevel']"))
                if ($execNodes.Count -ne 1) {
                    Fail 'Binaries' "$rel manifest has $($execNodes.Count) requestedExecutionLevel element(s), expected 1"
                } else {
                    $lvl = $execNodes[0].GetAttribute('level')
                    $uia = $execNodes[0].GetAttribute('uiAccess')
                    Write-Host "  $rel manifest: level=$lvl uiAccess=$uia"
                    if ($lvl -cne 'asInvoker' -or $uia -cne 'false') {
                        Fail 'Binaries' "$rel manifest has level='$lvl' uiAccess='$uia', expected asInvoker/false"
                    }
                }
                $ccNodes = @($mXml.SelectNodes("//*[local-name()='assemblyIdentity' and @name='Microsoft.Windows.Common-Controls' and @version='6.0.0.0']"))
                if ($ccNodes.Count -lt 1) {
                    Fail 'Binaries' "$rel manifest does not declare Microsoft.Windows.Common-Controls 6.0.0.0"
                }
                if ($rel -ceq 'shanjie-maintain.exe') {
                    $dpiNodes = @($mXml.SelectNodes("//*[local-name()='dpiAwareness']"))
                    if ($dpiNodes.Count -ne 1 -or $dpiNodes[0].InnerText.Trim() -cne 'PerMonitorV2') {
                        Fail 'Binaries' 'shanjie-maintain.exe manifest does not declare dpiAwareness=PerMonitorV2'
                    }
                    $osNodes = @($mXml.SelectNodes("//*[local-name()='supportedOS' and @Id='{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}']"))
                    if ($osNodes.Count -lt 1) {
                        Fail 'Binaries' 'shanjie-maintain.exe manifest does not declare Win10/11 supportedOS GUID'
                    }
                }
            } catch {
                Fail 'Binaries' "$rel manifest XML parse failed: $($_.Exception.Message)"
            }
        }
    }
    if ($files.ContainsKey('shanjie-maintain.exe')) {
        $rcData101 = [ShanjieResourceReader]::ReadResource($files['shanjie-maintain.exe'], 101, 10)
        if ($null -ne $rcData101) {
            Fail 'Binaries' 'shanjie-maintain.exe must NOT contain RT_RCDATA ID 101 (embedded MSI belongs only to setup.exe)'
        }
    }
    foreach ($rel in 'shanjie-host.exe', 'shanjie-settings.exe', 'shanjie-maintain.exe') {
        if (-not $files.ContainsKey($rel)) { continue }
        $icoBytes = [ShanjieResourceReader]::ReadResource($files[$rel], 1, 14)
        if (-not $icoBytes -or $icoBytes.Length -lt 6) {
            Fail 'Binaries' "$rel has no embedded RT_GROUP_ICON ID 1"
        } else {
            $icoRes = [BitConverter]::ToUInt16($icoBytes, 0)
            $icoType = [BitConverter]::ToUInt16($icoBytes, 2)
            $icoCount = [BitConverter]::ToUInt16($icoBytes, 4)
            Write-Host "  $rel RT_GROUP_ICON(1): count=$icoCount bytes=$($icoBytes.Length)"
            if ($icoRes -ne 0 -or $icoType -ne 1 -or $icoCount -ne 8 -or $icoBytes.Length -ne (6 + $icoCount * 14)) {
                Fail 'Binaries' "$rel RT_GROUP_ICON(1) invalid: reserved=$icoRes type=$icoType count=$icoCount len=$($icoBytes.Length)"
            }
        }
    }
}

# installer-ca.dll: the only DLL in the Binary table; its static imports in the list; no delay-load; the four exports.
Section 'Binary table and installer-ca.dll'
$allowedImports = @('msi.dll', 'kernel32.dll', 'user32.dll', 'advapi32.dll', 'imm32.dll', 'ntdll.dll')
$caPath = $null
foreach ($b in Nodes '//w:Binary') {
    $id = Attr $b 'Id'
    $path = Extracted $b
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Leaf)) { Fail 'Binary' "$id was not extracted"; continue }
    $head = [byte[]]::new(2)
    $fs = [IO.File]::OpenRead($path); try { $null = $fs.Read($head, 0, 2) } finally { $fs.Dispose() }
    $pe = $head[0] -eq 0x4D -and $head[1] -eq 0x5A
    Write-Host "$id  PE=$pe  $path"
    if ($pe -and $id -cne 'InstallerCa') { Fail 'Binary' "$id is a program (MZ); the only custom action DLL may be InstallerCa" }
    if ($id -ceq 'InstallerCa') { $caPath = $path }
}
# The two dialog bitmaps are ours (shanjie.wxs WixVariable WixUIBannerBmp / WixUIDialogBmp), not WiX's: the Binary rows hold the repository's files byte for byte.
foreach ($pair in @(@('WixUI_Bmp_Banner', 'banner.bmp'), @('WixUI_Bmp_Dialog', 'dialog.bmp'))) {
    $bin = @(Nodes "//w:Binary[@Id='$($pair[0])']")
    $want = Join-Path $Repo "windows\installer\assets\$($pair[1])"
    if ($bin.Count -ne 1) { Fail 'Binary' "expected 1 Binary $($pair[0]), found $($bin.Count)"; continue }
    $path = Extracted $bin[0]
    if (-not $path -or -not (Test-Path -LiteralPath $path -PathType Leaf)) { Fail 'Binary' "$($pair[0]) was not extracted"; continue }
    $gotHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash
    $wantHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $want).Hash
    Write-Host "$($pair[0])  $gotHash  (windows/installer/assets/$($pair[1]) $wantHash)"
    if ($gotHash -cne $wantHash) { Fail 'Binary' "$($pair[0]) is not windows/installer/assets/$($pair[1]) (SHA-256 $gotHash, expected $wantHash)" }
}
if (-not $caPath) { Fail 'Binary' 'no InstallerCa' }
else {
    $caHeaders = Invoke-Dumpbin '/headers' $caPath
    Check-PeMachine 'Binary/InstallerCa' $caHeaders
    $deps = Invoke-Dumpbin '/dependents' $caPath
    $deps | ForEach-Object { Write-Host "  $_" }
    $dlls = @($deps | Where-Object { $_ -match '(?i)^\s+\S+\.dll$' } | ForEach-Object { $_.Trim().ToLowerInvariant() })
    if ($dlls.Count -eq 0) { Fail 'Binary' 'installer-ca.dll: no import list read' }
    foreach ($d in $dlls) { if ($allowedImports -notcontains $d -and $d -notmatch '^api-ms-win-') { Fail 'Binary' "installer-ca.dll imports $d, which is not in the list" } }
    if ($deps -match '(?i)delay load') { Fail 'Binary' 'installer-ca.dll has delay-loaded imports' }
    $caImports = Invoke-Dumpbin '/imports' $caPath
    if ($caImports -match '(?i)delay load') { Fail 'Binary' 'installer-ca.dll has delay-loaded imports' }
    Check-NetworkDlls 'Binary' 'installer-ca.dll' $deps $caImports $false
    $exports = Invoke-Dumpbin '/exports' $caPath
    foreach ($e in 'AskKeep', 'KillHost', 'DeleteSettings', 'DeleteMemory') { if (-not ($exports -match "\s$e(\s|$)")) { Fail 'Binary' "installer-ca.dll does not export $e" } }
    if ($exports -match '\sSjMarkTiming(\s|$)') { Fail 'Binary' 'installer-ca.dll exports SjMarkTiming (a timing build)' }
    if ($exports -match '\sSjMarkUpdateTest(\s|$)') { Fail 'Binary' 'installer-ca.dll exports SjMarkUpdateTest (an update-test build)' }
    if ($exports -match '\sSjMarkTestFail(\s|$)') { Fail 'Binary' 'installer-ca.dll exports SjMarkTestFail (a test-fail build)' }
    Check-PeVersionInfo 'Binary' 'installer-ca.dll' $caPath $msiProductName $msiVersion
}
foreach ($ca in Nodes '//w:CustomAction[@BinaryKey]') {
    if ((Attr $ca 'BinaryKey') -cne 'InstallerCa') { Fail "CustomAction $(Attr $ca 'Id')" "runs from Binary $(Attr $ca 'BinaryKey')" }
}

# ---- custom actions: exactly these rows ----
# Attributes with their default value are dropped on both sides before comparing (dark may or may not write a default).
$defaults = @{ Execute = 'immediate'; Return = 'check'; Impersonate = 'yes'; TerminalServerAware = 'no'; HideTarget = 'no' }
$regsvr = '"[System64Folder]regsvr32.exe"'
$expectedCa = [ordered]@{
    AskKeep            = @{ BinaryKey = 'InstallerCa'; DllEntry = 'AskKeep' }
    SetKEEPSETTINGS    = @{ Property = 'KEEPSETTINGS'; Value = '1' }
    SetKEEPMEMORY      = @{ Property = 'KEEPMEMORY'; Value = '1' }
    UnregisterRollback = @{ Directory = $installId; ExeCommand = "$regsvr /s `"[#FTipDll]`""; Execute = 'rollback'; Impersonate = 'no'; Return = 'ignore' }
    Unregister         = @{ Directory = $installId; ExeCommand = "$regsvr /s /u `"[#FTipDll]`""; Execute = 'deferred'; Impersonate = 'no'; Return = 'ignore' }
    SetKillHost        = @{ Property = 'KillHost'; Value = '[#FHost]' }
    KillHost           = @{ BinaryKey = 'InstallerCa'; DllEntry = 'KillHost'; Execute = 'deferred'; Impersonate = 'no'; Return = 'ignore' }
    RegisterRollback   = @{ Directory = $installId; ExeCommand = "$regsvr /s /u `"[#FTipDll]`""; Execute = 'rollback'; Impersonate = 'no'; Return = 'ignore' }
    Register           = @{ Directory = $installId; ExeCommand = "$regsvr /s `"[#FTipDll]`""; Execute = 'deferred'; Impersonate = 'no'; Return = 'check' }
    DeleteSettings     = @{ BinaryKey = 'InstallerCa'; DllEntry = 'DeleteSettings'; Execute = 'deferred'; Impersonate = 'yes'; TerminalServerAware = 'yes'; Return = 'ignore' }
    DeleteMemory       = @{ BinaryKey = 'InstallerCa'; DllEntry = 'DeleteMemory'; Execute = 'deferred'; Impersonate = 'yes'; TerminalServerAware = 'yes'; Return = 'ignore' }
    StartHost          = @{ Directory = $installId; ExeCommand = '"[#FHost]" --resident --logon'; Return = 'asyncNoWait' }
}
function Normalised([hashtable]$h) {
    $o = @{}
    foreach ($k in $h.Keys) { if (-not ($defaults.ContainsKey($k) -and $defaults[$k] -ceq $h[$k])) { $o[$k] = $h[$k] } }
    $o
}
$actual = @{}
foreach ($ca in Nodes '//w:CustomAction') {
    $h = @{}
    foreach ($a in $ca.Attributes) { if ($a.Name -ne 'Id') { $h[$a.Name] = $a.Value } }
    $actual[(Attr $ca 'Id')] = Normalised $h
}
foreach ($id in $expectedCa.Keys) {
    if (-not $actual.ContainsKey($id)) { Fail "CustomAction $id" 'missing'; continue }
    $want = Normalised $expectedCa[$id]
    $got = $actual[$id]
    foreach ($k in @($want.Keys) + @($got.Keys) | Sort-Object -Unique) {
        $wv = if ($want.ContainsKey($k)) { $want[$k] } else { "(default $($defaults[$k]))" }
        $gv = if ($got.ContainsKey($k)) { $got[$k] } else { "(default $($defaults[$k]))" }
        if ($wv -cne $gv) { Fail "CustomAction $id" "$k is $gv, expected $wv" }
    }
}
foreach ($id in $actual.Keys) { if (-not $expectedCa.Contains($id)) { Fail "CustomAction $id" 'not in the table (unexpected custom action)' } }

# ---- sequences ----
function Entries([string]$Seq) {
    foreach ($n in Nodes "//w:$Seq/*") {
        $name = switch ($n.LocalName) { 'Custom' { Attr $n 'Action' } 'Show' { Attr $n 'Dialog' } default { $n.LocalName } }
        [pscustomobject]@{ Name = $name; Custom = ($n.LocalName -eq 'Custom'); Sequence = (Attr $n 'Sequence'); Condition = $n.InnerText.Trim() }
    }
}
foreach ($seq in 'InstallUISequence', 'AdminExecuteSequence', 'AdminUISequence', 'AdvertiseExecuteSequence') {
    foreach ($e in @(Entries $seq | Where-Object Custom)) { Fail $seq "has the custom action $($e.Name); custom actions are only in InstallExecuteSequence (and StartHost on the exit dialog)" }
}
$exec = @(Entries 'InstallExecuteSequence')
foreach ($e in $exec) { if (-not $e.Sequence) { Fail 'InstallExecuteSequence' "$($e.Name) has no sequence number" } }
$exec = @($exec | Where-Object Sequence | Sort-Object { [int]$_.Sequence })
$expectedConditions = [ordered]@{
    AskKeep            = 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND (UILevel=3 OR UILevel=4) AND KEEPSETTINGS="" AND KEEPMEMORY=""'
    SetKEEPSETTINGS    = 'KEEPSETTINGS<>"0"'
    SetKEEPMEMORY      = 'KEEPMEMORY<>"0"'
    UnregisterRollback = 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE'
    Unregister         = 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE'
    SetKillHost        = 'REMOVE="ALL" OR REINSTALL<>""'
    KillHost           = 'REMOVE="ALL" OR REINSTALL<>""'
    RegisterRollback   = 'NOT Installed AND NOT WIX_UPGRADE_DETECTED'
    Register           = 'NOT REMOVE="ALL"'
    DeleteSettings     = 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND KEEPSETTINGS="0"'
    DeleteMemory       = 'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE AND KEEPMEMORY="0"'
}
$customs = @($exec | Where-Object Custom)
foreach ($id in $expectedConditions.Keys) {
    $rows = @($customs | Where-Object Name -ceq $id)
    if ($rows.Count -ne 1) { Fail "InstallExecuteSequence $id" "scheduled $($rows.Count) times, expected once"; continue }
    if ($rows[0].Condition -cne $expectedConditions[$id]) { Fail "InstallExecuteSequence $id" "condition is '$($rows[0].Condition)', expected '$($expectedConditions[$id])'" }
}
foreach ($c in $customs) { if (-not $expectedConditions.Contains($c.Name)) { Fail "InstallExecuteSequence $($c.Name)" 'not in the table (unexpected scheduled action)' } }
# Positions: each chain is consecutive in the sequence.
$order = @($exec | ForEach-Object Name)
foreach ($chain in @(
        @('InstallValidate', 'AskKeep', 'SetKEEPSETTINGS', 'SetKEEPMEMORY'),
        @('UnregisterRollback', 'Unregister', 'SetKillHost', 'KillHost', 'RemoveFiles'),
        @('InstallFiles', 'RegisterRollback', 'Register'),
        @('DeleteSettings', 'DeleteMemory', 'InstallFinalize'))) {
    $i = [array]::IndexOf($order, $chain[0])
    for ($k = 1; $k -lt $chain.Count; $k++) {
        $j = [array]::IndexOf($order, $chain[$k])
        if ($i -lt 0 -or $j -ne $i + $k) { Fail "InstallExecuteSequence $($chain[$k])" "not right after $($chain[$k - 1]) (expected the run $($chain -join ' > '))" }
    }
}

# ---- the one action a dialog starts ----
$doActions = @(Nodes '//w:Publish[@Event="DoAction"]')
foreach ($p in $doActions) {
    $dialog = Attr $p 'Dialog'; if (-not $dialog -and $p.ParentNode.ParentNode.LocalName -eq 'Dialog') { $dialog = Attr $p.ParentNode.ParentNode 'Id' }
    $control = Attr $p 'Control'; if (-not $control -and $p.ParentNode.LocalName -eq 'Control') { $control = Attr $p.ParentNode 'Id' }
    $where = "$dialog/$control DoAction $(Attr $p 'Value') condition '$($p.InnerText.Trim())'"
    Write-Host "DoAction: $where"
    if ($dialog -cne 'ExitDialog' -or $control -cne 'Finish' -or (Attr $p 'Value') -cne 'StartHost') { Fail 'DoAction' "unexpected: $where" }
    elseif ($p.InnerText.Trim() -cne 'NOT Installed') { Fail 'DoAction' "ExitDialog/Finish StartHost has condition '$($p.InnerText.Trim())', expected 'NOT Installed'" }
}
if ($doActions.Count -ne 1) { Fail 'DoAction' "$($doActions.Count) DoAction events, expected exactly one (ExitDialog/Finish StartHost)" }

# ---- dialogs ----
$dialogIds = @(Nodes '//w:Dialog' | ForEach-Object { Attr $_ 'Id' })
foreach ($d in 'LicenseAgreementDlg', 'WelcomeEulaDlg', 'InstallDirDlg', 'BrowseDlg', 'InvalidDirDlg', 'CustomizeDlg', 'SetupTypeDlg', 'FeaturesDlg', 'MsiRMFilesInUse', 'MaintenanceTypeDlg') {
    if ($dialogIds -ccontains $d) { Fail 'Dialogs' "has $d" }
}
if ($dialogIds -cnotcontains 'FilesInUse') { Fail 'Dialogs' 'has no FilesInUse (the full UI shows error 2803 without it)' }
foreach ($c in Nodes '//w:Control') {
    if (@('SelectionTree', 'DirectoryCombo', 'DirectoryList', 'PathEdit', 'ScrollableText') -contains (Attr $c 'Type')) {
        Fail 'Dialogs' "control $(Attr $c.ParentNode 'Id')/$(Attr $c 'Id') is a $(Attr $c 'Type') (feature tree, folder browsing or licence text)"
    }
}
# The exit page's sentence: shown by WiX's OptionalText control only when NOT Installed (the whole condition, as shanjie.wxs gets it from WiX).
$finishText = '善解輸入法已經裝好。已經開著的 App 切一次輸入法就能用。'
$optional = @(Nodes "//w:Dialog[@Id='ExitDialog']/w:Control[@Id='OptionalText']")
if ($optional.Count -ne 1) { Fail 'Dialogs' 'ExitDialog has no OptionalText control' }
elseif (-not (@(Nodes "w:Condition[@Action='show']" $optional[0]) | Where-Object { $_.InnerText.Trim() -ceq 'WIXUI_EXITDIALOGOPTIONALTEXT AND NOT Installed' })) { Fail 'Dialogs' 'ExitDialog/OptionalText is not shown only when NOT Installed' }

# ---- components: closed-world scope and KeyPath audit (no overlap with [Registry] on CRun or [Shortcut] on CSettings) ----
Section 'Component'
$installSubtree = @('InstallDir', 'DataDir', 'LexiconDir', 'PacksDir', 'LmDir', 'LicensesDir') + @($winuiDirIds)
$allComponents = @(Nodes '//w:Component')
foreach ($c in $allComponents) {
    $cid = Attr $c 'Id'
    $ancDirs = [Collections.Generic.List[string]]::new()
    for ($p = $c.ParentNode; $p -is [Xml.XmlElement]; $p = $p.ParentNode) {
        if ($p.LocalName -eq 'Directory') { $ancDirs.Add((Attr $p 'Id')) }
    }
    $inInstallSubtree = $false
    if ($ancDirs.Count -gt 0) {
        if ($installId -and ($ancDirs -ccontains $installId)) { $inInstallSubtree = $true }
    } else {
        $dirAttr = Attr $c 'Directory'
        if ($dirAttr -and ($installSubtree -ccontains $dirAttr)) { $inInstallSubtree = $true }
    }
    if (-not $inInstallSubtree) {
        Fail 'Component' "Component '$cid' is outside the InstallDir subtree"
    }
    if ((Attr $c 'Win64') -cne 'yes') {
        Fail 'Component' "Component '$cid' has Win64='$(Attr $c 'Win64')', expected explicit 'yes'"
    }
    if ((Attr $c 'KeyPath') -ceq 'yes') {
        Fail 'Component' "Component '$cid' must not set KeyPath='yes' on Component"
    }
    if (@('CRun', 'CArp') -cnotcontains $cid) {
        $regNodes = @(Nodes './/w:RegistryValue|.//w:RegistryKey' $c)
        if ($regNodes.Count -gt 0) {
            Fail 'Component' "Component '$cid' has $($regNodes.Count) registry element(s) (only CRun/CArp may)"
        }
    }
    if ($cid -cne 'CSettings') {
        $scNodes = @(Nodes './/w:Shortcut' $c)
        if ($scNodes.Count -gt 0) {
            Fail 'Component' "Component '$cid' has $($scNodes.Count) Shortcut element(s) (only CSettings may)"
        }
    }
    $compFiles = @(Nodes 'w:File' $c)
    if (@('CRun', 'CArp') -ccontains $cid) {
        if ($compFiles.Count -ne 0) {
            Fail 'Component' "$cid has $($compFiles.Count) File element(s), expected 0"
        }
    } else {
        $kpFiles = @($compFiles | Where-Object { (Attr $_ 'KeyPath') -ceq 'yes' })
        if ($compFiles.Count -ne 1 -or $kpFiles.Count -ne 1) {
            Fail 'Component' "Component '$cid' has $($compFiles.Count) File(s) ($($kpFiles.Count) with KeyPath='yes'), expected 1 File with KeyPath='yes'"
        }
    }
}
Write-Host "Checked $($allComponents.Count) Component element(s)"

# ---- shortcut: exact 1 per-machine non-advertised Start Menu shortcut under CSettings ----
Section 'Shortcut'
$shortcuts = @(Nodes '//w:Shortcut')
$shortcuts | ForEach-Object { Write-Host $_.OuterXml }
if ($shortcuts.Count -ne 1) {
    Fail 'Shortcut' "expected 1 Shortcut element, found $($shortcuts.Count)"
} else {
    $sc = $shortcuts[0]
    $p = $sc.ParentNode
    $parentOk = ($p.LocalName -eq 'Component' -and (Attr $p 'Id') -ceq 'CSettings') -or
                ($p.LocalName -eq 'File' -and (Attr $p 'Id') -ceq 'FSettings' -and $p.ParentNode.LocalName -eq 'Component' -and (Attr $p.ParentNode 'Id') -ceq 'CSettings')
    if (-not $parentOk) {
        Fail 'Shortcut' "Shortcut parent is $($p.LocalName)[@Id='$(Attr $p 'Id')'], expected Component[@Id='CSettings'] or File[@Id='FSettings'] inside CSettings"
    }
    $allowedShortcutAttrs = @('Id', 'Directory', 'Name', 'ShortName', 'Target', 'WorkingDirectory', 'Advertise')
    foreach ($a in $sc.Attributes) {
        if ($allowedShortcutAttrs -cnotcontains $a.Name) {
            Fail 'Shortcut' "unexpected attribute '$($a.Name)'='$($a.Value)' on Shortcut"
        }
    }
    if ((Attr $sc 'Id') -cne 'StartMenuSettings') { Fail 'Shortcut' "Id is '$(Attr $sc 'Id')', expected 'StartMenuSettings'" }
    if ((Attr $sc 'Directory') -cne 'ProgramMenuFolder') { Fail 'Shortcut' "Directory is '$(Attr $sc 'Directory')', expected 'ProgramMenuFolder'" }
    if ((Attr $sc 'Name') -cne '善解輸入法設定') { Fail 'Shortcut' "Name is '$(Attr $sc 'Name')', expected '善解輸入法設定'" }
    $sn = Attr $sc 'ShortName'
    if ($null -ne $sn -and $sn -cnotmatch '^[A-Za-z0-9_~-]{1,8}(\.[A-Za-z0-9_~-]{1,3})?$') {
        Fail 'Shortcut' "ShortName '$sn' does not match 8.3 pattern"
    }
    if ((Attr $sc 'Target') -cne '[#FSettings]') { Fail 'Shortcut' "Target is '$(Attr $sc 'Target')', expected '[#FSettings]'" }
    if (-not $installId -or (Attr $sc 'WorkingDirectory') -cne $installId) { Fail 'Shortcut' "WorkingDirectory is '$(Attr $sc 'WorkingDirectory')', expected '$installId'" }
    $adv = Attr $sc 'Advertise'
    if ($null -ne $adv -and $adv -cne 'no') { Fail 'Shortcut' "Advertise is '$adv', expected absent or 'no'" }
}

# ---- no COM classes, file associations, self-registration, or other forbidden tables; no files or folders made or removed outside the install ----
foreach ($t in 'Class', 'Extension', 'RemoveFile', 'RemoveFolder', 'CreateFolder',
               'CopyFile', 'IniFile', 'RemoveIniFile', 'Environment', 'ServiceInstall', 'ServiceControl',
               'LockPermission', 'Permission', 'ShortcutProperty', 'Icon', 'ProgId', 'MIME', 'Verb',
               'TypeLib', 'AppId', 'PublishComponent', 'ReserveCost', 'Registry') {
    $n = @(Nodes "//w:$t")
    if ($n.Count -gt 0) { Fail $t "$($n.Count) $t element(s): $($n[0].OuterXml)" }
}

# ---- registry: the Run value + the 8 64-bit ARP rows (WIN-W11 S4) ----
$arpKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Shanjie'
$expectedReg = [ordered]@{
    "HKLM|Software\Microsoft\Windows\CurrentVersion\Run|Shanjie" = @{ Type = 'string'; Value = "`"[$installId]shanjie-host.exe`" --resident --logon" }
    "HKLM|$arpKey|DisplayName"                                   = @{ Type = 'string'; Value = '善解輸入法' }
    "HKLM|$arpKey|DisplayVersion"                                = @{ Type = 'string'; Value = $msiVersion }
    "HKLM|$arpKey|Publisher"                                     = @{ Type = 'string'; Value = '善解輸入法' }
    "HKLM|$arpKey|UninstallString"                               = @{ Type = 'string'; Value = "`"[$installId]shanjie-maintain.exe`" --uninstall" }
    "HKLM|$arpKey|ModifyPath"                                    = @{ Type = 'string'; Value = "`"[$installId]shanjie-maintain.exe`" --modify" }
    "HKLM|$arpKey|QuietUninstallString"                          = @{ Type = 'string'; Value = "`"[$installId]shanjie-maintain.exe`" --uninstall --quiet" }
    "HKLM|$arpKey|NoRepair"                                      = @{ Type = 'integer'; Value = '0' }
    "HKLM|$arpKey|NoModify"                                      = @{ Type = 'integer'; Value = '0' }
}
$seenReg = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$values = @(Nodes '//w:RegistryValue')
foreach ($v in $values) {
    $root = Attr $v 'Root'; $key = Attr $v 'Key'
    if ($v.ParentNode.LocalName -eq 'RegistryKey') {
        if (-not $root) { $root = Attr $v.ParentNode 'Root' }
        $pk = Attr $v.ParentNode 'Key'; if ($pk) { $key = if ($key) { "$pk\$key" } else { $pk } }
    }
    $name = Attr $v 'Name'
    $type = Attr $v 'Type'
    $val = Attr $v 'Value'
    $desc = "Root=$root Key=$key Name=$name Type=$type Value=$val"
    $idKey = "$root|$key|$name"
    if (-not $expectedReg.Contains($idKey)) {
        Fail 'Registry' "unexpected row: $desc"
        continue
    }
    if (-not $seenReg.Add($idKey)) {
        Fail 'Registry' "duplicate row: $desc"
        continue
    }
    $want = $expectedReg[$idKey]
    if ($type -cne $want.Type -or $val -cne $want.Value) {
        Fail 'Registry' "row mismatch ($desc), expected Type=$($want.Type) Value=$($want.Value)"
    }
    if ($key -ceq $arpKey) {
        # Ensure ARP rows live in a 64-bit component (never Win64="no").
        $comp = $v.ParentNode
        while ($null -ne $comp -and $comp.LocalName -ne 'Component') { $comp = $comp.ParentNode }
        if ($null -eq $comp -or (Attr $comp 'Win64') -ceq 'no') {
            Fail 'Registry' "ARP row $name is not in a 64-bit Component"
        }
    }
}
foreach ($k in $expectedReg.Keys) {
    if (-not $seenReg.Contains($k)) { Fail 'Registry' "missing expected registry row: $k" }
}
foreach ($t in 'RemoveRegistryKey', 'RemoveRegistryValue') { foreach ($n in Nodes "//w:$t") { Fail 'Registry' "unexpected $t`: $($n.OuterXml)" } }
foreach ($k in Nodes '//w:RegistryKey') { if (@(Nodes 'w:RegistryValue' $k).Count -eq 0) { Fail 'Registry' "a key row with no value: $($k.OuterXml)" } }

# ---- properties ----
function PropertyValue([string]$Id) {
    $n = @(Nodes "//w:Property[@Id='$Id']")
    if ($n.Count -eq 0) { return $null }
    $v = Attr $n[0] 'Value'
    if ($null -eq $v -and $n[0].InnerText) { $v = $n[0].InnerText }
    $v
}
$allUsersNodes = @(Nodes "//w:Property[@Id='ALLUSERS']")
if ($allUsersNodes.Count -ne 1 -or (PropertyValue 'ALLUSERS') -cne '1') { Fail 'Property' "ALLUSERS is '$(PropertyValue 'ALLUSERS')' (count=$($allUsersNodes.Count)), expected exactly '1'" }
if (@(Nodes "//w:Property[@Id='MSIINSTALLPERUSER']").Count -gt 0) { Fail 'Property' 'MSIINSTALLPERUSER property must not be defined' }
if ((PropertyValue 'MSIRESTARTMANAGERCONTROL') -cne 'Disable') { Fail 'Property' 'MSIRESTARTMANAGERCONTROL is not Disable' }
if ((PropertyValue 'REBOOT') -cne 'ReallySuppress') { Fail 'Property' 'REBOOT is not ReallySuppress' }
if ((PropertyValue 'ARPSYSTEMCOMPONENT') -cne '1') { Fail 'Property' 'ARPSYSTEMCOMPONENT is not 1' }
foreach ($p in 'KEEPSETTINGS', 'KEEPMEMORY') { $v = PropertyValue $p; if ($v) { Fail 'Property' "$p has a value ($v): it must stay undefined unless given" } }
if ((PropertyValue 'WIXUI_EXITDIALOGOPTIONALTEXT') -cne $finishText) { Fail 'Property' "WIXUI_EXITDIALOGOPTIONALTEXT is not the exit page's sentence" }
$secure = [Collections.Generic.HashSet[string]]::new()
foreach ($n in Nodes '//w:Property[@Secure="yes"]') { $null = $secure.Add((Attr $n 'Id')) }
$scp = PropertyValue 'SecureCustomProperties'
if ($scp) { foreach ($s in $scp -split ';') { if ($s) { $null = $secure.Add($s) } } }
$upgradeProps = @(Nodes '//w:UpgradeVersion' | ForEach-Object { Attr $_ 'Property' } | Where-Object { $_ })
$forbiddenSecure = @('ALLUSERS', 'MSIINSTALLPERUSER', 'ProgramMenuFolder', 'InstallDir')
# MajorUpgrade's two action properties; the first CI run's decompiled source showed them as secure properties and no UpgradeVersion element
$allowedSecure = @(@('KEEPSETTINGS', 'KEEPMEMORY', 'WIX_UPGRADE_DETECTED', 'WIX_DOWNGRADE_DETECTED') + $upgradeProps | Where-Object { $forbiddenSecure -cnotcontains $_ })
Write-Host "Secure: $(@($secure) -join ';')  (upgrade properties: $($upgradeProps -join ';'))"
foreach ($s in $secure) {
    if ($forbiddenSecure -ccontains $s -or $allowedSecure -cnotcontains $s) {
        Fail 'Property' "$s is secure (only the two KEEP properties and the upgrade properties may be)"
    }
}
foreach ($s in 'KEEPSETTINGS', 'KEEPMEMORY') { if (-not $secure.Contains($s)) { Fail 'Property' "$s is not secure" } }

# ---- launch condition: strict per-machine install (blocks ALLUSERS="" / ALLUSERS=2 / MSIINSTALLPERUSER=1) ----
$lc = @(Nodes '/w:Wix/w:Product/w:Condition' | Where-Object { $_.InnerText.Trim() -ceq 'Installed OR (ALLUSERS="1" AND MSIINSTALLPERUSER<>1)' })
if ($lc.Count -ne 1) { Fail 'LaunchCondition' "no launch condition 'Installed OR (ALLUSERS=`"1`" AND MSIINSTALLPERUSER<>1)'" }

Write-Host ''
if ($script:failures.Count -gt 0) {
    Write-Host "check-msi: $($script:failures.Count) failure(s) in $Msi"
    exit 1
}
Write-Host "check-msi: $Msi matches the contract"
