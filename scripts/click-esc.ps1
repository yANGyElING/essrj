param(
    [int]$X,
    [int]$Y
)
$ErrorActionPreference = 'Stop'
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Win32Input {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  public const uint LEFTDOWN = 0x0002, LEFTUP = 0x0004;
  public const byte VK_ESCAPE = 0x1B;
  public const uint KEYUP = 0x0002;
}
'@
[Win32Input]::SetCursorPos($X, $Y) | Out-Null
Start-Sleep -Milliseconds 120
[Win32Input]::mouse_event([Win32Input]::LEFTDOWN, 0, 0, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 60
[Win32Input]::mouse_event([Win32Input]::LEFTUP, 0, 0, 0, [UIntPtr]::Zero)
Write-Host "clicked $X,$Y"
