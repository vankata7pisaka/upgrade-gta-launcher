# Draws Upgrade GT(a)'s icon, palms and "Up" over a striped sunset: icon.ico for the launcher and the game's window,
# and a one-colour mask of the same picture for the pause menu (menu-icon.py makes its outline).
# icon.ps1 <PassionOne-Bold.ttf> <folder for the results>
param([string]$Font, [string]$Out)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$pc = New-Object Drawing.Text.PrivateFontCollection; $pc.AddFontFile($Font); $fam = $pc.Families[0]
$style = [Drawing.FontStyle]::Regular; foreach ($t in 'Regular','Bold') { if ($fam.IsStyleAvailable($t)) { $style = [Drawing.FontStyle]$t; break } }
function C($hex) { [Drawing.ColorTranslator]::FromHtml($hex) }
function New-Shape([string]$d) {   # absolute M, L, C and Z only
  $p = New-Object Drawing.Drawing2D.GraphicsPath; $p.FillMode = 'Winding'
  $n = [regex]::Matches($d, '[MLCZ]|-?\d+(?:\.\d+)?') | ForEach-Object { $_.Value }; $i = 0; $x = 0.0; $y = 0.0; $cmd = ''
  while ($i -lt $n.Count) {
    if ($n[$i] -match '[MLCZ]') { $cmd = $n[$i]; $i++; if ($cmd -eq 'Z') { $p.CloseFigure() }; continue }
    if ($cmd -eq 'M') { $x = [single]$n[$i]; $y = [single]$n[$i+1]; $i += 2; $p.StartFigure() }
    elseif ($cmd -eq 'L') { $a = [single]$n[$i]; $b = [single]$n[$i+1]; $i += 2; $p.AddLine([single]$x,[single]$y,$a,$b); $x = $a; $y = $b }
    else { $v = $n[$i..($i+5)] | ForEach-Object { [single]$_ }; $p.AddBezier([single]$x,[single]$y,$v[0],$v[1],$v[2],$v[3],$v[4],$v[5]); $x = $v[4]; $y = $v[5]; $i += 6 }
  }
  ,$p
}
$crown = 'M0 0 C-60 -40 -140 -30 -190 20 C-120 -10 -60 -4 0 6 Z M0 0 C-40 -70 -110 -100 -170 -80 C-100 -64 -50 -34 0 4 Z M0 0 C20 -80 80 -120 150 -110 C80 -84 36 -46 4 4 Z M0 0 C70 -36 150 -20 200 30 C130 4 70 2 2 6 Z M0 0 C40 30 70 90 60 150 C40 90 20 50 -2 8 Z M0 0 C-40 30 -90 70 -110 130 C-74 76 -40 40 -2 8 Z'
function Add-Palm($to, $x, $y, $s, [string]$trunk, [switch]$Mirror, $fat = 0) {
  $c = New-Shape $crown
  $m = New-Object Drawing.Drawing2D.Matrix; $m.Translate($x, $y); $m.Scale($(if ($Mirror) { -$s } else { $s }), $s); $c.Transform($m)
  $to.Add(@($c, ($fat * $s))) | Out-Null; $to.Add(@((New-Shape $trunk), 0)) | Out-Null
}
function Show-Parts($g, $colour, $parts) {
  $fill = New-Object Drawing.SolidBrush $colour
  foreach ($p in $parts) { $g.FillPath($fill, $p[0]); if ($p[1]) { $pen = New-Object Drawing.Pen $colour, $p[1]; $pen.LineJoin = 'Round'; $g.DrawPath($pen, $p[0]) } }
}
function New-Word($wide, $x, $base) {   # "Up", $wide across, with its baseline at $base and its left edge at $x
  $em = 200
  $p = New-Object Drawing.Drawing2D.GraphicsPath; $p.FillMode = 'Winding'
  $p.AddString('Up', $fam, [int]$style, $em, ([Drawing.PointF]::new(0,0)), [Drawing.StringFormat]::GenericTypographic)
  $u = New-Object Drawing.Drawing2D.GraphicsPath; $u.AddString('U', $fam, [int]$style, $em, ([Drawing.PointF]::new(0,0)), [Drawing.StringFormat]::GenericTypographic)
  $b = $p.GetBounds(); $ub = $u.GetBounds(); $m = New-Object Drawing.Drawing2D.Matrix; $k = $wide / $b.Width; $m.Translate($x - $b.X * $k, $base - $ub.Bottom * $k); $m.Scale($k, $k); $p.Transform($m); ,$p
}
function Get-Icon([int]$s) {
  $bmp = New-Object Drawing.Bitmap $s, $s, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [Drawing.Graphics]::FromImage($bmp); $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'; $g.Clear([Drawing.Color]::Transparent)
  $g.ScaleTransform($s / 256.0, $s / 256.0); $small = $s -le 32
  $r = 60; $box = New-Object Drawing.Drawing2D.GraphicsPath
  $box.AddArc(0,0,$r,$r,180,90); $box.AddArc(256-$r,0,$r,$r,270,90); $box.AddArc(256-$r,256-$r,$r,$r,0,90); $box.AddArc(0,256-$r,$r,$r,90,90); $box.CloseFigure()
  $bg = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.PointF]::new(0,-1)), ([Drawing.PointF]::new(0,257)), (C '#4a1280'), (C '#0d0221')
  $g.FillPath($bg, $box); $g.SetClip($box)
  $cx = 128; $cy = 112; $q = 92
  $sun = New-Object Drawing.Drawing2D.LinearGradientBrush ([Drawing.PointF]::new(0,$cy-$q-1)), ([Drawing.PointF]::new(0,$cy+$q+1)), (C '#fff07a'), (C '#ff2e97')
  $mix = New-Object Drawing.Drawing2D.ColorBlend 3; $mix.Colors = @((C '#fff07a'),(C '#ff8a4c'),(C '#ff2e97')); $mix.Positions = @(0.0,0.5,1.0); $sun.InterpolationColors = $mix
  $g.FillEllipse($sun, $cx-$q, $cy-$q, 2*$q, 2*$q)
  if (-not $small) { $gap = New-Object Drawing.SolidBrush (C '#2a0a55'); foreach ($b in @(104,4),@(122,6),@(142,8)) { $g.FillRectangle($gap, 0, $b[0], 256, $b[1]) } }
  $parts = New-Object Collections.ArrayList
  if ($small) { Add-Palm $parts 84 62 0.46 'M62 256 C60 190 66 120 80 60 L94 64 C82 130 82 190 88 256 Z' -fat 16; Add-Palm $parts 194 74 0.38 'M190 256 C194 200 194 130 188 74 L200 72 C212 130 216 200 214 256 Z' -Mirror -fat 16 }
  else { Add-Palm $parts 76 58 0.40 'M44 256 C44 190 54 120 72 58 L81 60 C66 130 62 190 64 256 Z'; Add-Palm $parts 200 84 0.30 'M206 256 C212 200 208 140 196 86 L204 84 C220 140 226 200 224 256 Z' -Mirror }
  Show-Parts $g (C '#14042e') $parts
  $sea = New-Object Drawing.SolidBrush (C '#14042e'); $g.FillRectangle($sea, 0, 222, 256, 40)
  $g.DrawLine((New-Object Drawing.Pen (C '#2de2e6'), $(if ($small) { 10 } else { 5 })), 0, 222, 256, 222)
  $word = if ($small) { New-Word 212 22 206 } else { New-Word 172 42 206 }
  $edge = New-Object Drawing.Pen (C '#ff2e97'), $(if ($small) { 22 } else { 15 }); $edge.LineJoin = 'Round'; $g.DrawPath($edge, $word)
  $g.FillPath((New-Object Drawing.SolidBrush (C '#fff4fb')), $word)
  $g.Dispose(); $bmp
}
$sizes = 256,128,64,48,32,24,16; $pngs = @()
foreach ($s in $sizes) { $b = Get-Icon $s; $ms = New-Object IO.MemoryStream; $b.Save($ms, [Drawing.Imaging.ImageFormat]::Png); $pngs += ,($ms.ToArray()); $b.Dispose() }
[IO.File]::WriteAllBytes("$Out\icon-256.png", $pngs[0])
$o = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $o; $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count); $off = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) { $d = $sizes[$i] % 256; $w.Write([byte]$d); $w.Write([byte]$d); $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$pngs[$i].Length); $w.Write([uint32]$off); $off += $pngs[$i].Length }
foreach ($p in $pngs) { $w.Write($p) }; [IO.File]::WriteAllBytes("$Out\icon.ico", $o.ToArray())
# The pause menu's: one colour, in a box of 64, the word between the two palms.
$k = 20; $mask = New-Object Drawing.Bitmap (64*$k), (64*$k); $g = [Drawing.Graphics]::FromImage($mask); $g.Clear([Drawing.Color]::Black); $g.ScaleTransform($k, $k)
$parts = New-Object Collections.ArrayList
Add-Palm $parts 19 17 0.084 'M4.5 61 C5 46 10 32 17.6 17 L20.6 18 C14.5 33 10.5 47 10.5 61 Z' -fat 14
Add-Palm $parts 47.5 21 0.072 'M53.5 61 C53.5 48 51 35 46.3 21.5 L49 21 C56 35 59.5 48 59.5 61 Z' -Mirror -fat 14
Show-Parts $g ([Drawing.Color]::White) $parts
$word = New-Word 30 17 53; $halo = New-Object Drawing.Pen ([Drawing.Color]::Black), 3.4; $halo.LineJoin = 'Round'; $g.DrawPath($halo, $word); $g.FillPath([Drawing.Brushes]::White, $word); $g.Dispose()
$mask.Save("$Out\menu-icon.png", [Drawing.Imaging.ImageFormat]::Png)
$raw = New-Object byte[] (64*$k*64*$k); $d = $mask.LockBits((New-Object Drawing.Rectangle 0,0,(64*$k),(64*$k)), 'ReadOnly', [Drawing.Imaging.PixelFormat]::Format32bppArgb); $all = New-Object byte[] ($d.Stride*$d.Height); [Runtime.InteropServices.Marshal]::Copy($d.Scan0, $all, 0, $all.Length); $mask.UnlockBits($d)
for ($i = 0; $i -lt $raw.Length; $i++) { $raw[$i] = $all[4*$i] }; [IO.File]::WriteAllBytes("$Out\menu-icon.gray", $raw)
# All sizes side by side, to look at.
$sheet = New-Object Drawing.Bitmap 980, 330; $g = [Drawing.Graphics]::FromImage($sheet); $g.Clear((C '#202028')); $x = 10
foreach ($s in $sizes) { $b = Get-Icon $s; $g.DrawImage($b, $x, 20, $s, $s); $x += $s + 14 }; $g.InterpolationMode = 'HighQualityBicubic'; $g.DrawImage($mask, $x, 20, 256, 256); $g.DrawImage($mask, $x + 262, 20, 64, 64); $g.Dispose(); $sheet.Save("$Out\sheet.png")
