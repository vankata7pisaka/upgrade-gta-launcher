<#
  GTA VI Story Mode Co-op — HOST Launcher (CLI fallback)
  Supports: LarpCity, larp-more-better, VODKA, Nerr, and Bandaid.
  - Safely backs up your personal saves (never overwrites them permanently).
  - Loads your shared Story Co-op save, preserving your exact SettingsProfileSettings folder.
  - Starts the Story Co-op Server (UDP 7777 game sync + TCP 7778 shared save sync).
  - Installs story-coop.dll and launches the detected runtime as Story Host.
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

function Normalize-GameDir($Raw) {
    if ([string]::IsNullOrWhiteSpace($Raw)) { return $null }
    $p = $Raw.Trim().Trim('"').TrimEnd('\', '/')
    if ($p -match '(?i)\\game_scarlett_master\.exe$') { return (Split-Path -Parent $p) }
    return $p
}

function Read-PathFile($FilePath) {
    if (-not (Test-Path -LiteralPath $FilePath)) { return $null }
    $line = (Get-Content -LiteralPath $FilePath -ErrorAction SilentlyContinue | Select-Object -First 1)
    if ([string]::IsNullOrWhiteSpace($line)) { return $null }
    return $line.TrimStart([char]0xFEFF).Trim().Trim('"').TrimEnd('\', '/')
}

function Resolve-CoopRuntime($Root) {
    $Root = (Resolve-Path -LiteralPath $Root).Path
    # 1. VODKA
    if (Test-Path -LiteralPath (Join-Path $Root 'vodka.exe')) {
        $gd = $null; $dd = $null; $cd = $null; $md = $null
        foreach ($cfgFile in @((Join-Path $Root 'launcher-config.json'), (Join-Path $env:APPDATA 'app.skuza.vodka\launcher-config.json'))) {
            if (Test-Path -LiteralPath $cfgFile) {
                try {
                    $j = Get-Content -LiteralPath $cfgFile -Raw | ConvertFrom-Json
                    $p = if ($null -ne $j.paths) { $j.paths } else { $j }
                    foreach ($k in @('game_dir','gameDir'))   { if (-not $gd -and $p.$k) { $gd = Normalize-GameDir (Resolve-MaybeRel $Root "$($p.$k)") } }
                    foreach ($k in @('data_dir','dataDir'))   { if (-not $dd -and $p.$k) { $dd = Resolve-MaybeRel $Root "$($p.$k)" } }
                    foreach ($k in @('cache_dir','cacheDir')) { if (-not $cd -and $p.$k) { $cd = Resolve-MaybeRel $Root "$($p.$k)" } }
                    foreach ($k in @('mods_dir','modsDir'))   { if (-not $md -and $p.$k) { $md = Resolve-MaybeRel $Root "$($p.$k)" } }
                    break
                } catch {}
            }
        }
        if (-not $gd) { $gd = Normalize-GameDir (Read-PathFile (Join-Path $Root 'game-dir.txt')) }
        if (-not $dd) { $dd = Join-Path $Root 'data' }
        if (-not $cd) { $cd = Join-Path $Root 'cache' }
        if (-not $md) { $md = Join-Path $Root 'mods' }
        return @{ Kind='Vodka'; Label='VODKA'; Root=$Root; Exe=(Join-Path $Root 'vodka.exe'); ModsDir=$md; DataDir=$dd; CacheDir=$cd; GameDir=$gd }
    }
    # 2. Nerr
    if (Test-Path -LiteralPath (Join-Path $Root 'runtime\bin\larp.exe')) {
        $rt = Join-Path $Root 'runtime'
        $gd = Normalize-GameDir (Read-PathFile (Join-Path $rt 'game-dir.txt'))
        if (-not $gd) { $gd = Normalize-GameDir (Read-PathFile (Join-Path $Root 'game-dir.txt')) }
        $dd = Read-PathFile (Join-Path $rt 'data-dir.txt'); if (-not $dd) { $dd = Join-Path $rt 'data' }
        $cd = Read-PathFile (Join-Path $rt 'cache-dir.txt'); if (-not $cd) { $cd = Join-Path $rt 'cache' }
        return @{ Kind='Nerr'; Label='Nerr'; Root=$Root; Exe=(Join-Path $rt 'bin\larp.exe'); ModsDir=(Join-Path $rt 'mods'); DataDir=$dd; CacheDir=$cd; GameDir=$gd }
    }
    # 3. Bandaid
    foreach ($cand in @((Join-Path $Root 'bin\bandaid.exe'), (Join-Path $Root 'bandaid.exe'), (Join-Path $Root 'target\release\bandaid.exe'))) {
        if (Test-Path -LiteralPath $cand) {
            $iniDd = Read-IniKey $Root 'data_dir'
            $dd = if ($iniDd -and $iniDd -ine 'default') { Resolve-MaybeRel $Root $iniDd } else { Join-Path $env:LOCALAPPDATA 'larp\data' }
            $iniCd = Read-IniKey $Root 'cache_dir'
            $cd = if ($iniCd -and $iniCd -ine 'default') { Resolve-MaybeRel $Root $iniCd } else { Join-Path $env:LOCALAPPDATA 'larp\cache' }
            $gd = Normalize-GameDir (Read-PathFile (Join-Path $Root 'game-dir.txt'))
            return @{ Kind='Bandaid'; Label='Bandaid'; Root=$Root; Exe=$cand; ModsDir=(Join-Path $Root 'mods'); DataDir=$dd; CacheDir=$cd; GameDir=$gd }
        }
    }
    # 4. larp-more-better / LarpCity
    $exe = $null
    if (Test-Path -LiteralPath (Join-Path $Root 'bin\larp.exe')) { $exe = Join-Path $Root 'bin\larp.exe' }
    elseif (Test-Path -LiteralPath (Join-Path $Root 'bin\larp-znver5.exe')) { $exe = Join-Path $Root 'bin\larp-znver5.exe' }
    if (-not $exe) {
        throw "Could not find a supported runtime (LarpCity, larp-more-better, VODKA, Nerr, or Bandaid) inside '$Root'."
    }
    $isLmb = (Test-Path -LiteralPath (Join-Path $Root 'bin\larp-znver5.exe')) -or
             (Test-Path -LiteralPath (Join-Path $Root 'ps5-pro.cmd')) -or
             (Test-Path -LiteralPath (Join-Path $Root 'high-end-pc.cmd')) -or
             (Test-Path -LiteralPath (Join-Path $Root 'larp-launcher.exe'))
    $iniDd = Read-IniKey $Root 'data_dir'
    $dd = if ($iniDd -and $iniDd -ine 'default') { Resolve-MaybeRel $Root $iniDd } else { Join-Path $Root 'data' }
    $iniCd = Read-IniKey $Root 'cache_dir'
    $cd = if ($iniCd -and $iniCd -ine 'default') { Resolve-MaybeRel $Root $iniCd } else { Join-Path $Root 'cache' }
    $gd = Normalize-GameDir (Read-PathFile (Join-Path $Root 'game-dir.txt'))
    $kind = if ($isLmb) { 'LarpMoreBetter' } else { 'LarpCity' }
    $label = if ($isLmb) { 'larp-more-better' } else { 'LarpCity' }
    return @{ Kind=$kind; Label=$label; Root=$Root; Exe=$exe; ModsDir=(Join-Path $Root 'mods'); DataDir=$dd; CacheDir=$cd; GameDir=$gd }
}

function Start-CoopRuntime($Rt, $Console) {
    $kind = $Rt.Kind
    $root = $Rt.Root
    if ($kind -in @('LarpCity','LarpMoreBetter')) {
        $launchPs1 = Join-Path $root 'bin\launch.ps1'
        Push-Location $root
        try {
            if (Test-Path -LiteralPath $launchPs1) {
                if ($Console -eq 'series-s') { & $launchPs1 -SeriesS } else { & $launchPs1 }
                return
            }
            $cmdFile = Join-Path $root "$Console.cmd"
            if (Test-Path -LiteralPath $cmdFile) { & $cmdFile; return }
        } finally { Pop-Location }
    }

    if (-not $Rt.GameDir) { throw "$($Rt.Label) game folder is not configured (missing game-dir.txt / launcher-config.json)." }
    $title = Join-Path $Rt.GameDir 'game_scarlett_master.exe'
    New-Item -ItemType Directory -Path $Rt.DataDir -Force | Out-Null
    New-Item -ItemType Directory -Path $Rt.CacheDir -Force | Out-Null

    Get-ChildItem env:LARP_* -ErrorAction SilentlyContinue | Remove-Item
    $env:LARP_DATA_DIR  = $Rt.DataDir
    $env:LARP_CACHE_DIR = $Rt.CacheDir

    $args = @('run', $title, '--execute')
    if ($kind -eq 'Vodka') {
        $env:LARP_MODS_DIR = $Rt.ModsDir
        $args += @('--console', $Console, '--', '-skipToIIS')
        Push-Location $root
    } elseif ($kind -eq 'Nerr') {
        $env:LARP_MODS_DIR = $Rt.ModsDir
        $env:LARP_DS_TRIGGERS = '1'; $env:LARP_PROMPTS = 'auto'; $env:LARP_TRAINER = '1'
        $rtDir = Join-Path $root 'runtime'
        if (Test-Path -LiteralPath (Join-Path $rtDir 'bin\dlss')) { $env:LARP_DLSS_PATH = Join-Path $rtDir 'bin\dlss' }
        if (Test-Path -LiteralPath (Join-Path $rtDir 'bin\fsr'))  { $env:LARP_FSR_PATH  = Join-Path $rtDir 'bin\fsr' }
        if ($Console -eq 'series-s') { $args += @('--console', 'series-s') }
        $args += @('--', '-skipToIIS')
        Push-Location $rtDir
    } elseif ($kind -eq 'Bandaid') {
        $fr = Read-IniKey $root 'frame_rate'; if (-not $fr) { $fr = '60' }
        $env:LARP_FRAME_RATE = $fr
        $env:LARP_DS_TRIGGERS = '1'; $env:LARP_PROMPTS = 'auto'; $env:LARP_TRAINER = '1'
        $env:LARP_MFG_UNLOCKER_DLL = Join-Path $Rt.ModsDir 'story-coop.dll'
        $dlss = Read-IniKey $root 'dlss_dir'; if ($dlss -and $dlss -ine 'default') { $env:LARP_DLSS_PATH = Resolve-MaybeRel $root $dlss } elseif (Test-Path -LiteralPath (Join-Path $root 'bin\dlss')) { $env:LARP_DLSS_PATH = Join-Path $root 'bin\dlss' }
        $fsr  = Read-IniKey $root 'fsr_dir';  if ($fsr  -and $fsr  -ine 'default') { $env:LARP_FSR_PATH  = Resolve-MaybeRel $root $fsr }  elseif (Test-Path -LiteralPath (Join-Path $root 'bin\fsr'))  { $env:LARP_FSR_PATH  = Join-Path $root 'bin\fsr' }
        foreach ($pair in @(@('resolution','LARP_RESOLUTION'), @('display_mode','LARP_DISPLAY_MODE'), @('monitor','LARP_MONITOR'), @('warm_up','LARP_WARM_UP'))) {
            $v = Read-IniKey $root $pair[0]
            if ($v -and $v -ine 'default') { Set-Item -Path ("env:" + $pair[1]) -Value $v }
        }
        if ($Console -eq 'series-s') { $args += @('--console', 'series-s') }
        $sb = Read-IniKey $root 'stream_budget'
        if ($sb -and $sb -ine 'default') { $args += @('--stream-budget', $sb) }
        $args += @('--', '-skipToIIS')
        Push-Location $root
    } else {
        $env:LARP_MODS_DIR = $Rt.ModsDir
        $fr = Read-IniKey $root 'frame_rate'; if (-not $fr) { $fr = '60' }
        $env:LARP_FRAME_RATE = $fr
        if ($Console -eq 'series-s') { $args += @('--console', 'series-s') }
        $sb = Read-IniKey $root 'stream_budget'
        if ($sb -and $sb -ine 'default') { $args += @('--stream-budget', $sb) }
        $args += @('--', '-skipToIIS')
        Push-Location $root
    }
    try { & $Rt.Exe @args } finally { Pop-Location }
}

$KitDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$CfgPath = Join-Path $KitDir 'host-config.json'

function Read-Default($prompt, $default) {
    $ans = Read-Host "$prompt [$default]"
    if ([string]::IsNullOrWhiteSpace($ans)) { return $default }
    return $ans.Trim()
}

$cfg = @{
    larp_root = if (Test-Path 'H:\Downloads\Larp\bin\larp.exe') { 'H:\Downloads\Larp' } else { '' }
    name      = 'Jason'
    console   = 'series-x'
    port      = 7777
    sync_port = 7778
    character = 'jason'
    password  = ''
}
if (Test-Path $CfgPath) {
    try {
        $saved = Get-Content $CfgPath -Raw | ConvertFrom-Json
        foreach ($k in @('larp_root','name','console','port','sync_port','character','password')) {
            if ($null -ne $saved.$k) { $cfg[$k] = $saved.$k }
        }
    } catch {}
}

Write-Host "============================================================" -ForegroundColor Magenta
Write-Host "  GTA VI STORY MODE CO-OP  |  HOST LAUNCHER (Jason & Lucia)" -ForegroundColor Cyan
Write-Host "  Supports: LarpCity / larp-more-better / VODKA / Nerr / Bandaid" -ForegroundColor DarkCyan
Write-Host "============================================================" -ForegroundColor Magenta
Write-Host ""

$cfg.larp_root = Read-Default "Runtime folder (LarpCity / larp-more-better / VODKA / Nerr / Bandaid)" $cfg.larp_root
$rt = Resolve-CoopRuntime $cfg.larp_root
$cfg.larp_root = $rt.Root
Write-Host "Detected runtime: $($rt.Label) ($($rt.Exe))" -ForegroundColor Green

$cfg.name      = Read-Default "Your player name" $cfg.name
$cfg.character = (Read-Default "Your character (jason or lucia)" $cfg.character).ToLower()
if ($cfg.character -notin @('jason','lucia')) { $cfg.character = 'jason' }
$cfg.console   = (Read-Default "Console preset (series-x or series-s)" $cfg.console).ToLower()
if ($cfg.console -notin @('series-x','series-s')) { $cfg.console = 'series-x' }
$cfg.password  = Read-Default "Session password (leave blank for none)" $cfg.password

$cfg | ConvertTo-Json | Set-Content $CfgPath -Encoding UTF8

# 1. Ensure shared-save\current.zip exists from baseline-save.zip
$SharedDir = Join-Path $KitDir 'shared-save'
$CurrentZip = Join-Path $SharedDir 'current.zip'
$BaselineZip = Join-Path $SharedDir 'baseline-save.zip'
if (-not (Test-Path $CurrentZip)) {
    if (-not (Test-Path $BaselineZip)) {
        throw "No shared-save\current.zip found. Use StoryCoop-Launcher.exe (Saves tab) to pick one of your saves first!"
    }
    Copy-Item $BaselineZip $CurrentZip -Force
}

# 2. Safely back up personal saves on first co-op run (marker kept OUTSIDE 0009000000000001)
$SavesRoot = Join-Path $rt.DataDir '7952987A\saves'
$UserSave  = Join-Path $SavesRoot '0009000000000001'
$Marker    = Join-Path $SavesRoot '.story-coop-active'
$OldMarker = Join-Path $UserSave '.story-coop-active'
$Backups   = Join-Path $cfg.larp_root 'save-backups'

$forceServerRestart = $false
if ((Test-Path $UserSave) -and -not (Test-Path $Marker) -and -not (Test-Path $OldMarker)) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $bak = Join-Path $Backups "personal-$stamp"
    New-Item -ItemType Directory -Path $bak -Force | Out-Null
    Write-Host "[1/4] Backing up your personal saves to $bak ..." -ForegroundColor Yellow
    Copy-Item $UserSave (Join-Path $bak '0009000000000001') -Recurse -Force
    Set-Content (Join-Path $Backups 'LATEST-PERSONAL.txt') $bak -Encoding UTF8
} elseif ((Test-Path $UserSave) -and ((Test-Path $Marker) -or (Test-Path $OldMarker))) {
    if (Test-Path $OldMarker) { Remove-Item $OldMarker -Force -ErrorAction SilentlyContinue }
    $curZipTime = (Get-Item $CurrentZip).LastWriteTimeUtc
    $newer = @(Get-ChildItem $UserSave -Recurse -File -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match 'SARC\d{4}' -and $_.LastWriteTimeUtc -gt $curZipTime.AddSeconds(3) })[0]
    if ($newer) {
        $bakDir = Join-Path $SharedDir 'backups'
        New-Item -ItemType Directory -Path $bakDir -Force | Out-Null
        $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
        $unsyncedZip = Join-Path $bakDir "unsynced-local-$stamp.zip"
        $staging = Join-Path $env:TEMP ("story-coop-unsynced-" + $PID)
        if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Recurse -Force }
        New-Item -ItemType Directory -Path $staging -Force | Out-Null
        Copy-Item $UserSave (Join-Path $staging '0009000000000001') -Recurse -Force
        Get-ChildItem -LiteralPath $staging -Recurse -Directory -Filter 'SettingsProfileSettings*' | Remove-Item -Recurse -Force
        Compress-Archive -Path (Join-Path $staging '0009000000000001') -DestinationPath $unsyncedZip -CompressionLevel NoCompression -Force
        Remove-Item -LiteralPath $staging -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "[!] Detected a local co-op save newer than shared-save\current.zip (backed up to $unsyncedZip)." -ForegroundColor Yellow
        $useLocal = Read-Default "Is it from co-op? y: continue from it and share it; n: it is from playing alone, continue from the shared save" "n"
        if ($useLocal.ToLower() -eq 'y') {
            Copy-Item $CurrentZip (Join-Path $bakDir "before-switch-$stamp.zip") -Force
            Copy-Item $unsyncedZip $CurrentZip -Force
            $forceServerRestart = $true
            Write-Host "    Promoted newer local save into shared-save\current.zip." -ForegroundColor Green
        }
    }
}

# 3. Extract current shared save (preserving original SettingsProfileSettings~* folder name!)
Write-Host "[2/4] Loading shared Story Co-op save into $($rt.Label)..." -ForegroundColor Yellow
$TmpExtract = Join-Path $env:TEMP ("story-coop-host-unpack-" + $PID)
if (Test-Path $TmpExtract) { Remove-Item $TmpExtract -Recurse -Force }
Expand-Archive -Path $CurrentZip -DestinationPath $TmpExtract -Force
$UnpackedUser = Join-Path $TmpExtract '0009000000000001'
if (-not (Test-Path $UnpackedUser)) {
    throw "Shared save ZIP did not contain 0009000000000001/"
}

$Incoming = Join-Path $SavesRoot '.story-coop-incoming'
New-Item -ItemType Directory -Path $SavesRoot -Force | Out-Null
if (Test-Path -LiteralPath $Incoming) { Remove-Item -LiteralPath $Incoming -Recurse -Force }
Copy-Item $UnpackedUser $Incoming -Recurse -Force
Get-ChildItem -LiteralPath $Incoming -Directory | ForEach-Object {
    Get-ChildItem -LiteralPath $_.FullName -Directory -Filter 'SettingsProfileSettings*' | Remove-Item -Recurse -Force
}
if (Test-Path -LiteralPath $UserSave) {
    $existingCfg = @(Get-ChildItem -LiteralPath $UserSave -Directory)[0]
    $newCfg = @(Get-ChildItem -LiteralPath $Incoming -Directory)[0]
    if ($existingCfg -and $newCfg) {
        $sp = @(Get-ChildItem -LiteralPath $existingCfg.FullName -Directory -Filter 'SettingsProfileSettings*')[0]
        if ($sp) { Copy-Item -LiteralPath $sp.FullName (Join-Path $newCfg.FullName $sp.Name) -Recurse -Force }
    }
}
$marked = Test-Path -LiteralPath $Marker
Set-Content $Marker "managed-by-story-coop" -Encoding UTF8
try { Move-SaveIntoPlace $Incoming $UserSave $Backups }
catch { if (-not $marked) { Remove-Item -LiteralPath $Marker -Force }; throw }
Remove-Item $TmpExtract -Recurse -Force -ErrorAction SilentlyContinue

# 4. Install story-coop.dll into runtime's mods folder
Write-Host "[3/4] Installing story-coop.dll into $($rt.ModsDir) ..." -ForegroundColor Yellow
$ModsDir = $rt.ModsDir
$BinModsDir = Join-Path $cfg.larp_root 'bin\mods'
$RtBinModsDir = Join-Path $cfg.larp_root 'runtime\bin\mods'
$ModsOff = Join-Path $cfg.larp_root 'mods-off'
New-Item -ItemType Directory -Path $ModsDir -Force | Out-Null
foreach ($dir in @($ModsDir, $BinModsDir, $RtBinModsDir)) {
    if (Test-Path $dir) {
        Get-ChildItem $dir -Filter 'revived*.dll' -ErrorAction SilentlyContinue | ForEach-Object {
            New-Item -ItemType Directory -Path $ModsOff -Force | Out-Null
            Move-Item $_.FullName (Join-Path $ModsOff $_.Name) -Force
        }
        $strayToml = Join-Path $dir 'revived.toml'
        if (Test-Path $strayToml) {
            New-Item -ItemType Directory -Path $ModsOff -Force | Out-Null
            Move-Item $strayToml (Join-Path $ModsOff 'revived.toml') -Force
        }
    }
}
foreach ($staleDir in @($BinModsDir, $RtBinModsDir)) {
    if ($staleDir -ne $ModsDir) {
        $staleDll = Join-Path $staleDir 'story-coop.dll'
        if (Test-Path $staleDll) { Remove-Item $staleDll -Force }
    }
}
Copy-Item (Join-Path $KitDir 'mods\story-coop.dll') (Join-Path $ModsDir 'story-coop.dll') -Force

# 5. Write server config and launch (or restart if config changed) story-coop-server.exe
$SrvToml = Join-Path $KitDir 'story-coop-server.toml'
$prevToml = if (Test-Path $SrvToml) { Get-Content $SrvToml -Raw } else { '' }
$pwEsc = $cfg.password.Replace('\','\\').Replace('"','\"')
$newToml = @"
port = $($cfg.port)
save_sync_port = $($cfg.sync_port)
bind = "0.0.0.0"
password = "$pwEsc"
max_players = 2
name = "GTA VI Story Co-op (Jason & Lucia)"
description = "Online Story Mode Co-op with shared savegame"
tags = "story, coop, jason, lucia"
lobby = "local"
story_coop = true
host_character = "$($cfg.character)"
save_dir = "shared-save"
ambient = true
pvp = "off"
"@
[IO.File]::WriteAllText($SrvToml, $newToml, [Text.UTF8Encoding]::new($false))
$configChanged = ($prevToml.Trim() -ne $newToml.Trim())

$ips = Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } |
    Select-Object -ExpandProperty IPAddress
Write-Host ""
Write-Host "Connection info (Friend enters your Public IP if port-forwarded, or Radmin/Tailscale/LAN IP):" -ForegroundColor Green
foreach ($ip in $ips) { Write-Host "   Local/VPN IP -> $ip  (UDP $($cfg.port) + TCP $($cfg.sync_port))" -ForegroundColor White }
$fwUdp = Get-NetFirewallRule -DisplayName 'StoryCoop-Game' -ErrorAction SilentlyContinue
$fwTcp = Get-NetFirewallRule -DisplayName 'StoryCoop-SaveSync' -ErrorAction SilentlyContinue
if (-not $fwUdp -or -not $fwTcp) {
    Write-Host "   TIP: If your friend can't connect, allow Windows Firewall (run once in Admin PowerShell):" -ForegroundColor DarkYellow
    Write-Host "     New-NetFirewallRule -DisplayName 'StoryCoop-Game' -Direction Inbound -Protocol UDP -LocalPort $($cfg.port) -Action Allow" -ForegroundColor Gray
    Write-Host "     New-NetFirewallRule -DisplayName 'StoryCoop-SaveSync' -Direction Inbound -Protocol TCP -LocalPort $($cfg.sync_port) -Action Allow" -ForegroundColor Gray
}
Write-Host ""

$srvExe = Join-Path $KitDir 'story-coop-server.exe'
$existingSrv = Get-Process -Name 'story-coop-server' -ErrorAction SilentlyContinue
if ($existingSrv -and ($configChanged -or $forceServerRestart)) {
    Write-Host "[4/4] Config or shared save updated — restarting Story Co-op Server..." -ForegroundColor Yellow
    $existingSrv | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
    $existingSrv = $null
}
if (-not $existingSrv) {
    Write-Host "[4/4] Starting Story Co-op Server..." -ForegroundColor Yellow
    Start-Process -FilePath $srvExe -ArgumentList @('--config', $SrvToml) -WorkingDirectory $KitDir
    Start-Sleep -Seconds 1
} else {
    Write-Host "[4/4] Story Co-op Server is already running." -ForegroundColor Green
}

# 6. Launch runtime connected to localhost as Story Host
$env:REVIVED_SERVER        = "127.0.0.1:$($cfg.port)"
$env:REVIVED_NAME          = $cfg.name
$env:REVIVED_PASSWORD      = $cfg.password
$env:REVIVED_ENABLED       = '1'
$env:REVIVED_PUPPETS       = '1'
$env:REVIVED_DEDICATED     = '1'
$env:REVIVED_OVERLAY       = '0'
$env:REVIVED_GAME_THREAD   = '0'
$env:REVIVED_AMBIENT       = '1'
$env:REVIVED_AMBIENT_PEDS  = '1'
$env:REVIVED_SAVE_DIR      = $UserSave
$env:REVIVED_LOG           = Join-Path $ModsDir 'story-coop-host.log'

$presets = Join-Path $KitDir 'presets\locations.tsv'
if (Test-Path $presets) { $env:REVIVED_PRESETS = $presets }

Write-Host "Launching $($rt.Label) ($($cfg.console)) as $($cfg.name) [$($cfg.character.ToUpper())]..." -ForegroundColor Cyan
Start-CoopRuntime $rt $cfg.console
