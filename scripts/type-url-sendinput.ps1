# Types text into the Tauri app's focused input field using SendInput
# (the most reliable keyboard simulation API on Windows — it goes
# through the full input stack, so Chromium WebView2 receives real
# keyboard events that trigger React's onKeyDown/onChange).
Add-Type @"
using System;
using System.Runtime.InteropServices;

public class Input {
  [StructLayout(LayoutKind.Sequential)]
  public struct KEYBDINPUT {
    public ushort wVk;
    public ushort wScan;
    public uint dwFlags;
    public uint time;
    public IntPtr dwExtraInfo;
  }

  [StructLayout(LayoutKind.Explicit)]
  public struct INPUT {
    [FieldOffset(0)] public int type;
    [FieldOffset(8)] public KEYBDINPUT ki;
  }

  [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] p, int cb);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern void keybd_event(byte b, byte s, uint f, IntPtr ex);

  public struct RECT { public int Left, Top, Right, Bottom; }

  public const int INPUT_KEYBOARD = 1;
  public const uint KEYEVENTF_UNICODE = 0x0004;
  public const uint KEYEVENTF_KEYUP = 0x0002;
}
"@
[Input]::SetProcessDPIAware() | Out-Null

$p = Get-Process lumicatch -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { Write-Error "NO WINDOW"; exit 1 }
[Input]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 800

# Click on the input field area (upper part of main content, left side)
$r = New-Object Input+RECT
[Input]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
# Click roughly where the input is (left third, ~80px from top of content)
$clickX = $r.Left + 280
$clickY = $r.Top + 80
# Mouse click via SendInput
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Mouse {
  [StructLayout(LayoutKind.Sequential)]
  public struct MOUSEINPUT {
    public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo;
  }
  [StructLayout(LayoutKind.Explicit)]
  public struct MINPUT {
    [FieldOffset(0)] public int type;
    [FieldOffset(8)] public MOUSEINPUT mi;
  }
  [DllImport("user32.dll")] public static extern uint SendInput(uint n, MINPUT[] p, int cb);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  public const int INPUT_MOUSE = 0;
  public const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
  public const uint MOUSEEVENTF_LEFTUP = 0x0004;
  public const uint MOUSEEVENTF_ABSOLUTE = 0x8000;
}
"@
[Mouse]::SetCursorPos($clickX, $clickY) | Out-Null
Start-Sleep -Milliseconds 200
$down = New-Object Mouse+MINPUT
$down.type = [Mouse]::INPUT_MOUSE
$down.mi.dwFlags = [Mouse]::MOUSEEVENTF_LEFTDOWN
$up = New-Object Mouse+MINPUT
$up.type = [Mouse]::INPUT_MOUSE
$up.mi.dwFlags = [Mouse]::MOUSEEVENTF_LEFTUP
[Mouse]::SendInput(2, @($down, $up), [System.Runtime.InteropServices.Marshal]::SizeOf($down)) | Out-Null
Start-Sleep -Milliseconds 500

# Select all + delete
[Input]::keybd_event(17, 0, 0, [IntPtr]::Zero) # Ctrl down
[Input]::keybd_event(65, 0, 0, [IntPtr]::Zero) # A down
[Input]::keybd_event(65, 0, 2, [IntPtr]::Zero) # A up
[Input]::keybd_event(17, 0, 2, [IntPtr]::Zero) # Ctrl up
Start-Sleep -Milliseconds 100
[Input]::keybd_event(46, 0, 0, [IntPtr]::Zero) # Delete down
[Input]::keybd_event(46, 0, 2, [IntPtr]::Zero) # Delete up
Start-Sleep -Milliseconds 200

# Type each character of the URL via Unicode key events
$url = $args[0]
foreach ($ch in $url.ToCharArray()) {
  $inputs = @()
  $down = New-Object Input+INPUT
  $down.type = [Input]::INPUT_KEYBOARD
  $down.ki.wVk = 0
  $down.ki.wScan = [uint16]$ch
  $down.ki.dwFlags = [Input]::KEYEVENTF_UNICODE
  $up = New-Object Input+INPUT
  $up.type = [Input]::INPUT_KEYBOARD
  $up.ki.wVk = 0
  $up.ki.wScan = [uint16]$ch
  $up.ki.dwFlags = [Input]::KEYEVENTF_UNICODE -bor [Input]::KEYEVENTF_KEYUP
  [Input]::SendInput(2, @($down, $up), [System.Runtime.InteropServices.Marshal]::SizeOf($down)) | Out-Null
  Start-Sleep -Milliseconds 30
}
Start-Sleep -Milliseconds 500

# Press Enter
[Input]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Input]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Start-Sleep -Milliseconds 2000

# Press Enter again (to collect if preview already resolved)
[Input]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Input]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Write-Output "typed $url + Enter x2"
