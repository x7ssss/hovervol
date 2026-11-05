# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 hovervol contributors

Add-Type -AssemblyName System.Drawing

$srcPath = "C:/users/admin/downloads/icon.png"
$resDir = Join-Path $PSScriptRoot "..\resources"
if (-not (Test-Path $resDir)) {
    New-Item -ItemType Directory -Path $resDir -Force | Out-Null
}
$icoPath = Join-Path $resDir "hovervol.ico"

Write-Host "Converting '$srcPath' to multi-resolution Windows icon at '$icoPath'..." -ForegroundColor Cyan

# Use compiled C# for sub-millisecond per-pixel transparency masking
$csharpCode = @"
using System;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;

public static class IconBuilder {
    public static Bitmap CreateTransparentMaster(string srcPath) {
        using (var src = (Bitmap)Image.FromFile(srcPath)) {
            int w = src.Width;
            int h = src.Height;
            var master = new Bitmap(w, h, PixelFormat.Format32bppArgb);
            var rect = new Rectangle(0, 0, w, h);

            var srcData = src.LockBits(rect, ImageLockMode.ReadOnly, PixelFormat.Format24bppRgb);
            var dstData = master.LockBits(rect, ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);

            int srcStride = srcData.Stride;
            int dstStride = dstData.Stride;

            byte[] srcBytes = new byte[srcStride * h];
            byte[] dstBytes = new byte[dstStride * h];

            System.Runtime.InteropServices.Marshal.Copy(srcData.Scan0, srcBytes, 0, srcBytes.Length);

            double cx = (w - 1) / 2.0;
            double cy = (h - 1) / 2.0;
            double rInner = 440.0;
            double rOuter = 442.0;

            for (int y = 0; y < h; y++) {
                int srcRow = y * srcStride;
                int dstRow = y * dstStride;
                double dy = y - cy;
                for (int x = 0; x < w; x++) {
                    double dx = x - cx;
                    double dist = Math.Sqrt(dx * dx + dy * dy);
                    int si = srcRow + x * 3;
                    int di = dstRow + x * 4;

                    byte b = srcBytes[si];
                    byte g = srcBytes[si + 1];
                    byte r = srcBytes[si + 2];

                    if (dist <= rInner) {
                        dstBytes[di] = b;
                        dstBytes[di + 1] = g;
                        dstBytes[di + 2] = r;
                        dstBytes[di + 3] = 255;
                    } else if (dist < rOuter) {
                        double t = (rOuter - dist) / (rOuter - rInner);
                        byte alpha = (byte)Math.Round(t * 255);
                        dstBytes[di] = 53;
                        dstBytes[di + 1] = 20;
                        dstBytes[di + 2] = 11;
                        dstBytes[di + 3] = alpha;
                    } else {
                        dstBytes[di] = 0;
                        dstBytes[di + 1] = 0;
                        dstBytes[di + 2] = 0;
                        dstBytes[di + 3] = 0;
                    }
                }
            }

            System.Runtime.InteropServices.Marshal.Copy(dstBytes, 0, dstData.Scan0, dstBytes.Length);
            src.UnlockBits(srcData);
            master.UnlockBits(dstData);
            return master;
        }
    }

    public static Bitmap Resize(Bitmap src, int size) {
        var dst = new Bitmap(size, size, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(dst)) {
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.SmoothingMode = SmoothingMode.HighQuality;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.CompositingQuality = CompositingQuality.HighQuality;
            g.Clear(Color.Transparent);
            g.DrawImage(src, new Rectangle(0, 0, size, size), 0, 0, src.Width, src.Height, GraphicsUnit.Pixel);
        }
        return dst;
    }

    public static void BuildIco(string srcPath, string outputPath, int[] sizes) {
        using (var master = CreateTransparentMaster(srcPath)) {
            byte[][] imagesData = new byte[sizes.Length][];

            for (int i = 0; i < sizes.Length; i++) {
                int sz = sizes[i];
                using (var resized = Resize(master, sz)) {
                    using (var ms = new MemoryStream()) {
                        resized.Save(ms, ImageFormat.Png);
                        imagesData[i] = ms.ToArray();
                    }
                }
            }

            using (var fs = new FileStream(outputPath, FileMode.Create, FileAccess.Write))
            using (var bw = new BinaryWriter(fs)) {
                // Header (6 bytes)
                bw.Write((ushort)0); // Reserved
                bw.Write((ushort)1); // Type 1 = Icon
                bw.Write((ushort)sizes.Length);

                int offset = 6 + (16 * sizes.Length);

                // Directory entries (16 bytes each)
                for (int i = 0; i < sizes.Length; i++) {
                    int sz = sizes[i];
                    bw.Write((byte)(sz >= 256 ? 0 : sz)); // Width
                    bw.Write((byte)(sz >= 256 ? 0 : sz)); // Height
                    bw.Write((byte)0); // Color palette
                    bw.Write((byte)0); // Reserved
                    bw.Write((ushort)1); // Color planes
                    bw.Write((ushort)32); // Bits per pixel
                    bw.Write((uint)imagesData[i].Length); // Image size in bytes
                    bw.Write((uint)offset); // Offset

                    offset += imagesData[i].Length;
                }

                // Image payloads
                for (int i = 0; i < sizes.Length; i++) {
                    bw.Write(imagesData[i]);
                }
            }
        }
    }
}
"@

Add-Type -TypeDefinition $csharpCode -ReferencedAssemblies System.Drawing

[IconBuilder]::BuildIco($srcPath, $icoPath, @(16, 32, 48, 256))

$fi = Get-Item $icoPath
Write-Host "Successfully generated '$icoPath' ($($fi.Length) bytes) with sizes 16x16, 32x32, 48x48, 256x256." -ForegroundColor Green
