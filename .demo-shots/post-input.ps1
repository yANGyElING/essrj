param(
    [long]$Handle,
    [int]$X,
    [int]$Y,
    [string]$Key,
    [int]$Clicks = 1
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class M {
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
}
'@
$h = [IntPtr]$Handle
if ($X -ge 0 -and $Y -ge 0) {
  $lp = [IntPtr](($Y -shl 16) -bor ($X -band 0xFFFF))
  [M]::PostMessage($h, 0x0200, [IntPtr]0, $lp) | Out-Null
  Start-Sleep -Milliseconds 40
  [M]::PostMessage($h, 0x0201, [IntPtr]1, $lp) | Out-Null
  Start-Sleep -Milliseconds 60
  [M]::PostMessage($h, 0x0202, [IntPtr]0, $lp) | Out-Null
  if ($Clicks -ge 2) {
    Start-Sleep -Milliseconds 80
    [M]::PostMessage($h, 0x0201, [IntPtr]1, $lp) | Out-Null
    Start-Sleep -Milliseconds 60
    [M]::PostMessage($h, 0x0202, [IntPtr]0, $lp) | Out-Null
  }
  Write-Host "clicked $X,$Y x$Clicks"
}
if ($Key) {
  $vk = [byte][char]$Key.ToUpper()
  [M]::PostMessage($h, 0x0100, [IntPtr]$vk, [IntPtr]0x00000001) | Out-Null
  Start-Sleep -Milliseconds 30
  [M]::PostMessage($h, 0x0101, [IntPtr]$vk, [IntPtr]0xC0000001) | Out-Null
  Write-Host "key $Key"
}
