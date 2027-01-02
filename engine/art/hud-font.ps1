# Draws the letters of the counter and the F5 menu (font.bin) from Passion One, in the sizes the engine draws with.
# What the font does not have (Chinese) is kept from the old file, and so are the styles' lists of letters.
# hud-font.ps1 <folder of Passion One> <old font.bin> <new font.bin>
param([string]$Fonts, [string]$Old, [string]$New)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase
Add-Type -ReferencedAssemblies PresentationCore, WindowsBase, System.Xaml -TypeDefinition @'
using System; using System.Collections.Generic; using System.IO; using System.Linq; using System.Windows; using System.Windows.Media; using System.Windows.Media.Imaging;
public static class HudFont {
  class G { public byte Style; public int W, H, Left, Top, Adv; public ushort Ch; public byte[] Px; public int X, Y; }
  public static string Make(string dir, string old, string dst) {
    var face = new Dictionary<int, GlyphTypeface>();
    string[] files = { "Regular", "Bold", "Bold", "Bold", "Bold" };        // Label, Value, Caps, Figure, Display
    int[][] caps = { new[]{10,10,9,13,31}, new[]{13,13,12,17,41}, new[]{20,20,17,26,62} };
    for (int i = 0; i < 5; i++) face[i] = new GlyphTypeface(new Uri(Path.Combine(dir, "PassionOne-" + files[i] + ".ttf")));
    byte[] o = File.ReadAllBytes(old); int scales = BitConverter.ToInt32(o, 8); var kept = new List<char>();
    var heads = new List<byte[]>(); var body = new MemoryStream(); int at = 12 + 24 * scales;
    for (int s = 0; s < scales; s++) {
      int r = 12 + 24 * s; int milli = BitConverter.ToInt32(o, r), ow = BitConverter.ToInt32(o, r + 4), oa = BitConverter.ToInt32(o, r + 12), og = BitConverter.ToInt32(o, r + 16), n = BitConverter.ToInt32(o, r + 20);
      var list = new List<G>(); var digit = new int[5];
      for (int i = 0; i < n; i++) {
        int p = og + 16 * i; var g = new G { Style = o[p], Ch = BitConverter.ToUInt16(o, p + 6) }; var f = face[g.Style]; ushort idx;
        if (f.CharacterToGlyphMap.TryGetValue(g.Ch, out idx)) {
          ushort hi = f.CharacterToGlyphMap['H']; Rect hb = f.GetGlyphOutline(hi, 1000, 1000).Bounds; double em = caps[s][g.Style] * 1000.0 / -hb.Top;
          Geometry shape = f.GetGlyphOutline(idx, em, em); Rect b = shape.Bounds; g.Adv = (int)Math.Round(f.AdvanceWidths[idx] * em * 64);
          if (b.IsEmpty || b.Width <= 0) { g.W = 0; g.H = 0; g.Px = new byte[0]; }
          else {
            g.Left = (int)Math.Floor(b.Left + 0.001); g.Top = (int)Math.Floor(b.Top + 0.04); g.W = (int)Math.Ceiling(b.Right - 0.001) - g.Left; g.H = Math.Max(1, (int)Math.Ceiling(b.Bottom - 0.04) - g.Top);
            g.Px = Draw(shape, g);
          }
        } else {
          if (!kept.Contains((char)g.Ch)) kept.Add((char)g.Ch);
          g.W = o[p + 1]; g.H = o[p + 2]; g.Left = (sbyte)o[p + 3]; g.Top = BitConverter.ToInt16(o, p + 4); g.Adv = BitConverter.ToInt32(o, p + 12);
          int x = BitConverter.ToUInt16(o, p + 8), y = BitConverter.ToUInt16(o, p + 10); g.Px = new byte[g.W * g.H];
          for (int k = 0; k < g.H; k++) Array.Copy(o, oa + (y + k) * ow + x, g.Px, k * g.W, g.W);
        }
        list.Add(g);
      }
      // Figures of one width, each in the middle of its room, so a changing number does not move.
      foreach (var style in list.GroupBy(g => g.Style)) {
        var ds = style.Where(g => g.Ch >= '0' && g.Ch <= '9').ToList(); if (ds.Count == 0) continue;
        int wide = (ds.Max(g => g.Adv) + 32) / 64 * 64; foreach (var g in ds) { g.Left = (int)Math.Round((wide / 64.0 - g.W) / 2); g.Adv = wide; }
      }
      int cx = 1, cy = 1, rowH = 0, W = 512;
      foreach (var g in list.OrderByDescending(g => g.H)) { if (cx + g.W + 1 > W) { cx = 1; cy += rowH + 1; rowH = 0; } g.X = cx; g.Y = cy; cx += g.W + 1; rowH = Math.Max(rowH, g.H); }
      int H = cy + rowH + 1; var atlas = new byte[W * H];
      foreach (var g in list) for (int k = 0; k < g.H; k++) Array.Copy(g.Px, k * g.W, atlas, (g.Y + k) * W + g.X, g.W);
      var m = new MemoryStream(); var w = new BinaryWriter(m);
      foreach (var g in list) { w.Write(g.Style); w.Write((byte)g.W); w.Write((byte)g.H); w.Write((sbyte)g.Left); w.Write((short)g.Top); w.Write(g.Ch); w.Write((ushort)g.X); w.Write((ushort)g.Y); w.Write(g.Adv); }
      var h2 = new MemoryStream(); var hw = new BinaryWriter(h2); int ga = at, aa = at + (int)m.Length;
      hw.Write(milli); hw.Write(W); hw.Write(H); hw.Write(aa); hw.Write(ga); hw.Write(n); heads.Add(h2.ToArray());
      body.Write(m.ToArray(), 0, (int)m.Length); body.Write(atlas, 0, atlas.Length); while (body.Length % 4 != 0) body.WriteByte(0); at = 12 + 24 * scales + (int)body.Length;
    }
    using (var f = File.Create(dst)) { f.Write(o, 0, 12); foreach (var h in heads) f.Write(h, 0, h.Length); var b = body.ToArray(); f.Write(b, 0, b.Length); }
    return "kept from the old file: " + string.Join(" ", kept.Select(c => "U+" + ((int)c).ToString("X4")));
  }
  static byte[] Draw(Geometry shape, G g) {     // eight times as large, then the share of each pixel that is covered
    const int K = 8; var v = new DrawingVisual();
    using (var d = v.RenderOpen()) { d.PushTransform(new ScaleTransform(K, K)); d.PushTransform(new TranslateTransform(-g.Left, -g.Top)); d.DrawGeometry(Brushes.White, null, shape); }
    var t = new RenderTargetBitmap(g.W * K, g.H * K, 96, 96, PixelFormats.Pbgra32); t.Render(v); var px = new byte[g.W * K * g.H * K * 4]; t.CopyPixels(px, g.W * K * 4, 0);
    var r = new byte[g.W * g.H];
    for (int y = 0; y < g.H; y++) for (int x = 0; x < g.W; x++) { int sum = 0; for (int j = 0; j < K; j++) for (int i = 0; i < K; i++) sum += px[((y * K + j) * g.W * K + x * K + i) * 4 + 3]; r[y * g.W + x] = (byte)((sum + 32) / 64); }
    return r;
  }
}
'@
[HudFont]::Make($Fonts, $Old, $New)
