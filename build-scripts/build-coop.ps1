# Builds our copy of Story Co-op (client DLL and server) with the project's own toolchain, all on E:.
param([switch]$Test)
$ErrorActionPreference = 'Continue'
$t = 'E:\UpgradeGTa\tools'
$env:RUSTUP_HOME = "$t\rustup"; $env:CARGO_HOME = "$t\cargo"
$env:PATH = "$t\cargo\bin;$env:PATH"
$env:TEMP = 'E:\UpgradeGTa\tmp'; $env:TMP = $env:TEMP
$env:RUSTUP_TOOLCHAIN = '1.98.1-x86_64-pc-windows-msvc'
$env:CARGO_TARGET_DIR = 'E:\UpgradeGTa\coop\target'
Set-Location 'E:\UpgradeGTa\coop\story-coop'
$s = Get-Date
if ($Test) {
    cargo test --release --locked -p revived -p revived-server 2>&1 | ForEach-Object { "$_" } | Select-String -Pattern 'test result|FAILED|panicked|error(\[|:)' | Select-Object -First 40
}
cargo build --release --locked -p revived -p revived-server 2>&1 | ForEach-Object { "$_" } | Select-Object -Last 15
"coop build: exit $LASTEXITCODE after $([int]((Get-Date) - $s).TotalMinutes) min"
