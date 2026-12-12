# Render vector paths directly to Windows icon resources at each shell size.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
$assets = Join-Path $PSScriptRoot '..\crates\tuckpane-app\assets'
function ConvertTo-LogoFrame([int]$Size) {
  $visual = [Windows.Media.DrawingVisual]::new()
  $dc = $visual.RenderOpen()
  $dc.PushTransform([Windows.Media.ScaleTransform]::new($Size / 64.0,$Size / 64.0))
  function Add-LogoPath([string]$Color, [string]$Path) {
    $brush = [Windows.Media.SolidColorBrush]::new([Windows.Media.ColorConverter]::ConvertFromString($Color))
    $dc.DrawGeometry($brush, $null, [Windows.Media.Geometry]::Parse($Path))
  }
  Add-LogoPath '#4059C6' 'M2,27 Q2,25 4,22 L10,14 Q12,11 16,11 H48 Q52,11 54,14 L60,22 Q62,25 62,27 Z'
  Add-LogoPath '#273F9C' 'M2,27 Q2,23 6,23 H58 Q62,23 62,27 V44 Q62,51 56,51 H8 Q2,51 2,44 Z'
  Add-LogoPath '#0E1C41' 'M5,35 L7,29 Q8,26 11,26 H53 Q56,26 57,29 L59,35 Z'
  Add-LogoPath '#4C8DFF' 'M3,35 Q3,32 6,32 H58 Q61,32 61,35 V46 Q61,53 54,53 H10 Q3,53 3,46 Z'
  Add-LogoPath '#FFFFFF' 'M24,36 H40 Q41,36 41,37 V40 Q41,41 40,41 H35 V47 Q35,48 34,48 H30 Q29,48 29,47 V41 H24 Q23,41 23,40 V37 Q23,36 24,36 Z'
  $dc.Pop()
  $dc.Close()
  $bmp = [Windows.Media.Imaging.RenderTargetBitmap]::new($Size,$Size,96,96,[Windows.Media.PixelFormats]::Pbgra32)
  $bmp.Render($visual)
  $png = [Windows.Media.Imaging.PngBitmapEncoder]::new()
  $png.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bmp))
  $stream = [IO.MemoryStream]::new()
  $png.Save($stream)
  return ,$stream.ToArray()
}
$sizes = 16,20,24,32,40,48,64,96,128,256
$frames = @{}
$ico = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $assets 'TuckDesk.ico')))
try {
  $ico.Write([uint16]0)
  $ico.Write([uint16]1)
  $ico.Write([uint16]$sizes.Count)
  $offset = 6 + 16 * $sizes.Count
  foreach ($size in $sizes) {
    $frame = ConvertTo-LogoFrame $size
    $frames[$size] = $frame
    $edge = $size % 256
    $ico.Write([byte[]]@($edge,$edge,0,0))
    $ico.Write([uint16]1)
    $ico.Write([uint16]32)
    $ico.Write([int]$frame.Length)
    $ico.Write([int]$offset)
    $offset += $frame.Length
  }
  foreach ($size in $sizes) { $ico.Write([byte[]]$frames[$size]) }
  [IO.File]::WriteAllBytes((Join-Path $assets 'TuckDesk.png'), $frames[96])
} finally { $ico.Dispose() }
