<#
  Makes the release files from the assembled folder: Upgrade-GTa-Launcher-win64.zip (only the files the launcher's
  updater installs, never logs, backups or the player's own mods) and SHA256SUMS.txt beside it.
#>
param(
    [string]$From = 'E:\UpgradeGTa\Upgrade GTa Launcher',
    [string]$Out = 'E:\UpgradeGTa\share\release'
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$files = @('Upgrade GT(a) Launcher.exe', 'vodka.exe', 'SDL3.dll', 'shader-pack-manifest.json', 'LICENSE', 'LICENSE.txt',
    'README-BG.md', 'mods\story-coop.dll', 'coop\story-coop-server.exe')
foreach ($dir in 'D3D12', 'fsr', 'licenses', 'scripts', 'shader-replace') {
    $d = Join-Path $From $dir
    if (Test-Path $d) {
        Get-ChildItem $d -Recurse -File | ForEach-Object { $files += $_.FullName.Substring($From.Length + 1) }
    }
}
New-Item -ItemType Directory -Force $Out | Out-Null
$zipPath = Join-Path $Out 'Upgrade-GTa-Launcher-win64.zip'
if (Test-Path $zipPath) { Remove-Item $zipPath }
$zip = [System.IO.Compression.ZipFile]::Open($zipPath, 'Create')
try {
    foreach ($rel in $files) {
        $full = Join-Path $From $rel
        if (-not (Test-Path $full)) { throw "Missing from the release folder: $rel" }
        $null = [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $full, $rel.Replace('\', '/'), 'Optimal')
    }
} finally { $zip.Dispose() }
$hash = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLowerInvariant()
Set-Content -Path (Join-Path $Out 'SHA256SUMS.txt') -Value "$hash  Upgrade-GTa-Launcher-win64.zip" -Encoding Ascii
"$($files.Count) files, $([math]::Round((Get-Item $zipPath).Length / 1MB, 1)) MB, SHA-256 $hash"
