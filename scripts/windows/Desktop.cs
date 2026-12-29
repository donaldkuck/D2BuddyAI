using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Windows.Forms;

class AiDialog : Form {
    readonly TextBox url, model, key;
    readonly Label status;
    readonly ComboBox provider;
    readonly Button save, clear;
    bool busy;
    readonly string[] urls = {"https://api.deepseek.com","https://api.openai.com/v1","http://127.0.0.1:11434/v1",""};
    readonly string[] models = {"deepseek-chat","gpt-4o-mini","llama3.1",""};

    TextBox Field(string title,int y) {
        Controls.Add(new Label {Text=title, Left=20,Top=y+3,Width=118});
        var box=new TextBox {Left=140,Top=y,Width=372};
        Controls.Add(box);
        return box;
    }

    static string Request(string action, string data) {
        string root=Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"app");
        var info=new ProcessStartInfo(Path.Combine(root,"d2buddy-ai.exe"),action) {
            WorkingDirectory=root,UseShellExecute=false,CreateNoWindow=true,
            RedirectStandardOutput=true,RedirectStandardInput=true,StandardOutputEncoding=Encoding.UTF8
        };
        info.EnvironmentVariables["D2BUDDY_DESKTOP"]="1";
        using (var p=Process.Start(info)) {
            byte[] bytes=Encoding.UTF8.GetBytes(data);
            p.StandardInput.BaseStream.Write(bytes,0,bytes.Length);
            p.StandardInput.Close();
            string reply=p.StandardOutput.ReadToEnd().Trim();
            p.WaitForExit();
            return reply;
        }
    }

    void Run(string action) {
        string data=url.Text+"\n"+model.Text+"\n"+key.Text;
        busy=true;
        save.Enabled=clear.Enabled=provider.Enabled=url.Enabled=model.Enabled=key.Enabled=false;
        status.Text=action=="--ai-save" ? "正在测试连接，请稍候…" : "正在访问 Windows 凭据管理器…";
        var worker=new System.ComponentModel.BackgroundWorker();
        worker.DoWork+=delegate(object sender,System.ComponentModel.DoWorkEventArgs e) { e.Result=Request(action,data); };
        worker.RunWorkerCompleted+=delegate(object sender,System.ComponentModel.RunWorkerCompletedEventArgs e) {
            busy=false;
            save.Enabled=clear.Enabled=provider.Enabled=url.Enabled=model.Enabled=key.Enabled=true;
            string reply=e.Error==null ? (string)e.Result : "无法启动服务，请检查安装包是否完整。";
            if(action=="--ai-get" && reply.Contains("\n")) {
                string[] parts=reply.Replace("\r","").Split('\n');
                int i=Array.IndexOf(urls,parts[0]);
                provider.SelectedIndex=i<0 ? 3 : i;
                url.Text=parts[0]; model.Text=parts[1];
                status.Text="已配置 "+model.Text+"。地址不变时留空可沿用密钥。";
            } else {
                if(reply.StartsWith("OK ")) {
                    key.Clear();
                    if(action=="--ai-clear") provider.SelectedIndex=0;
                    reply=reply.Substring(3);
                }
                status.Text=reply.Length==0 ? "尚未设置 AI 模型。请选择服务商，填写密钥。" : reply;
            }
        };
        worker.RunWorkerAsync();
    }

    public AiDialog() {
        AutoScaleMode=AutoScaleMode.Dpi;
        Font=new Font("Microsoft YaHei UI",10);
        Text="D2Buddy AI · AI 模型";
        ClientSize=new Size(534,382);
        FormBorderStyle=FormBorderStyle.FixedDialog;
        MaximizeBox=MinimizeBox=false;
        StartPosition=FormStartPosition.CenterParent;
        Controls.Add(new Label {Text="服务商",Left=20,Top=23,Width=110});
        provider=new ComboBox {Left=140,Top=20,Width=372,DropDownStyle=ComboBoxStyle.DropDownList};
        provider.Items.AddRange(new[]{"DeepSeek","OpenAI","Ollama（本机）","自定义（兼容 OpenAI）"});
        Controls.Add(provider);
        url=Field("API 地址",64); model=Field("模型名称",108); key=Field("API Key",152);
        key.UseSystemPasswordChar=true;
        provider.SelectedIndexChanged+=delegate {
            int i=provider.SelectedIndex;
            url.Text=urls[i]; model.Text=models[i]; key.Clear();
        };
        provider.SelectedIndex=0;
        Controls.Add(new Label {Left=20,Top=196,Width=494,Height=64,Text="请从服务商控制台复制密钥，本机 Ollama 可留空。模型名按账号可用列表填写。测试及对局分析会调用模型，可能产生费用。启用后自动发送问题和相关对局信息。"});
        status=new Label {Left=20,Top=266,Width=494,Height=52,ForeColor=Color.DarkSlateBlue};
        Controls.Add(status);
        save=new Button {Text="测试并保存",Left=20,Top=329,Width=140,Height=34};
        save.Click+=delegate {Run("--ai-save");};
        clear=new Button {Text="清除配置",Left=176,Top=329,Width=120,Height=34};
        clear.Click+=delegate {
            if(MessageBox.Show(this,"删除已保存的模型设置和密钥？","清除配置",MessageBoxButtons.YesNo,MessageBoxIcon.Question,MessageBoxDefaultButton.Button2)==DialogResult.Yes) Run("--ai-clear");
        };
        Controls.Add(save); Controls.Add(clear);
        var done=new Button {Text="关闭",Left=412,Top=329,Width=100,Height=34,DialogResult=DialogResult.Cancel};
        Controls.Add(done);
        FormClosing+=delegate(object s,FormClosingEventArgs e){e.Cancel=busy;};
        Shown+=delegate {Run("--ai-get");};
    }
}

class SettingsDialog : Form {
    readonly ComboBox read_aloud,local_vision,panel_side,panel_alpha,panel_font,panel_hold;
    readonly ComboBox coach, game, bracket, trigger;
    readonly TextBox wake, follow, endpoint;
    readonly CheckBox auto, barge;
    readonly Button remove;
    readonly Dictionary<string, string> values;
    public string Arguments;
    public bool RemoveModels;

    static string Val(Dictionary<string, string> values, string key, string fallback) {
        string value;
        return values.TryGetValue(key, out value) ? value : fallback;
    }

    Label AddLabel(string text, int top, int height) {
        var label = new Label {Text=text, Left=24, Top=top, Width=150, Height=height};
        Controls.Add(label);
        return label;
    }

    ComboBox AddCombo(string[] items, int top, int selected) {
        var combo = new ComboBox {
            Left=180, Top=top, Width=330, DropDownStyle=ComboBoxStyle.DropDownList
        };
        combo.Items.AddRange(items);
        combo.SelectedIndex = Math.Max(0, Math.Min(selected, items.Length - 1));
        Controls.Add(combo);
        return combo;
    }

    TextBox AddInput(string text, int top) {
        var input = new TextBox {Left=180, Top=top, Width=330, Text=text};
        Controls.Add(input);
        return input;
    }

    static string QuoteArg(string value) {
        if (value.Length>0 && value.IndexOfAny(new[]{' ', '\t', '"'})<0) return value;
        return "\"" + value.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\"";
    }

    string Setting(string key, string value) {
        return "--settings-set " + QuoteArg(key + "=" + value);
    }

    public SettingsDialog(Dictionary<string, string> parsed) {
        values = parsed;
        AutoScaleMode = AutoScaleMode.Dpi;
        Font = new Font("Microsoft YaHei UI",10);
        ClientSize = new Size(540,644);
        AutoScroll = true;
        MaximumSize = Screen.FromControl(this).WorkingArea.Size;
        Text = "D2Buddy AI · 设置";
        FormBorderStyle = FormBorderStyle.FixedDialog;
        MaximizeBox = false;
        MinimizeBox = false;
        StartPosition = FormStartPosition.CenterParent;

        AddLabel("教练模式", 14, 24);
        coach = AddCombo(new[]{"大局（默认）","细节（更多对线提醒）"}, 14,
                         Val(values, "coach_mode", "macro")=="detailed" ? 1 : 0);
        AddLabel("游戏模式", 52, 24);
        string[] gameCodes = {"auto","ranked","allpick","turbo"};
        string[] gameTitles = {"自动识别","排位","普通匹配","极速"};
        game = AddCombo(gameTitles, 52, Math.Max(0, Array.IndexOf(gameCodes, Val(values, "game_mode", "auto"))));
        AddLabel("段位参考", 90, 24);
        string[] brackets = {"不设置（全部段位）","1 先锋","2 卫士","3 骑士","4 尊享","5 传说","6 万古","7 超凡","8 冠绝"};
        int bracketIndex;
        int.TryParse(Val(values, "stats_bracket", "0"), out bracketIndex);
        bracket = AddCombo(brackets, 90, bracketIndex);
        AddLabel("语音触发", 128, 24);
        trigger = AddCombo(new[]{"自由麦（VAD 过滤）","唤醒词 + 对话窗口"}, 128,
                           Val(values, "voice_trigger_mode", "open_mic_vad")=="wake_word" ? 1 : 0);
        AddLabel("唤醒词", 166, 24);
        wake = AddInput(Val(values, "wake_word", "小布丁"), 166);
        AddLabel("追问窗口（秒，5–60）", 204, 24);
        follow = AddInput(Val(values, "voice_followup_sec", "18"), 204);
        AddLabel("句末静音（毫秒，250–1500）", 242, 24);
        endpoint = AddInput(Val(values, "voice_endpoint_ms", "360"), 242);
        auto = new CheckBox {
            Text="保存对局后自动更新成长看板", Left=180, Top=282, Width=330, Height=24,
            Checked=Val(values, "auto_dashboard", "1")=="1"
        };
        Controls.Add(auto);
        barge = new CheckBox {
            Text="允许说话打断当前播报", Left=180, Top=308, Width=330, Height=24,
            Checked=Val(values, "voice_barge_in", "1")=="1"
        };
        Controls.Add(barge);

        AddLabel("语音模型", 344, 24);
        string state = Val(values, "voice_models_status", "missing");
        int mb;
        int.TryParse(Val(values, "voice_models_mb", "0"), out mb);
        var status = new Label {Left=180, Top=344, Width=330, Height=40};
        if (state=="ready") status.Text = "已就绪（占用约 " + mb + " MB）";
        else if (state=="incomplete") status.Text = "下载不完整，点击「语音教练」可继续或重新下载";
        else status.Text = "未下载，首次点击「语音教练」会自动下载";
        Controls.Add(status);

        AddLabel("启动教练", 384, 24);
        read_aloud = AddCombo(new[]{"中文播报（不开麦）","仅文字"}, 384, Convert.ToInt32(Val(values,"read_aloud","0")));
        AddLabel("局势识别", 418, 24);
        local_vision = AddCombo(new[]{"仅游戏数据","额外分析游戏画面（本地）"}, 418, Convert.ToInt32(Val(values,"local_vision","0")));
        AddLabel("悬浮窗位置", 452, 24);
        panel_side = AddCombo(new[]{"右上角","左上角"}, 452, Convert.ToInt32(Val(values,"panel_side","0")));
        AddLabel("背景", 486, 24);
        panel_alpha = AddCombo(new[]{"半透明","更透明","深色"}, 486, Convert.ToInt32(Val(values,"panel_alpha","0")));
        AddLabel("提醒字号", 520, 24);
        panel_font = AddCombo(new[]{"标准","大字"}, 520, Convert.ToInt32(Val(values,"panel_font","0")));
        AddLabel("字幕保留", 554, 24);
        panel_hold = AddCombo(new[]{"4 秒","8 秒","12 秒"}, 554, Convert.ToInt32(Val(values,"panel_hold","0")));
        var save = new Button {Text="保存", Left=24, Top=594, Width=100, Height=32};
        save.Click += delegate { SaveSettings(); };
        Controls.Add(save);
        var cancel = new Button {Text="取消", Left=132, Top=594, Width=80, Height=32};
        cancel.Click += delegate { DialogResult=DialogResult.Cancel; Close(); };
        Controls.Add(cancel);
        var ai = new Button {Text="AI 模型…", Left=230, Top=594, Width=138, Height=32};
        ai.Click += delegate { using(var dialog=new AiDialog()) dialog.ShowDialog(this); };
        Controls.Add(ai);
        remove = new Button {Text="清理语音模型", Left=390, Top=594, Width=120, Height=32};
        remove.Enabled = state != "missing";
        remove.Click += delegate {
            var result = MessageBox.Show(this,
                "会删除用户数据目录中的本地模型。下次使用语音教练时需要重新下载。",
                "清理已下载的语音模型？", MessageBoxButtons.YesNo, MessageBoxIcon.Question);
            if (result==DialogResult.Yes) {
                RemoveModels = true;
                DialogResult = DialogResult.OK;
                Close();
            }
        };
        Controls.Add(remove);
    }

    void SaveSettings() {
        string wakeWord = wake.Text.Trim();
        if (wakeWord.Length==0) {
            MessageBox.Show(this, "可填写「小布丁」或一个简短英文唤醒词。", "唤醒词不能为空",
                            MessageBoxButtons.OK, MessageBoxIcon.Warning);
            return;
        }
        if (wakeWord.Length>24) {
            MessageBox.Show(this, "唤醒词最多 24 个字符。", "唤醒词过长",
                            MessageBoxButtons.OK, MessageBoxIcon.Warning);
            return;
        }
        int followSec;
        if (!int.TryParse(follow.Text.Trim(), out followSec) || followSec<5 || followSec>60) {
            MessageBox.Show(this, "请输入 5 到 60 之间的整数秒。", "追问窗口无效",
                            MessageBoxButtons.OK, MessageBoxIcon.Warning);
            return;
        }
        int endpointMs;
        if (!int.TryParse(endpoint.Text.Trim(), out endpointMs) || endpointMs<250 || endpointMs>1500) {
            MessageBox.Show(this, "请输入 250 到 1500 之间的整数毫秒。", "句末静音无效",
                            MessageBoxButtons.OK, MessageBoxIcon.Warning);
            return;
        }
        string[] gameCodes = {"auto","ranked","allpick","turbo"};
        string coachValue = coach.SelectedIndex==0 ? "macro" : "detailed";
        string gameValue = gameCodes[game.SelectedIndex];
        string triggerValue = trigger.SelectedIndex==0 ? "open_mic_vad" : "wake_word";
        Arguments = string.Join(" ", new[]{
            Setting("read_aloud", read_aloud.SelectedIndex.ToString()),
            Setting("local_vision", local_vision.SelectedIndex.ToString()),
            Setting("panel_side", panel_side.SelectedIndex.ToString()),
            Setting("panel_alpha", panel_alpha.SelectedIndex.ToString()),
            Setting("panel_font", panel_font.SelectedIndex.ToString()),
            Setting("panel_hold", panel_hold.SelectedIndex.ToString()),
            Setting("coach_mode", coachValue),
            Setting("game_mode", gameValue),
            Setting("stats_bracket", bracket.SelectedIndex.ToString()),
            Setting("auto_dashboard", auto.Checked ? "1" : "0"),
            Setting("voice_trigger_mode", triggerValue),
            Setting("wake_word", wakeWord),
            Setting("voice_followup_sec", followSec.ToString()),
            Setting("voice_endpoint_ms", endpointMs.ToString()),
            Setting("voice_barge_in", barge.Checked ? "1" : "0")
        });
        DialogResult = DialogResult.OK;
        Close();
    }
}

class Desktop : Form {
    readonly TextBox log = new TextBox();
    readonly Button setup, check, start, voice;
    Process worker, statusTask;
    bool live, voiceMode;
    string currentMode;

    Button AddButton(string title, int slot, int top, Action action) {
        var button = new Button {
            Text=title, Left=18+slot*148, Top=top, Width=142, Height=38
        };
        button.Click += delegate { action(); };
        Controls.Add(button);
        return button;
    }

    Desktop() {
        AutoScaleMode = AutoScaleMode.Dpi;
        Font = new Font("Microsoft YaHei UI",10);
        ClientSize = new Size(630,464);
        Text = "D2Buddy AI  ·  智能对局教练";
        StartPosition = FormStartPosition.CenterScreen;
        FormBorderStyle = FormBorderStyle.FixedSingle;
        MaximizeBox = false;
        Controls.Add(new Label {Left=20,Top=14,Width=595,Height=72,
            Text="首次使用请完全退出 Steam 和 Dota 2，再点「一键配置」。\r\n应用会安装连接配置、自动识别当前 Steam 账号，并在修改前备份原文件。\r\n日常点「启动教练」或「语音教练」；关闭窗口会停止教练，可在「设置」调整。"});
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
        voice = AddButton("语音教练",3,92,delegate {
            if (worker!=null) {
                if (currentMode=="voice") Stop();
                else Write("另一种教练正在运行，请先停止当前模式。");
                return;
            }
            Run("--desktop-voice","voice");
        });
        string[] actions={"下一件装备","发育还是跟团","显示 / 隐藏面板","赛后复盘"};
        for (int i=0;i<4;i++) {
            string key="ifhr".Substring(i,1);
            AddButton(actions[i],i,318,delegate {
                if (worker==null || !live) { Write("请先启动教练并进入游戏。"); return; }
                if (voiceMode) { Write("语音教练运行时请直接说话提问。"); return; }
                try { worker.StandardInput.WriteLine(key); }
                catch (IOException) { Write("教练连接已关闭。"); }
                catch (InvalidOperationException) { Write("教练连接已关闭。"); }
            });
        }
        AddButton("成长看板",0,364,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--dashboard --open","dashboard");
        });
        AddButton("导出诊断包",1,364,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--export-diagnostics","diagnostics");
        });
        AddButton("检查更新",2,364,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            Run("--download-update","update");
        });
        AddButton("设置",3,364,delegate {
            if (worker!=null) { Write("请先停止当前教练或操作。"); return; }
            OpenSettings();
        });
        AddButton("复制启动选项",0,410,delegate {
            try { Clipboard.SetText("-gamestateintegration"); Write("已复制，请保留原有启动选项。"); }
            catch (System.Runtime.InteropServices.ExternalException) { Write("剪贴板忙，请重试。"); }
        });
        var roles = new ContextMenuStrip();
        string[] positions = {"0  清除位置","1  优势路核心","2  中路","3  劣势路核心","4  游走辅助","5  保护辅助"};
        for (int i=0; i<positions.Length; i++) {
            string number = i.ToString();
            roles.Items.Add(positions[i], null, delegate {
                if (worker==null || currentMode!="watch") return;
                try { worker.StandardInput.WriteLine(number); }
                catch (IOException) { Write("教练连接已关闭。"); }
                catch (InvalidOperationException) { Write("教练连接已关闭。"); }
            });
        }
        var role = AddButton("本局位置 ▾",1,410,delegate {});
        role.Click += delegate {
            if (voiceMode) { Write("请直接说出位置，例如“我打三号位”。"); return; }
            if (worker==null || currentMode!="watch") { Write("请先启动教练并进入游戏。"); return; }
            roles.Show(role, new Point(0, role.Height));
        };
        log.SetBounds(18,140,594,168);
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

    string CaptureOutput(string args) {
        string root = Path.Combine(AppDomain.CurrentDomain.BaseDirectory,"app");
        var info = Info(root,args);
        info.RedirectStandardInput=false;
        var p = new Process {StartInfo=info};
        try {
            p.Start();
            string stdout = p.StandardOutput.ReadToEnd();
            string stderr = p.StandardError.ReadToEnd();
            p.WaitForExit(5000);
            return stdout + "\n" + stderr;
        }
        catch (System.ComponentModel.Win32Exception) { return null; }
        finally { p.Dispose(); }
    }

    void OpenSettings() {
        string text = CaptureOutput("--settings-get");
        if (text==null) { Write("无法读取设置，请检查应用是否完整。"); return; }
        var values = new Dictionary<string, string>();
        foreach (string raw in text.Split(new[]{'\r','\n'}, StringSplitOptions.RemoveEmptyEntries)) {
            int eq = raw.IndexOf('=');
            if (eq>0) values[raw.Substring(0,eq)] = raw.Substring(eq+1);
        }
        var dialog = new SettingsDialog(values);
        try {
            if (dialog.ShowDialog(this)==DialogResult.OK) {
                if (dialog.RemoveModels) Run("--voice-models-remove","models");
                else Run(dialog.Arguments,"settings");
            }
        }
        finally { dialog.Dispose(); }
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
#if !TEST_SETUP
        if (mode=="setup") info.EnvironmentVariables["D2BUDDY_ACCOUNT_DIALOG"]="1";
#endif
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
            if (code==78 && (doneMode=="watch" || doneMode=="voice")) {
                Write("请先连接 AI 模型，保存后再启动教练。");
                using(var dialog=new AiDialog()) dialog.ShowDialog(this);
            }
            else if (doneMode=="watch") Write("教练已停止。");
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
