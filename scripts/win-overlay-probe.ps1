param(
  [Parameter(Mandatory = $true)][int]$ProcessId,
  [Parameter(Mandatory = $true)][string]$TitleB64,
  [string]$OutFile = ''
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class Win32Probe {
  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder sb, int max);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextLengthW(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] public static extern IntPtr GetWindowLongPtrW(IntPtr hWnd, int index);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern IntPtr MonitorFromWindow(IntPtr hWnd, uint flags);
  [DllImport("user32.dll")] public static extern bool GetMonitorInfoW(IntPtr hMonitor, ref MONITORINFO info);
  [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT pt);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);

  public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  public struct POINT { public int X; public int Y; }
  public struct MONITORINFO { public int cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags; }

  public static IntPtr FindByTitle(uint pid, string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows(delegate(IntPtr h, IntPtr l) {
      uint wpid;
      GetWindowThreadProcessId(h, out wpid);
      if (wpid == pid) {
        int len = GetWindowTextLengthW(h);
        if (len > 0) {
          var sb = new StringBuilder(len + 1);
          GetWindowTextW(h, sb, sb.Capacity);
          if (sb.ToString() == title) { found = h; return false; }
        }
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static string[] TitlesOf(uint pid) {
    var list = new List<string>();
    EnumWindows(delegate(IntPtr h, IntPtr l) {
      uint wpid;
      GetWindowThreadProcessId(h, out wpid);
      if (wpid == pid) {
        int len = GetWindowTextLengthW(h);
        if (len > 0) {
          var sb = new StringBuilder(len + 1);
          GetWindowTextW(h, sb, sb.Capacity);
          list.Add(Convert.ToBase64String(Encoding.UTF8.GetBytes(sb.ToString())));
        }
      }
      return true;
    }, IntPtr.Zero);
    return list.ToArray();
  }
}
"@

[void][Win32Probe]::SetProcessDPIAware()
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}

$title = [System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String($TitleB64))
$hwnd = [Win32Probe]::FindByTitle([uint32]$ProcessId, $title)
$result = [ordered]@{
  found = ($hwnd -ne [IntPtr]::Zero)
  visible = $false
  hwnd = $hwnd.ToInt64()
  rect = $null
  exStyle = $null
  flags = $null
  foreground = ([Win32Probe]::GetForegroundWindow()).ToInt64()
  monitor = $null
  windowFromPoint = $null
  shotSaved = $false
  shotError = $null
  titlesB64 = [Win32Probe]::TitlesOf([uint32]$ProcessId)
}

if ($hwnd -ne [IntPtr]::Zero) {
  $result.visible = [Win32Probe]::IsWindowVisible($hwnd)
  $rect = New-Object Win32Probe+RECT
  [void][Win32Probe]::GetWindowRect($hwnd, [ref]$rect)
  $result.rect = [ordered]@{
    left = $rect.Left
    top = $rect.Top
    right = $rect.Right
    bottom = $rect.Bottom
    width = ($rect.Right - $rect.Left)
    height = ($rect.Bottom - $rect.Top)
  }
  $ex = [Win32Probe]::GetWindowLongPtrW($hwnd, -20).ToInt64()
  $result.exStyle = ('0x{0:X8}' -f $ex)
  $result.flags = [ordered]@{
    topmost = (($ex -band 0x8) -ne 0)
    toolwindow = (($ex -band 0x80) -ne 0)
    appwindow = (($ex -band 0x40000) -ne 0)
    layered = (($ex -band 0x80000) -ne 0)
    noactivate = (($ex -band 0x8000000) -ne 0)
    transparent = (($ex -band 0x20) -ne 0)
  }
  $monitor = [Win32Probe]::MonitorFromWindow($hwnd, 2)
  if ($monitor -ne [IntPtr]::Zero) {
    $info = New-Object Win32Probe+MONITORINFO
    $info.cbSize = [System.Runtime.InteropServices.Marshal]::SizeOf([type][Win32Probe+MONITORINFO])
    if ([Win32Probe]::GetMonitorInfoW($monitor, [ref]$info)) {
      $result.monitor = [ordered]@{
        left = $info.rcMonitor.Left
        top = $info.rcMonitor.Top
        width = ($info.rcMonitor.Right - $info.rcMonitor.Left)
        height = ($info.rcMonitor.Bottom - $info.rcMonitor.Top)
        workLeft = $info.rcWork.Left
        workTop = $info.rcWork.Top
        workWidth = ($info.rcWork.Right - $info.rcWork.Left)
        workHeight = ($info.rcWork.Bottom - $info.rcWork.Top)
      }
    }
  }
  if ($result.visible) {
    $pt = New-Object Win32Probe+POINT
    $pt.X = [int](($rect.Left + $rect.Right) / 2)
    $pt.Y = [int](($rect.Top + $rect.Bottom) / 2)
    $hit = [Win32Probe]::WindowFromPoint($pt)
    $result.windowFromPoint = [ordered]@{
      hwnd = $hit.ToInt64()
      isOverlay = ($hit -eq $hwnd)
    }
  }
  if ($OutFile -ne '') {
    $w = $rect.Right - $rect.Left
    $h = $rect.Bottom - $rect.Top
    if ($w -gt 0 -and $h -gt 0) {
      $dir = Split-Path -Parent $OutFile
      if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
      $bmp = New-Object System.Drawing.Bitmap $w, $h
      $g = [System.Drawing.Graphics]::FromImage($bmp)
      $hdc = $g.GetHdc()
      try {
        $ok = [Win32Probe]::PrintWindow($hwnd, $hdc, 2)
        $result.shotSaved = $ok
        if (-not $ok) { $result.shotError = 'PrintWindow returned false' }
      } catch {
        $result.shotError = $_.Exception.Message
      } finally {
        $g.ReleaseHdc($hdc)
        $g.Dispose()
      }
      if ($result.shotSaved) {
        # PrintWindow 对分层透明窗口可能返回 true 但截得全透明空白图，
        # 这时改为抓取屏幕上浮窗实际显示的区域，作为给用户看的验证截图。
        $blank = $true
        try {
          for ($sy = 0; $sy -lt $h -and $blank; $sy += 4) {
            for ($sx = 0; $sx -lt $w; $sx += 4) {
              if ($bmp.GetPixel($sx, $sy).A -ne 0) { $blank = $false; break }
            }
          }
        } catch { }
        if ($blank) {
          $bmp.Dispose()
          # 用不带 alpha 的 32bppRgb：GDI  BitBlt 得到像素的 alpha 恒为 0，直接存 ARGB 会变全透明。
          $bmp = New-Object System.Drawing.Bitmap $w, $h, ([System.Drawing.Imaging.PixelFormat]::Format32bppRgb)
          $sg = [System.Drawing.Graphics]::FromImage($bmp)
          try {
            $sg.CopyFromScreen([int]$rect.Left, [int]$rect.Top, 0, 0, (New-Object System.Drawing.Size $w, $h))
          } finally {
            $sg.Dispose()
          }
        }
        $bmp.Save($OutFile, [System.Drawing.Imaging.ImageFormat]::Png)
      }
      $bmp.Dispose()
    }
  }
}

$result | ConvertTo-Json -Depth 6 -Compress
