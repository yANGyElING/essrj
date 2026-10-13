// Only queries the explicitly supplied test window. Does not move/focus it.
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class Tty7PerfMonitorV2 {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    public struct MONITORINFOEX {
        public int Size; public RECT Monitor, Work; public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string Device;
    }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    public struct DEVMODE {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string DeviceName;
        public ushort SpecVersion, DriverVersion, Size, DriverExtra;
        public uint Fields; public int PositionX, PositionY; public uint Orientation, FixedOutput;
        public short Color, Duplex, YResolution, TTOption, Collate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string FormName;
        public ushort LogPixels; public uint BitsPerPel, Width, Height, DisplayFlags, Frequency;
        public uint ICMMethod, ICMIntent, MediaType, DitherType, Reserved1, Reserved2, PanningWidth, PanningHeight;
    }
    public class Info {
        public string Device, WindowTitle;
        public bool Visible, Minimized;
        public int Left, Top, Width, Height;
        public int WindowLeft, WindowTop, WindowWidth, WindowHeight, ClientWidth, ClientHeight;
        public bool Foreground;
        public string CoordinateSpace;
        public uint NativeRefreshHzInteger, Dpi, ProcessId;
        public uint RefreshNumerator, RefreshDenominator;
        public double NativeRefreshHz;
    }
    [StructLayout(LayoutKind.Sequential)] struct LUID { public uint Low; public int High; }
    [StructLayout(LayoutKind.Sequential)] struct SourceInfo { public LUID Adapter; public uint Id, ModeIndex, Flags; }
    [StructLayout(LayoutKind.Sequential)] struct TargetInfo {
        public LUID Adapter; public uint Id, ModeIndex, Technology, Rotation, Scaling;
        public uint RefreshNumerator, RefreshDenominator, ScanlineOrdering;
        public int Available; public uint Flags;
    }
    [StructLayout(LayoutKind.Sequential)] struct PathInfo { public SourceInfo Source; public TargetInfo Target; public uint Flags; }
    [StructLayout(LayoutKind.Explicit, Size=64)] struct ModeInfo { [FieldOffset(0)] public uint Type; }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct SourceName {
        public uint Type, Size; public LUID Adapter; public uint Id;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string Device;
    }
    [DllImport("user32.dll")] static extern int GetDisplayConfigBufferSizes(uint flags, out uint paths, out uint modes);
    [DllImport("user32.dll")] static extern int QueryDisplayConfig(uint flags, ref uint paths, [Out] PathInfo[] pathInfo, ref uint modes, [Out] ModeInfo[] modeInfo, IntPtr topology);
    [DllImport("user32.dll", EntryPoint="DisplayConfigGetDeviceInfo")] static extern int GetSourceName(ref SourceName request);
    static TargetInfo ReadRefresh(string device) {
        // Retry ERROR_INSUFFICIENT_BUFFER if display configuration changes between calls.
        for (int attempt=0; attempt<3; ++attempt) {
            uint paths, modes;
            int error = GetDisplayConfigBufferSizes(2, out paths, out modes); // QDC_ONLY_ACTIVE_PATHS
            if (error != 0) throw new Exception("GetDisplayConfigBufferSizes: " + error);
            var pathInfo = new PathInfo[paths]; var modeInfo = new ModeInfo[modes];
            error = QueryDisplayConfig(2, ref paths, pathInfo, ref modes, modeInfo, IntPtr.Zero);
            if (error == 122) continue;
            if (error != 0) throw new Exception("QueryDisplayConfig: " + error);
            TargetInfo found = new TargetInfo(); int matches=0;
            for (int i=0; i<paths; ++i) {
                var name = new SourceName { Type=1, Size=(uint)Marshal.SizeOf(typeof(SourceName)), Adapter=pathInfo[i].Source.Adapter, Id=pathInfo[i].Source.Id };
                if (GetSourceName(ref name) != 0 || name.Device != device) continue;
                found = pathInfo[i].Target; ++matches;
            }
            if (matches != 1 || found.RefreshNumerator == 0 || found.RefreshDenominator == 0)
                throw new Exception("Target monitor has ambiguous/missing active refresh path (including cloned displays).");
            return found;
        }
        throw new Exception("Display configuration changed repeatedly.");
    }
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr monitor, ref MONITORINFOEX info);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettings(string device, int mode, ref DEVMODE settings);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    public static Info Read(long handle, uint expectedPid) {
        var previous = SetThreadDpiAwarenessContext(new IntPtr(-4)); // PER_MONITOR_AWARE_V2
        if (previous == IntPtr.Zero) throw new Exception("Cannot establish physical-pixel monitor query context.");
        try { return ReadPhysical(handle, expectedPid); }
        finally { SetThreadDpiAwarenessContext(previous); }
    }
    static Info ReadPhysical(long handle, uint expectedPid) {
        var hwnd = new IntPtr(handle);
        uint pid;
        if (!IsWindow(hwnd)) throw new ArgumentException("Test HWND is not a window.");
        GetWindowThreadProcessId(hwnd, out pid);
        if (pid != expectedPid) throw new ArgumentException("Test HWND does not belong to test PID.");
        var title = new StringBuilder(1024);
        GetWindowText(hwnd, title, title.Capacity);
        if (!title.ToString().StartsWith("[tty7-perf isolated]", StringComparison.Ordinal))
            throw new ArgumentException("Only a HWND titled [tty7-perf isolated] may be traced.");
        if (!IsWindowVisible(hwnd) || IsIconic(hwnd)) throw new ArgumentException("Isolated test HWND must be visible and not minimized.");
        var monitor = MonitorFromWindow(hwnd, 0); // Fail if not on any monitor.
        var info = new MONITORINFOEX(); info.Size = Marshal.SizeOf(typeof(MONITORINFOEX));
        if (monitor == IntPtr.Zero || !GetMonitorInfo(monitor, ref info)) throw new Exception("Cannot determine test window monitor.");
        var mode = new DEVMODE(); mode.Size = (ushort)Marshal.SizeOf(typeof(DEVMODE));
        if (!EnumDisplaySettings(info.Device, -1, ref mode)) throw new Exception("Cannot read target monitor mode.");
        var refresh = ReadRefresh(info.Device);
        RECT outer, client;
        if (!GetWindowRect(hwnd, out outer) || !GetClientRect(hwnd, out client))
            throw new Exception("Cannot read isolated window geometry.");
        return new Info { Device=info.Device, WindowTitle=title.ToString(), Visible=true, Minimized=false,
            Left=info.Monitor.Left, Top=info.Monitor.Top,
            Width=info.Monitor.Right-info.Monitor.Left, Height=info.Monitor.Bottom-info.Monitor.Top,
            WindowLeft=outer.Left, WindowTop=outer.Top, WindowWidth=outer.Right-outer.Left,
            WindowHeight=outer.Bottom-outer.Top, ClientWidth=client.Right-client.Left, ClientHeight=client.Bottom-client.Top,
            Foreground=GetForegroundWindow()==hwnd, CoordinateSpace="physical pixels (thread PER_MONITOR_AWARE_V2; restored after query)",
            NativeRefreshHzInteger=mode.Frequency, Dpi=GetDpiForWindow(hwnd), ProcessId=pid,
            RefreshNumerator=refresh.RefreshNumerator, RefreshDenominator=refresh.RefreshDenominator,
            NativeRefreshHz=(double)refresh.RefreshNumerator/refresh.RefreshDenominator };
    }
}
