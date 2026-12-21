<#
  Restores your personal solo GTA VI saves from <runtime>\save-backups\ and disables story-coop.dll.
  Supports: LarpCity, larp-more-better, VODKA, Nerr, and Bandaid.
#>
$ErrorActionPreference = 'Stop'

function Save-Previous($From, $Backups) {
    New-Item -ItemType Directory -Path $Backups -Force | Out-Null
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $n = 0
    do { $dst = Join-Path $Backups ("previous-{0}-{1:00}" -f $stamp, $n); $n++ } while (Test-Path -LiteralPath $dst)
    try { [IO.Directory]::Move($From, $dst) }
    catch { Copy-Item -LiteralPath $From $dst -Recurse -Force; Remove-Item -LiteralPath $From -Recurse -Force }
    Get-ChildItem -LiteralPath $Backups -Directory -Filter 'previous-*' | Sort-Object Name | Select-Object -SkipLast 5 |
        Remove-Item -Recurse -Force
}

function Move-SaveIntoPlace($Incoming, $UserSave, $Backups) {
    $aside = Join-Path (Split-Path -Parent $UserSave) '.story-coop-previous'
    if (Test-Path -LiteralPath $aside) { Save-Previous $aside $Backups }
    $had = Test-Path -LiteralPath $UserSave
    if ($had) {
        try { [IO.Directory]::Move($UserSave, $aside) }
        catch { throw "Close the game first: the save folder is in use. Nothing was changed. ($($_.Exception.Message))" }
    }
    try { [IO.Directory]::Move($Incoming, $UserSave) }
    catch { if ($had) { [IO.Directory]::Move($aside, $UserSave) }; throw }
    if ($had) {
        try { Save-Previous $aside $Backups } catch { Write-Host "      (The replaced save stays at $aside.)" -ForegroundColor DarkYellow }
    }
}

function Read-IniKey($Root, $Key) {
    $ini = Join-Path $Root 'options.ini'
    if (-not (Test-Path -LiteralPath $ini)) { return $null }
    foreach ($line in (Get-Content -LiteralPath $ini -ErrorAction SilentlyContinue)) {
        $clean = ($line -split '[;#]', 2)[0].Trim()
        if ([string]::IsNullOrWhiteSpace($clean)) { continue }
        $idx = $clean.IndexOf('=')
        if ($idx -lt 1) { continue }
        $k = $clean.Substring(0, $idx).Trim()
        $v = $clean.Substring($idx + 1).Trim().Trim('"').Trim()
        if ($k -ieq $Key -and -not [string]::IsNullOrWhiteSpace($v)) { return $v }
    }
    return $null
}

function Resolve-MaybeRel($Base, $Val) {
    if ([string]::IsNullOrWhiteSpace($Val)) { return $null }
    if ([IO.Path]::IsPathRooted($Val)) { return $Val }
    return (Join-Path $Base $Val)
}

function Read-PathFile($FilePath) {
    if (-not (Test-Path -LiteralPath $FilePath)) { return $null }
    $line = (Get-Content -LiteralPath $FilePath -ErrorAction SilentlyContinue | Select-Object -First 1)
    if ([string]::IsNullOrWhiteSpace($line)) { return $null }
    return $line.TrimStart([char]0xFEFF).Trim().Trim('"').TrimEnd('\', '/')
}

function Resolve-DataAndMods($Root) {
    if (Test-Path -LiteralPath (Join-Path $Root 'vodka.exe')) {
        $dd = $null; $md = $null
        foreach ($cfgFile in @((Join-Path $Root 'launcher-config.json'), (Join-Path $env:APPDATA 'app.skuza.vodka\launcher-config.json'))) {
            if (Test-Path -LiteralPath $cfgFile) {
                try {
                    $j = Get-Content -LiteralPath $cfgFile -Raw | ConvertFrom-Json
                    $p = if ($null -ne $j.paths) { $j.paths } else { $j }
                    foreach ($k in @('data_dir','dataDir')) { if (-not $dd -and $p.$k) { $dd = Resolve-MaybeRel $Root "$($p.$k)" } }
                    foreach ($k in @('mods_dir','modsDir')) { if (-not $md -and $p.$k) { $md = Resolve-MaybeRel $Root "$($p.$k)" } }
                    break
                } catch {}
            }
        }
        if (-not $dd) { $dd = Join-Path $Root 'data' }
        if (-not $md) { $md = Join-Path $Root 'mods' }
        return @{ DataDir=$dd; ModsDir=$md }
    }
    if (Test-Path -LiteralPath (Join-Path $Root 'runtime\bin\larp.exe')) {
        $rt = Join-Path $Root 'runtime'
        $dd = Read-PathFile (Join-Path $rt 'data-dir.txt'); if (-not $dd) { $dd = Join-Path $rt 'data' }
        return @{ DataDir=$dd; ModsDir=(Join-Path $rt 'mods') }
    }
    if ((Test-Path -LiteralPath (Join-Path $Root 'bin\bandaid.exe')) -or (Test-Path -LiteralPath (Join-Path $Root 'bandaid.exe')) -or (Test-Path -LiteralPath (Join-Path $Root 'target\release\bandaid.exe'))) {
        $iniDd = Read-IniKey $Root 'data_dir'
        $dd = if ($iniDd -and $iniDd -ine 'default') { Resolve-MaybeRel $Root $iniDd } else { Join-Path $env:LOCALAPPDATA 'larp\data' }
        return @{ DataDir=$dd; ModsDir=(Join-Path $Root 'mods') }
    }
    $iniDd = Read-IniKey $Root 'data_dir'
    $dd = if ($iniDd -and $iniDd -ine 'default') { Resolve-MaybeRel $Root $iniDd } else { Join-Path $Root 'data' }
    return @{ DataDir=$dd; ModsDir=(Join-Path $Root 'mods') }
}

$defaultLarp = if (Test-Path 'H:\Downloads\Larp\bin\larp.exe') { 'H:\Downloads\Larp' } else { '' }
$larp = Read-Host "Runtime folder (LarpCity / larp-more-better / VODKA / Nerr / Bandaid) [$defaultLarp]"
if ([string]::IsNullOrWhiteSpace($larp)) { $larp = $defaultLarp }

$larp = (Resolve-Path -LiteralPath $larp).Path
$Backups = Join-Path $larp 'save-backups'
$LatestPtr = Join-Path $Backups 'LATEST-PERSONAL.txt'
if (-not (Test-Path $LatestPtr)) {
    throw "No personal save backup found at $LatestPtr."
}
$bakDir = (Get-Content $LatestPtr -Raw).Trim()
$bakUser = Join-Path $bakDir '0009000000000001'
if (-not (Test-Path $bakUser)) {
    throw "Backup folder missing: $bakUser"
}

$paths = Resolve-DataAndMods $larp
$SavesRoot = Join-Path $paths.DataDir '7952987A\saves'
$UserSave  = Join-Path $SavesRoot '0009000000000001'
$Incoming = Join-Path $SavesRoot '.story-coop-incoming'
New-Item -ItemType Directory -Path $SavesRoot -Force | Out-Null
if (Test-Path -LiteralPath $Incoming) { Remove-Item -LiteralPath $Incoming -Recurse -Force }
Copy-Item $bakUser $Incoming -Recurse -Force
Move-SaveIntoPlace $Incoming $UserSave $Backups
Remove-Item (Join-Path $SavesRoot '.story-coop-active') -Force -ErrorAction SilentlyContinue

foreach ($dir in @($paths.ModsDir, (Join-Path $larp 'mods'), (Join-Path $larp 'bin\mods'), (Join-Path $larp 'runtime\bin\mods'))) {
    $dll = Join-Path $dir 'story-coop.dll'
    if (Test-Path $dll) {
        $off = Join-Path $larp 'mods-off'
        New-Item -ItemType Directory -Path $off -Force | Out-Null
        Move-Item $dll (Join-Path $off 'story-coop.dll') -Force
    }
}
Write-Host "Personal saves restored from $bakDir and story-coop.dll disabled." -ForegroundColor Green
