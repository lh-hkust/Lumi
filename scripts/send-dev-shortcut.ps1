Add-Type @"
using System;
using System.Runtime.InteropServices;
public class SI {
  [StructLayout(LayoutKind.Sequential)]
  public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Explicit)]
  public struct INPUT { [FieldOffset(0)] public int type; [FieldOffset(8)] public KEYBDINPUT ki; }
  [DllImport("user32.dll")] public static extern uint SendInput(uint n, INPUT[] p, int cb);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public const int INPUT_KEYBOARD = 1;
  public const uint KEYEVENTF_KEYUP = 0x0002;
}
"@
[SI]::SetProcessDPIAware() | Out-Null
$p = Get-Process lumicatch -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { Write-Error "NO WINDOW"; exit 1 }
[SI]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 1000
# Ctrl=17 Shift=16 P=80
$sz = [System.Runtime.InteropServices.Marshal]::SizeOf([SI+INPUT])
function KeyDown($vk) {
  $inputs = New-Object 'SI+INPUT[]' 1
  $inputs[0].type = [SI]::INPUT_KEYBOARD
  $inputs[0].ki.wVk = $vk
  $inputs[0].ki.dwFlags = 0
  [SI]::SendInput(1, $inputs, $sz) | Out-Null
}
function KeyUp($vk) {
  $inputs = New-Object 'SI+INPUT[]' 1
  $inputs[0].type = [SI]::INPUT_KEYBOARD
  $inputs[0].ki.wVk = $vk
  $inputs[0].ki.dwFlags = [SI]::KEYEVENTF_KEYUP
  [SI]::SendInput(1, $inputs, $sz) | Out-Null
}
KeyDown(17) # Ctrl
Start-Sleep -Milliseconds 50
KeyDown(16) # Shift
Start-Sleep -Milliseconds 50
KeyDown(80) # P
Start-Sleep -Milliseconds 50
KeyUp(80)
Start-Sleep -Milliseconds 50
KeyUp(16)
Start-Sleep -Milliseconds 50
KeyUp(17)
Write-Output "sent Ctrl+Shift+P"
