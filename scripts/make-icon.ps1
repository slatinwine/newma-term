# 生成 1024 应用图标（Tokyo Night >_ 提示符）供 tauri icon 使用
# 注意：PS5.1 的 New-Object 解析不了部分 .ctor 重载，一律用 [Type]::new()
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

try {
  $size = 1024
  $bmp = [System.Drawing.Bitmap]::new($size, $size)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias

  # 圆角底板：#1a1b26（应用背景色）
  $brush = [System.Drawing.SolidBrush]::new([System.Drawing.Color]::FromArgb(255, 26, 27, 38))
  $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
  $r = 180; $w = $size
  $path.AddArc(0, 0, $r, $r, 180, 90)
  $path.AddArc($w - $r, 0, $r, $r, 270, 90)
  $path.AddArc($w - $r, $w - $r, $r, $r, 0, 90)
  $path.AddArc(0, $w - $r, $r, $r, 90, 90)
  $path.CloseFigure()
  $g.FillPath($brush, $path)

  # 描边：#292e42（应用边框色）
  $pen = [System.Drawing.Pen]::new([System.Drawing.Color]::FromArgb(255, 41, 46, 66), 14)
  $g.DrawPath($pen, $path)

  # ">_" 提示符：> 两段圆头粗线（蓝 #7aa2f7），_ 横条（绿 #9ece6a）
  $blue = [System.Drawing.Pen]::new([System.Drawing.Color]::FromArgb(255, 122, 162, 247), 96)
  $blue.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
  $blue.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
  $g.DrawLine($blue, 300, 330, 540, 512)
  $g.DrawLine($blue, 300, 694, 540, 512)

  $green = [System.Drawing.SolidBrush]::new([System.Drawing.Color]::FromArgb(255, 158, 206, 106))
  $g.FillRectangle($green, 590, 640, 230, 58)

  $out = 'D:\Git\newma-term\src-tauri\icons\icon-src.png'
  $bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
  $g.Dispose(); $bmp.Dispose()

  # 校验：输出必须非空且非纯色（防止再拿空白图生成整套图标）
  $check = [System.Drawing.Bitmap]::new($out)
  $c1 = $check.GetPixel(100, 100); $c2 = $check.GetPixel(400, 420); $c3 = $check.GetPixel(700, 660)
  $check.Dispose()
  if ($c1.Equals($c2) -and $c2.Equals($c3)) { throw "输出疑似纯色/空白，中止" }
  Write-Output "icon -> $out (samples: $($c1.Name)/$($c2.Name)/$($c3.Name))"
} catch {
  Write-Output "FAILED: $_"
  exit 1
}
