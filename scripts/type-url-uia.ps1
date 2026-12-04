Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$p = Get-Process lumicatch -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { Write-Error "NO WINDOW"; exit 1 }
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Win {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern void keybd_event(byte b, byte s, uint f, IntPtr ex);
}
"@
[Win]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 800
$root = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
$cond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, [System.Windows.Automation.ControlType]::Edit)
$edit = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
if (-not $edit) { Write-Output "NO EDIT"; exit 1 }
$edit.SetFocus()
Start-Sleep -Milliseconds 300
$wsh = New-Object -ComObject WScript.Shell
$wsh.SendKeys("^a")
Start-Sleep -Milliseconds 100
$wsh.SendKeys("{DEL}")
Start-Sleep -Milliseconds 100
$url = $args[0]
$wsh.SendKeys($url)
Start-Sleep -Milliseconds 800
[Win]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Win]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Start-Sleep -Milliseconds 2000
[Win]::keybd_event(13, 0, 0, [IntPtr]::Zero)
[Win]::keybd_event(13, 0, 2, [IntPtr]::Zero)
Start-Sleep -Milliseconds 1000
Write-Output "done: typed $url + Enter x2"
