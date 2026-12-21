<#
  Builds Upgrade GT(a). Everything stays on E:.
    -Core       vodka.exe as the published builds: fat LTO, one codegen unit, x86-64-v3.
    -PgoGen     vodka.exe instrumented for a profile-guided build's training run
                (its own target folder; the run writes E:\UpgradeGTa\pgo\run-a/-b.profraw).
    -PgoUse     vodka.exe optimised with the merged profile (E:\UpgradeGTa\pgo\vodka.profdata).
    -Merge      merges the training run's profiles into that file.
    -Launcher   the web UI and the Tauri program (-Test also runs its tests).
#>
param([switch]$Core, [switch]$PgoGen, [switch]$PgoUse, [switch]$Merge, [switch]$Launcher, [switch]$Test)
# Native tools write progress to stderr: 'Stop' would end the script at the first line.
$ErrorActionPreference = 'Continue'
$t = 'E:\UpgradeGTa\tools'
$env:RUSTUP_HOME = "$t\rustup"; $env:CARGO_HOME = "$t\cargo"
$env:PATH = "$t\cargo\bin;$t\npm-global;$env:PATH"
$env:TEMP = 'E:\UpgradeGTa\tmp'; $env:TMP = $env:TEMP
New-Item -ItemType Directory -Force $env:TEMP | Out-Null
$src = 'E:\UpgradeGTa\src'
$pgo = 'E:\UpgradeGTa\pgo'
$profdata = "$pgo\vodka.profdata"
$sw = [Diagnostics.Stopwatch]::StartNew()

function Build-Core([string]$flags, [string]$targetDir) {
    $env:CARGO_TARGET_DIR = $targetDir
    $env:RUSTFLAGS = "-C target-cpu=x86-64-v3 $flags".Trim()
    $env:CARGO_PROFILE_RELEASE_LTO = 'fat'
    $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '1'
    $env:VODKA_BUILD_ID = 'upgrade-gta-' + (Get-Date -Format 'yyyyMMdd-HHmm')
    Push-Location $src
    cargo build --release --locked -p larp --target x86_64-pc-windows-msvc 2>&1 | ForEach-Object { "$_" } | Select-Object -Last 15
    $code = $LASTEXITCODE
    Pop-Location
    Remove-Item Env:RUSTFLAGS, Env:CARGO_PROFILE_RELEASE_LTO, Env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS
    "core ($targetDir): exit $code after $([int]$sw.Elapsed.TotalMinutes) min"
    if ($code -ne 0) { exit $code }
}

if ($Core) { Build-Core '' 'E:\UpgradeGTa\target' }
if ($PgoGen) {
    New-Item -ItemType Directory -Force "$pgo\gen" | Out-Null
    Build-Core "--cfg vodka_pgo -Cprofile-generate=$pgo\gen" 'E:\UpgradeGTa\target-pgo-gen'
}
if ($Merge) {
    $tool = Get-ChildItem "$t\rustup\toolchains" -Recurse -Filter llvm-profdata.exe | Select-Object -First 1
    $raws = Get-ChildItem $pgo -Filter '*.profraw' -Recurse | Sort-Object LastWriteTime -Descending
    $merged = $false
    # The newest whole file holds the most: a file torn by the kill is skipped.
    foreach ($raw in $raws) {
        & $tool.FullName merge -o $profdata $raw.FullName 2>&1 | ForEach-Object { "$_" } | Select-Object -Last 3
        if ($LASTEXITCODE -eq 0) { "merged $($raw.Name) ($([int]($raw.Length / 1MB)) MB) -> $profdata"; $merged = $true; break }
    }
    if (-not $merged) { 'no whole profile to merge'; exit 1 }
}
if ($PgoUse) {
    if (-not (Test-Path $profdata)) { "no $profdata"; exit 1 }
    Build-Core "-Cprofile-use=$profdata -Cllvm-args=-no-pgo-warn-mismatch" 'E:\UpgradeGTa\target'
}
if ($Launcher) {
    $env:CARGO_TARGET_DIR = 'E:\UpgradeGTa\target'
    $env:VODKA_BUILD_ID = 'upgrade-gta-' + (Get-Date -Format 'yyyyMMdd-HHmm')
    Push-Location "$src\launcher"
    & "$t\npm-global\pnpm.cmd" build 2>&1 | ForEach-Object { "$_" } | Select-Object -Last 6
    if ($LASTEXITCODE -ne 0) { Pop-Location; "launcher ui: exit $LASTEXITCODE"; exit 1 }
    Pop-Location
    Push-Location "$src\launcher\src-tauri"
    if ($Test) {
        cargo test --release --locked 2>&1 | ForEach-Object { "$_" } | Select-String -Pattern 'test result|FAILED|panicked|error(\[|:)' | Select-Object -First 30
    }
    cargo build --release --locked 2>&1 | ForEach-Object { "$_" } | Select-Object -Last 12
    $code = $LASTEXITCODE
    Pop-Location
    "launcher: exit $code after $([int]$sw.Elapsed.TotalMinutes) min"
    if ($code -ne 0) { exit $code }
}



