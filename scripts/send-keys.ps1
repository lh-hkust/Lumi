Add-Type @"
using System;
using System.Runtime.InteropServices;

public class SendInput {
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
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();

  public const int INPUT_KEYBOARD = 1;
  public const uint KEYEVENTF_KEYUP = 0x0002;

  public static void KeyDown(ushort vk) {
    var inputs = new INPUT[1];
    inputs[0].type = INPUT_KEYBOARD;
    inputs[0].ki.wVk = vk;
    inputs[0].ki.dwFlags = 0;
    SendInput(1, inputs, Marshal.SizeOf(inputs[0]));
  }
  public static void KeyUp(ushort vk) {
    var inputs = new INPUT[1];
    inputs[0].type = INPUT_KEYBOARD;
    inputs[0].ki.wVk = vk;
    inputs[0].ki.dwFlags = KEYEVENTF_KEYUP;
    SendInput(1, inputs, Marshal.SizeOf(inputs[0]));
  }
  public static void Combo(params ushort[] keys) {
    foreach (var k in keys) KeyDown(k);
    for (int i = keys.Length - 1; i >= 0; i--) KeyUp(keys[i]);
  }
}
"@
[SendInput]::SetProcessDPIAware() | Out-Null
$p = Get-Process lumicatch -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { Write-Error "NO WINDOW"; exit 1 }
[SendInput]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 800
# Ctrl=17, Shift=16, I=73
[SendInput]::Combo(17, 16, 73)
Write-Output "sent Ctrl+Shift+I via SendInput"
