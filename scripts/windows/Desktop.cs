using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Windows.Forms;

class Desktop : Form {
    readonly TextBox log = new TextBox();
    readonly Button setup, check, start, voice;
    Process worker, statusTask;
    bool live, voiceMode;
    string currentMode;

    Button AddButton(string title, int index, int top, Action action) {
        var button = new Button {
            Text=title, Left=18+(index%4)*148, Top=top, Width=142, Height=38
        };
        button.Click += delegate { action(); };
        Controls.Add(button);
        return button;
    }

    Desktop() {
        AutoScaleMode = AutoScaleMode.Dpi;
        Font = new Font("Microsoft YaHei UI",10);
        ClientSize = new Size(630,480);
        Text = "D2Buddy AI  ·  本地文字教练";
        StartPosition = FormStartPosition.CenterScreen;
        FormBorderStyle = FormBorderStyle.FixedSingle;
        MaximizeBox = false;
        Controls.Add(new Label {Left=20,Top=14,Width=595,Height=72,
            Text="首次使用请完全退出 Steam 和 Dota 2，再点「一键配置」。\r\n应用会安装连接配置、自动识别当前 Steam 账号，并在修改前备份原文件。\r\n日常只需点击「启动教练」。关闭窗口会停止教练。"});
        setup = AddButton("一键配置",0,92,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--desktop-setup","setup");
        });
        check = AddButton("检查连接",1,92,delegate { RefreshStatus(); });
        start = AddButton("启动教练",2,92,delegate {
            if (worker!=null) {
                if (currentMode=="watch") Stop();
                else Write("另一种教练正在运行，请先停止当前模式。");
                return;
            }
            Run("--watch-dota","watch");
        });
        AddButton("成长看板",3,92,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--dashboard --open","dashboard");
        });
        string[] actions={"下一件装备","发育还是跟团","显示 / 隐藏面板","赛后复盘"};
        for (int i=0;i<4;i++) {
            string key="ifhr".Substring(i,1);
            AddButton(actions[i],i+4,380,delegate {
                if (worker==null || !live) { Write("请先启动教练并进入游戏。"); return; }
                if (voiceMode) { Write("语音教练运行时请直接说话提问。"); return; }
                try { worker.StandardInput.WriteLine(key); }
                catch (IOException) { Write("教练连接已关闭。"); }
                catch (InvalidOperationException) { Write("教练连接已关闭。"); }
            });
        }
        AddButton("复制启动选项",8,426,delegate {
            try { Clipboard.SetText("-gamestateintegration"); Write("已复制，请保留原有启动选项。"); }
            catch (System.Runtime.InteropServices.ExternalException) { Write("剪贴板忙，请重试。"); }
        });
        AddButton("导出诊断包",9,426,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--export-diagnostics","diagnostics");
        });
        AddButton("检查更新",10,426,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--check-update","update");
        });
        voice = AddButton("语音教练",11,426,delegate {
            if (worker!=null) {
                if (currentMode=="voice") Stop();
                else Write("另一种教练正在运行，请先停止当前模式。");
                return;
            }
            Run("--desktop-voice","voice");
        });
        log.SetBounds(18,140,594,230);
        log.Multiline=true;
        log.ReadOnly=true;
        log.ScrollBars=ScrollBars.Vertical;
        Controls.Add(log);
        Write("教练已停止。首次使用请先完全退出 Steam 和 Dota 2，再点「一键配置」。");
        Shown += delegate {
#if TEST_SETUP
            setup.PerformClick();
#else
            RefreshStatus();
#endif
        };
        FormClosing += delegate {
            Stop();
            try { if (statusTask!=null && !statusTask.HasExited) statusTask.Kill(); }
            catch (InvalidOperationException) {}
        };
    }

    void Write(string line) {
        if (InvokeRequired) {
            try { BeginInvoke(new Action<string>(Write), line); } catch (InvalidOperationException) {}
            return;
        }
        if (log.TextLength>16000) log.Text=log.Text.Substring(8000);
        log.AppendText(line+Environment.NewLine);
    }

    ProcessStartInfo Info(string root, string args) {
        var info = new ProcessStartInfo(Path.Combine(root,"d2buddy-ai.exe"),args) {
            WorkingDirectory=root,UseShellExecute=false,CreateNoWindow=true,
            RedirectStandardOutput=true,RedirectStandardError=true,RedirectStandardInput=true,
            StandardOutputEncoding=Encoding.UTF8,StandardErrorEncoding=Encoding.UTF8
        };
        info.EnvironmentVariables["D2BUDDY_DESKTOP"]="1";
        info.EnvironmentVariables["D2BUDDY_OVERLAY"]=Path.Combine(root,"d2-overlay.exe");
        return info;
    }

    void RefreshStatus() {
        if (statusTask!=null) return;
        string root = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"app");
        var info = Info(root,"--desktop-status");
        info.RedirectStandardInput=false;
        var st = new Process {StartInfo=info, SynchronizingObject=this, EnableRaisingEvents=true};
        DataReceivedEventHandler receive=delegate(object sender, DataReceivedEventArgs e) {
            if(e.Data!=null) Write(e.Data);
        };
        st.OutputDataReceived+=receive;
        st.ErrorDataReceived+=receive;
        st.Exited+=delegate {
            statusTask=null;
            st.Dispose();
        };
        try { st.Start(); }
        catch (System.ComponentModel.Win32Exception) { st.Dispose(); Write("状态检查启动失败，请完整解压安装包后重试。"); return; }
        statusTask=st;
        st.BeginOutputReadLine();
        st.BeginErrorReadLine();
    }

    void Stop() {
        try { if (worker!=null && !worker.HasExited) worker.Kill(); }
        catch (InvalidOperationException) {}
    }

    void Run(string args, string mode) {
        string root = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"app");
        var info = Info(root,args);
        var p = new Process {StartInfo=info, SynchronizingObject=this, EnableRaisingEvents=true};
        DataReceivedEventHandler receive=delegate(object sender, DataReceivedEventArgs e) {
            if(e.Data!=null) Write(e.Data);
        };
        p.OutputDataReceived+=receive;
        p.ErrorDataReceived+=receive;
        p.Exited+=delegate {
            string doneMode=mode;
            int code=p.ExitCode;
#if TEST_SETUP
            if (doneMode=="setup") {
                Environment.ExitCode=code;
                Close();
                p.Dispose();
                return;
            }
#endif
            worker=null;
            currentMode=null;
            live=false;
            voiceMode=false;
            setup.Enabled=true;
            check.Enabled=true;
            start.Enabled=true;
            voice.Enabled=true;
            start.Text="启动教练";
            voice.Text="语音教练";
            if (doneMode=="watch") Write("教练已停止。");
            else if (doneMode=="voice") Write("语音教练已停止。");
            else if (code==0) {
                Write("操作完成。");
                if (doneMode=="setup") RefreshStatus();
            } else if (doneMode=="setup") {
                Write("配置未完成。如需手动设置，复制启动选项并追加到 Steam → Dota 2 → 属性 → 通用。");
            } else {
                Write("操作未完成，请查看上方提示。");
            }
            p.Dispose();
        };
        try { p.Start(); }
        catch (System.ComponentModel.Win32Exception) {
            Write("启动失败，请完整解压安装包后重试。");
            p.Dispose();
            return;
        }
        worker=p;
        currentMode=mode;
        live=(mode=="watch" || mode=="voice");
        voiceMode=(mode=="voice");
        setup.Enabled=false;
        check.Enabled=true;
        start.Enabled=(mode=="watch");
        start.Text=(mode=="watch") ? "停止教练" : "启动教练";
        voice.Enabled=(mode=="voice");
        voice.Text=(mode=="voice") ? "停止语音" : "语音教练";
        p.BeginOutputReadLine();
        p.BeginErrorReadLine();
    }
    [STAThread] static void Main() {
        Application.EnableVisualStyles();
        Application.Run(new Desktop());
    }
}
