# Drives the Tauri app's smart bar via Windows UI Automation: finds
# the edit control inside the main window, sets its value, and
# triggers the Enter key. More reliable than SendKeys for Chromium
# webview controls.
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Win {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern void keybd_event(byte b, byte s, uint f, IntPtr ex);
}
"@
$p = Get-Process lumicatch -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { Write-Error "NO WINDOW"; exit 1 }
[Win]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 800
# Type the URL character by character via SendKeys (the webview's input
# receives keyboard events this way once the window is foreground).
$wsh = New-Object -ComObject WScript.Shell
$url = $args[0]
# SendKeys uses special chars; escape them by wrapping in braces where
# needed (https:// uses / and : which are fine; no special SendKeys chars
# in a typical URL except + ^ % ~ ( ) { } — fixture URLs avoid those).
$wsh.SendKeys($url)
Start-Sleep -Milliseconds 500
# Enter
[Win]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Win]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Start-Sleep -Milliseconds 200
# Enter again to trigger collect (if first Enter only previewed)
[Win]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Win]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Write-Output "typed $url + Enter x2"
