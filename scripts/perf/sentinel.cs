// Diagnostic HWND surface read only. PrintWindow is NOT visible display/scanout proof.
// No desktop DC, screenshot, other-window capture, focus, or persisted image.
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
public static class Tty7PerfSentinel {
    [DllImport("user32.dll")] static extern bool IsWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateBitmap(int width, int height, uint planes, uint bitsPerPixel, IntPtr bits);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr value);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr value);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);
    [DllImport("gdi32.dll")] static extern bool SetViewportOrgEx(IntPtr dc, int x, int y, IntPtr previous);
    [DllImport("gdi32.dll")] static extern bool PatBlt(IntPtr dc, int x, int y, int width, int height, uint operation);
    public class Sample {
        public string evidence_source = "printwindow_offscreen_surface";
        public bool proves_visible_display = false;
        public long qpc_before, qpc_after;
        public bool print_succeeded, locator_valid, bits_valid;
        public int? sentinel_revision;
        public uint[] cell_colors;
    }
    public static Sample Read(long handle, uint pid, double originX, double originY, double scale) {
        // Revalidate the exact owner/title/visibility for every sample.
        var hwnd = new IntPtr(handle); uint actualPid;
        GetWindowThreadProcessId(hwnd, out actualPid);
        var title = new StringBuilder(1024); GetWindowText(hwnd, title, title.Capacity);
        if (!IsWindow(hwnd) || actualPid != pid || !IsWindowVisible(hwnd) || IsIconic(hwnd) ||
            !title.ToString().StartsWith("[tty7-perf isolated]", StringComparison.Ordinal))
            throw new ArgumentException("Only the explicit visible isolated test HWND may be read.");
        if (double.IsNaN(scale) || double.IsInfinity(scale) || scale <= 0 || scale > 8 ||
            double.IsNaN(originX) || double.IsInfinity(originX) || originX < 0 || originX > 16384 ||
            double.IsNaN(originY) || double.IsInfinity(originY) || originY < 0 || originY > 16384)
            throw new ArgumentException("Invalid explicit client sentinel origin/scale.");
        int width = (int)Math.Ceiling(208 * scale), height = (int)Math.Ceiling(8 * scale);
        int left = (int)Math.Round(originX * scale), top = (int)Math.Round(originY * scale);
        IntPtr dc = CreateCompatibleDC(IntPtr.Zero), bitmap = IntPtr.Zero, previous = IntPtr.Zero;
        if (dc == IntPtr.Zero) throw new Exception("CreateCompatibleDC failed.");
        try {
            // Allocate only the sentinel strip, without acquiring any desktop DC.
            bitmap = CreateBitmap(width, height, 1, 32, IntPtr.Zero);
            if (bitmap == IntPtr.Zero) throw new Exception("CreateBitmap failed.");
            previous = SelectObject(dc, bitmap);
            if (previous == IntPtr.Zero || previous == new IntPtr(-1)) throw new Exception("SelectObject failed.");
            PatBlt(dc, 0, 0, width, height, 0x00000042); // BLACKNESS
            SetViewportOrgEx(dc, -left, -top, IntPtr.Zero);
            var result = new Sample { qpc_before = Stopwatch.GetTimestamp() };
            result.print_succeeded = PrintWindow(new IntPtr(handle), dc, 3); // PW_CLIENTONLY | PW_RENDERFULLCONTENT
            result.qpc_after = Stopwatch.GetTimestamp();
            SetViewportOrgEx(dc, 0, 0, IntPtr.Zero);
            var colors = new uint[26];
            for (int i = 0; i < colors.Length; ++i)
                colors[i] = GetPixel(dc, (int)Math.Floor((i * 8 + 4) * scale), (int)Math.Floor(4 * scale));
            result.cell_colors = colors;
            result.locator_valid = result.print_succeeded && colors[0] == 0xffffff && colors[1] == 0;
            bool valid = result.locator_valid; int revision = 0;
            for (int i = 2; i < 26; ++i) {
                valid &= colors[i] == 0 || colors[i] == 0xffffff;
                if (colors[i] == 0xffffff) revision |= 1 << (i - 2);
            }
            result.bits_valid = valid;
            if (valid) result.sentinel_revision = revision;
            return result;
        } finally {
            if (previous != IntPtr.Zero && previous != new IntPtr(-1)) SelectObject(dc, previous);
            if (bitmap != IntPtr.Zero) DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}
