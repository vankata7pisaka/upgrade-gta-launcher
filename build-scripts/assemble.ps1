<#
  Puts Upgrade GT(a) Launcher together in one folder: our launcher, our vodka.exe and the
  runtimes (D3D12 Agility SDK, FSR, shader replacements, SDL3) taken from the vodka-rdna
  release the user already has. Re-run it after every build: files are replaced in place.
#>
param(
    [string]$Out = 'E:\UpgradeGTa\Upgrade GTa Launcher',
    [string]$Release = 'E:\downloads\vodka-rdna-win64',
    [string]$Target = 'E:\UpgradeGTa\target'
)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $Target 'release\upgrade-gta-launcher.exe'
$core = Join-Path $Target 'x86_64-pc-windows-msvc\release\vodka.exe'
foreach ($f in $launcher, $core) { if (-not (Test-Path $f)) { throw "Missing build output: $f" } }
New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($dir in 'D3D12', 'fsr', 'shader-replace', 'licenses', 'scripts') {
    $src = Join-Path $Release $dir
    if (Test-Path $src) { & robocopy.exe $src (Join-Path $Out $dir) /MIR /NFL /NDL /NJH /NJS /NP | Out-Null }
}
foreach ($file in 'SDL3.dll', 'shader-pack-manifest.json', 'LICENSE', 'LICENSE.txt') {
    $src = Join-Path $Release $file
    if (Test-Path $src) { Copy-Item $src $Out -Force }
}
Copy-Item $core (Join-Path $Out 'vodka.exe') -Force
Copy-Item $launcher (Join-Path $Out 'Upgrade GT(a) Launcher.exe') -Force
Copy-Item (Join-Path $PSScriptRoot 'README-BG.md') $Out -Force
Get-ChildItem $Out | Select-Object Name, Length
