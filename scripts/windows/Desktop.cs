using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Windows.Forms;

class Desktop : Form {
    readonly TextBox log = new TextBox();
    readonly Button setup, check, start;
    Process worker;
    bool live;

    Button AddButton(string title, int index, int top, Action action) {
        var button = new Button {Text=title, Left=18+index*145, Top=top, Width=136, Height=36};
        button.Click += delegate { action(); };
        Controls.Add(button);
        return button;
    }

    Desktop() {
        AutoScaleMode = AutoScaleMode.Dpi;
        Font = new Font("Microsoft YaHei UI",10);
        ClientSize = new Size(610,440);
        Text = "D2Buddy AI  ·  本地文字教练";
        StartPosition = FormStartPosition.CenterScreen;
        FormBorderStyle = FormBorderStyle.FixedSingle;
        MaximizeBox = false;
        Controls.Add(new Label {Left=20,Top=18,Width=575,Height=85,
            Text="首次使用请配置游戏连接。在 Steam 库中右键 Dota 2，打开「属性 → 通用」。\r\n在启动选项末尾用空格隔开，追加 -gamestateintegration，然后重启游戏。\r\n日常只需点击「启动教练」。关闭此窗口会停止教练。"});
        setup = AddButton("配置游戏连接",0,104,delegate {Run("--install-gsi-cfg");});
        AddButton("复制启动选项",1,104,delegate {
            try { Clipboard.SetText("-gamestateintegration"); Write("已复制，请保留原有启动选项。"); }
            catch (System.Runtime.InteropServices.ExternalException) { Write("剪贴板忙，请重试。"); }
        });
        check = AddButton("检查连接",2,104,delegate {Run("--check-gsi");});
        start = AddButton("启动教练",3,104,delegate {
            if (worker == null) Run("--watch-dota"); else Stop();
        });
        log.SetBounds(18,155,571,213);
        log.Multiline=true;
        log.ReadOnly=true;
        log.ScrollBars=ScrollBars.Vertical;
        Controls.Add(log);
        Write("教练已停止。建议在 Dota 2 中使用无边框窗口模式。");
        string[] actions={"下一件装备","发育还是跟团","显示 / 隐藏面板","赛后复盘"};
        for (int i=0;i<4;i++) {
            string key="ifhr".Substring(i,1);
            AddButton(actions[i],i,385,delegate {
                if (!live || worker==null) { Write("请先启动教练并进入游戏。"); return; }
                try { worker.StandardInput.WriteLine(key); }
                catch (IOException) { Write("教练连接已关闭。"); }
            });
        }
#if TEST_SETUP
        Shown += delegate { setup.PerformClick(); };
#endif
        FormClosing += delegate { Stop(); };
    }

    void Write(string line) {
        if (log.TextLength>16000) log.Text=log.Text.Substring(8000);
        log.AppendText(line+Environment.NewLine);
    }
    void Stop() {
        try { if (worker!=null && !worker.HasExited) worker.Kill(); }
        catch (InvalidOperationException) {}
    }
    void Run(string mode) {
        string root = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"app");
        var info = new ProcessStartInfo(Path.Combine(root,"d2buddy-ai.exe"),mode) {
            WorkingDirectory=root,UseShellExecute=false,CreateNoWindow=true,
            RedirectStandardOutput=true,RedirectStandardError=true,RedirectStandardInput=true,
            StandardOutputEncoding=Encoding.UTF8,StandardErrorEncoding=Encoding.UTF8
        };
        info.EnvironmentVariables["D2BUDDY_DESKTOP"]="1";
        info.EnvironmentVariables["D2BUDDY_OVERLAY"]=Path.Combine(root,"d2-overlay.exe");
        var p = new Process {StartInfo=info, SynchronizingObject=this, EnableRaisingEvents=true};
        DataReceivedEventHandler receive=delegate(object sender, DataReceivedEventArgs e) {
            if(e.Data!=null) Write(e.Data);
        };
        p.OutputDataReceived+=receive;
        p.ErrorDataReceived+=receive;
        p.Exited+=delegate {
            Write(live ? "教练已停止。" : p.ExitCode==0 ? "操作完成。" : "请确认 Steam 已安装 Dota 2，并检查游戏目录写入权限。");
            worker=null;
            live=false;
            setup.Enabled=check.Enabled=start.Enabled=true;
            start.Text="启动教练";
#if TEST_SETUP
            Environment.ExitCode=p.ExitCode;
            Close();
#endif
            p.Dispose();
        };
        try { p.Start(); }
        catch (System.ComponentModel.Win32Exception) { Write("启动失败，请完整解压安装包后重试。"); p.Dispose(); return; }
        worker=p;
        live=mode=="--watch-dota";
        setup.Enabled=check.Enabled=false;
        start.Enabled=live;
        start.Text=live?"停止教练":"启动教练";
        p.BeginOutputReadLine();
        p.BeginErrorReadLine();
    }
    [STAThread] static void Main() {
        Application.EnableVisualStyles();
        Application.Run(new Desktop());
    }
}
