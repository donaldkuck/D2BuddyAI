// Windows desktop adapter for the same UTF-8 line stream as Overlay.m.
// Keep compatible with the .NET Framework compiler included with Windows.
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using System.Windows.Forms;

sealed class Overlay : Form {
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();

    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out NativeRect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr window, uint flags);
    [DllImport("shcore.dll")] static extern int GetDpiForMonitor(IntPtr monitor, int type, out uint x, out uint y);
    [StructLayout(LayoutKind.Sequential)]
    struct NativeRect { public int left, top, right, bottom; }
    static bool perMonitor;
    bool compact;
    float systemScale;

    const int PassThrough = 0x20 | 0x80000 | 0x08000000 | 0x80; // transparent, layered, noactivate, toolwindow
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get { var p = base.CreateParams; p.ExStyle |= PassThrough; return p; }
    }

    public sealed class Frame {
        public string clock, advice, outlook, goal;
        public bool compact;
        public Frame() {}
    }
    readonly JavaScriptSerializer json = new JavaScriptSerializer();
    readonly Stopwatch age = new Stopwatch();
    readonly Color mint = Color.FromArgb(112,235,199);
    readonly Color muted = Color.FromArgb(176,196,214);
    readonly object gate = new object();
    Frame pending, latest;
    bool hidden, done, leftSide, forceCompact;
    static readonly double[] Opacities = { .70, .55, .90 };
    int opacityStep;
    readonly bool largeFont = Environment.GetEnvironmentVariable("D2_PANEL_FONT")=="1";
    float scale;

    Overlay() {
        FormBorderStyle = FormBorderStyle.None;
        ShowInTaskbar = false;
        StartPosition = FormStartPosition.Manual;
        TopMost = true;
        BackColor = Color.FromArgb(12,22,33);
        leftSide = Environment.GetEnvironmentVariable("D2_PANEL_SIDE")=="1";
        if (!int.TryParse(Environment.GetEnvironmentVariable("D2_PANEL_ALPHA"),out opacityStep) ||
            opacityStep < 0 || opacityStep >= Opacities.Length) opacityStep=0;
        Opacity = Opacities[opacityStep];
        DoubleBuffered = true;
        using (var g = CreateGraphics()) systemScale = scale = g.DpiX / 96f;
        ClientSize = new Size((int)(308*scale), (int)(218*scale));
    }

    void Receive(string line) {
        lock (gate) {
            switch (line) {
                case "toggle": hidden = !hidden; return;
                case "side": leftSide = !leftSide; return;
                case "compact": forceCompact = !forceCompact; return;
                case "opacity": opacityStep = (opacityStep + 1) % 3; return;
            }
        }
        Frame f;
        try { f = json.Deserialize<Frame>(line); }
        catch (ArgumentException) { return; }
        catch (InvalidOperationException) { return; }
        if (f == null || f.clock == null || f.advice == null || f.outlook == null || f.goal == null) return;
        lock (gate) { pending = f; age.Restart(); }
    }

    void ReadPipe() {
        try {
            using (var reader = new StreamReader(Console.OpenStandardInput(), Encoding.UTF8)) {
                string line;
                while ((line = reader.ReadLine()) != null) Receive(line);
            }
        } catch (IOException) {}
        finally { lock (gate) done = true; }
    }

    static bool IsDota(IntPtr window) {
        uint pid;
        if (window == IntPtr.Zero || GetWindowThreadProcessId(window, out pid) == 0) return false;
        try {
            using (var p = Process.GetProcessById((int)pid))
                return String.Equals(p.ProcessName, "dota2", StringComparison.OrdinalIgnoreCase);
        } catch (ArgumentException) { return false; }
          catch (InvalidOperationException) { return false; }
          catch (System.ComponentModel.Win32Exception) { return false; }
    }

    Rectangle Placement(Rectangle area, float ratio, out bool small) {
        float w = area.Width / ratio, h = area.Height / ratio;
        small = forceCompact || (!stale && latest != null && latest.compact) || w < 1280 || h < 800;
        if (w < 640 || h < 360) return Rectangle.Empty;
        return new Rectangle(leftSide ? area.Left + (int)Math.Round(18 * ratio) : area.Right - (int)Math.Round(326 * ratio),
            area.Top + (int)Math.Round(Math.Max(52, h * .09) * ratio),
            (int)Math.Round(308 * ratio), (int)Math.Round((small ? 112 : 218) * ratio));
    }

    Rectangle GameBounds(IntPtr front) {
        NativeRect client;
        var origin = new Point();
        if (!GetClientRect(front, out client) || !ClientToScreen(front, ref origin)) return Rectangle.Empty;
        var area = Rectangle.Intersect(Screen.FromHandle(front).WorkingArea,
            new Rectangle(origin.X, origin.Y, client.right-client.left, client.bottom-client.top));
        scale = systemScale;
        if (perMonitor) {
            uint x,y;
            if (GetDpiForMonitor(MonitorFromWindow(front, 2), 0, out x, out y) == 0 && x > 0)
                scale = x / 96f;
        }
        lock (gate) return Placement(area, scale, out compact);
    }

    bool stale;
    void Tick(object sender, EventArgs e) {
        bool hide;
        lock (gate) {
            if (done) { Application.ExitThread(); return; }
            hide = hidden;
            double alpha = Opacities[opacityStep];
            if (Math.Abs(Opacity - alpha) > .001) Opacity = alpha;
            latest = pending;
            stale = age.ElapsedMilliseconds >= 8000;
        }
        var front = GetForegroundWindow();
        if (hide || !IsDota(front)) { if (Visible) Hide(); return; }
        var next = GameBounds(front);
        if (next.IsEmpty) { if (Visible) Hide(); return; }
        if (Bounds != next) Bounds = next;
        if (!Visible) Show();
        Invalidate();
    }

    void LabelText(Graphics g, string text, Color color, int size, int x, int y, int width, int height) {
        using (var font = new Font("Microsoft YaHei UI", size, size >= 15 ? FontStyle.Bold : FontStyle.Regular, GraphicsUnit.Pixel))
        using (var brush = new SolidBrush(color))
        using (var format = new StringFormat { Trimming = StringTrimming.EllipsisCharacter, FormatFlags = StringFormatFlags.LineLimit })
        {
            g.DrawString(text, font, Brushes.Black, new RectangleF(x+1,y+1,width,height), format);
            g.DrawString(text, font, brush, new RectangleF(x,y,width,height), format);
        }
    }

    protected override void OnPaint(PaintEventArgs e) {
        base.OnPaint(e);
        var g = e.Graphics;
        g.ScaleTransform(scale,scale);
        bool live = latest != null && !stale;
        LabelText(g,"D2BUDDY",mint,12,16,13,90,22);
        LabelText(g,live ? "●  已连接   " + latest.clock : latest == null ? "○  等待推送" : "○  数据已过期",
                  live ? mint : Color.Orange,12,155,13,145,22);
        LabelText(g,live ? (latest.advice == "" ? "暂无新提醒" : latest.advice) :
                  latest == null ? "已就绪，等待对局数据" : "等待恢复连接",Color.White,largeFont ? 18 : 15,16,38,276,73);
        if (compact) return;
        LabelText(g,"局势",muted,12,16,113,36,22);
        LabelText(g,live ? (latest.outlook == "" ? "等待比赛开始" : latest.outlook) : "—",Color.White,13,54,112,239,60);
        LabelText(g,"训练",muted,12,16,175,36,22);
        LabelText(g,live ? latest.goal : "在 D2Buddy 主窗口点「本局位置」",mint,13,54,174,239,42);
    }

    public sealed class LayoutCase {
        public int width, height, dpi, panelHeight;
        public LayoutCase() {}
    }

    bool CheckLayouts() {
        var cases = json.Deserialize<LayoutCase[]>(File.ReadAllText("scripts/overlay-layout.json", Encoding.UTF8));
        if (cases.Length < 6) return false;
        foreach (var item in cases) {
            var area = new Rectangle(-2048, 120, item.width, item.height);
            scale = item.dpi / 96f;
            var next = Placement(area, scale, out compact);
            if (next.Height != (int)Math.Round(item.panelHeight * scale)) return false;
            if (next.IsEmpty) continue;
            if (!area.Contains(next) || compact != (item.panelHeight == 112)) return false;
            ClientSize = next.Size;
            using (var bmp = new Bitmap(Width,Height))
                DrawToBitmap(bmp,ClientRectangle);
        }
        var wide = new Rectangle(-1920,0,1920,1080);
        Receive("side"); Receive("compact"); Receive("opacity");
        Tick(null, EventArgs.Empty);
        var frame = Placement(wide, 1, out compact);
        if (frame.Left != -1902 || frame.Height != 112 || Math.Abs(Opacity - .55) > .01) return false;
        Receive("side"); Receive("compact"); Receive("opacity"); Receive("opacity");
        Tick(null, EventArgs.Empty);
        frame = Placement(wide, 1, out compact);
        if (!hidden || frame.Right != -18 || frame.Height != 218 || Math.Abs(Opacity - .70) >= .01) return false;
        var busy = new Frame { clock="02:16", goal="", advice="撤退", outlook="", compact=true };
        Receive(json.Serialize(busy));
        Tick(null, EventArgs.Empty);
        if (Placement(wide, 1, out compact).Height != 112) return false;
        stale = true;
        if (Placement(wide, 1, out compact).Height != 218) return false;
        Receive("compact");
        Receive(File.ReadAllText("scripts/overlay-test.json", Encoding.UTF8));
        Tick(null, EventArgs.Empty);
        if (Placement(wide, 1, out compact).Height != 112) return false;
        Receive("compact");
        return Placement(wide, 1, out compact).Height == 218;
    }

    [STAThread]
    static int Main(string[] args) {
        try { perMonitor = SetProcessDpiAwarenessContext(new IntPtr(-4)); }
        catch (EntryPointNotFoundException) {}
        if (!perMonitor) SetProcessDPIAware();
        Application.EnableVisualStyles();
        using (var panel = new Overlay())
        using (var timer = new System.Windows.Forms.Timer { Interval = 250 }) {
            if (args.Length == 1 && args[0] == "--check") {
                panel.Receive("toggle");
                panel.Receive(File.ReadAllText("scripts/overlay-test.json", Encoding.UTF8));
                panel.Tick(null, EventArgs.Empty);
                if (!panel.hidden || panel.latest == null || panel.latest.advice != "测试提醒" ||
                    panel.stale || !panel.ShowWithoutActivation || (panel.CreateParams.ExStyle & PassThrough) != PassThrough) return 1;
                return panel.CheckLayouts() ? 0 : 1;
            }
            timer.Tick += panel.Tick;
            timer.Start();
            new Thread(panel.ReadPipe) { IsBackground = true }.Start();
            Application.Run();
            return 0;
        }
    }
}
