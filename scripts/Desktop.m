#import <Cocoa/Cocoa.h>
#import <signal.h>

@interface Desktop : NSObject <NSApplicationDelegate> {
    NSWindow *window;
    NSWindow *settingsWindow;
    NSPanel *aiPanel;
    NSTextField *aiURL, *aiModel, *aiKey, *aiStatus;
    NSPopUpButton *aiProvider;
    NSTextView *output;
    NSButton *setup, *check, *start, *voice;
    NSTask *worker, *statusTask;
    NSPipe *input;
    NSString *currentMode;
}
@end

static NSTextField *MakeLabel(NSView *view, NSString *text, CGFloat y) {
    NSTextField *label = [NSTextField labelWithString:text];
    label.frame = NSMakeRect(24, y, 150, 24);
    label.font = [NSFont systemFontOfSize:13];
    [view addSubview:label];
    return label;
}

static NSPopUpButton *MakePopup(NSView *view, NSArray<NSString *> *items, NSInteger tag,
                                CGFloat y, NSInteger selected) {
    NSPopUpButton *popup = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(180, y-2, 330, 28)
                                                       pullsDown:NO];
    [popup addItemsWithTitles:items];
    popup.tag = tag;
    if (selected >= 0 && selected < (NSInteger)items.count) [popup selectItemAtIndex:selected];
    [view addSubview:popup];
    return popup;
}

static NSTextField *MakeInput(NSView *view, NSInteger tag, CGFloat y, NSString *value) {
    NSTextField *field = [[NSTextField alloc] initWithFrame:NSMakeRect(180, y-2, 330, 26)];
    field.tag = tag;
    field.stringValue = value ?: @"";
    [view addSubview:field];
    return field;
}

@implementation Desktop
- (void)log:(NSString *)text {
    if (!text.length) return;
    [output.textStorage appendAttributedString:[[NSAttributedString alloc] initWithString:text attributes:@{
        NSForegroundColorAttributeName:NSColor.labelColor, NSFontAttributeName:[NSFont systemFontOfSize:13]}]];
    if (output.string.length > 24000)
        [output.textStorage deleteCharactersInRange:NSMakeRange(0, 8000)];
    [output scrollToEndOfDocument:nil];
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,630,560)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = @"D2Buddy AI · 智能对局教练";
    NSTextField *title = [NSTextField labelWithString:@"连接 Dota 2"];
    title.font = [NSFont systemFontOfSize:23 weight:NSFontWeightSemibold];
    title.frame = NSMakeRect(24,514,580,34);
    [window.contentView addSubview:title];
    NSTextField *help = [NSTextField wrappingLabelWithString:
        @"首次使用请完全退出 Steam 和 Dota 2，再点「一键配置」。\n应用会安装连接配置、自动识别当前 Steam 账号，并在修改前备份原文件。"];
    help.frame = NSMakeRect(24,464,585,46);
    help.font = [NSFont systemFontOfSize:14];
    [window.contentView addSubview:help];
    NSArray *titles = @[@"一键配置",@"检查连接",@"启动教练",@"成长看板",
                        @"下一件装备",@"发育还是跟团",@"显示 / 隐藏面板",@"赛后复盘",
                        @"复制启动选项",@"导出诊断包",@"检查更新",@"语音教练",@"设置"];
    NSArray *order = @[@0,@1,@2,@11, @4,@5,@6,@7, @3,@9,@10,@12, @8];
    CGFloat tops[4] = {414,122,72,22};
    for (NSInteger pos=0; pos<order.count; pos++) {
        NSInteger i = [order[pos] integerValue];
        NSButton *button = [NSButton buttonWithTitle:titles[i] target:self action:@selector(click:)];
        button.tag = i;
        button.frame = NSMakeRect(18+(pos%4)*148,tops[pos/4],142,38);
        [window.contentView addSubview:button];
        if (i==0) setup=button;
        if (i==1) check=button;
        if (i==2) start=button;
        if (i==11) voice=button;
    }
    NSButton *role = [NSButton buttonWithTitle:@"本局位置 ▾" target:self action:@selector(showRoles:)];
    role.frame = NSMakeRect(166,22,142,38);
    [window.contentView addSubview:role];
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(18,170,594,232)];
    scroll.hasVerticalScroller = YES;
    output = [[NSTextView alloc] initWithFrame:NSMakeRect(0,0,574,232)];
    output.editable = NO;
    output.verticallyResizable = YES;
    output.autoresizingMask = NSViewWidthSizable;
    output.textContainer.widthTracksTextView = YES;
    output.textContainerInset = NSMakeSize(8,8);
    scroll.documentView = output;
    [window.contentView addSubview:scroll];
    [self log:@"教练已停止。首次使用请先完全退出 Steam 和 Dota 2，再点「一键配置」。\n"];
#ifdef TEST_SETUP
    [setup performClick:nil];
    return;
#endif
    [window center];
    [window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    [self refreshStatus];
}
- (NSString *)runCapture:(NSArray<NSString *> *)arguments {
    return [self capture:arguments data:nil];
}
- (NSString *)capture:(NSArray<NSString *> *)arguments data:(NSString *)payload {
    NSURL *root = NSBundle.mainBundle.resourceURL;
    NSTask *task = [NSTask new];
    task.executableURL = [root URLByAppendingPathComponent:@"d2buddy-ai"];
    task.currentDirectoryURL = root;
    task.arguments = arguments;
    NSMutableDictionary *env = NSProcessInfo.processInfo.environment.mutableCopy;
    env[@"D2BUDDY_DESKTOP"] = @"1";
    task.environment = env;
    NSPipe *pipe = [NSPipe pipe];
    task.standardOutput = task.standardError = pipe;
    NSPipe *request = payload ? [NSPipe pipe] : nil;
    task.standardInput = request ?: (id)[NSFileHandle fileHandleWithNullDevice];
    NSError *error = nil;
    if (![task launchAndReturnError:&error]) return nil;
    if (request) {
        [request.fileHandleForWriting writeData:[payload dataUsingEncoding:NSUTF8StringEncoding] error:nil];
        [request.fileHandleForWriting closeFile];
    }
    NSData *data = [pipe.fileHandleForReading readDataToEndOfFile];
    [task waitUntilExit];
    return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
}
- (void)refreshStatus {
    if (statusTask && statusTask.running) return;
    NSURL *root = NSBundle.mainBundle.resourceURL;
    NSTask *task = [NSTask new];
    task.executableURL = [root URLByAppendingPathComponent:@"d2buddy-ai"];
    task.currentDirectoryURL = root;
    task.arguments = @[@"--desktop-status"];
    NSMutableDictionary *env = NSProcessInfo.processInfo.environment.mutableCopy;
    env[@"D2BUDDY_DESKTOP"] = @"1";
    task.environment = env;
    NSPipe *pipe = [NSPipe pipe];
    task.standardOutput = task.standardError = pipe;
    task.standardInput = [NSFileHandle fileHandleWithNullDevice];
    NSError *error = nil;
    if (![task launchAndReturnError:&error]) {
        [self log:[NSString stringWithFormat:@"状态检查启动失败：%@\n",error.localizedDescription]];
        return;
    }
    statusTask = task;
    __weak Desktop *weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        NSData *data = [pipe.fileHandleForReading readDataToEndOfFile];
        [task waitUntilExit];
        NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
        dispatch_async(dispatch_get_main_queue(), ^{
            Desktop *strongSelf = weakSelf;
            if (!strongSelf) return;
            [strongSelf log:text ?: @"状态检查没有输出。\n"];
            strongSelf->statusTask = nil;
        });
    });
}
- (void)runWorker:(NSArray<NSString *> *)arguments mode:(NSString *)mode {
    NSURL *root = NSBundle.mainBundle.resourceURL;
    NSTask *p = [NSTask new];
    p.executableURL = [root URLByAppendingPathComponent:@"d2buddy-ai"];
    p.currentDirectoryURL = root;
    p.arguments = arguments;
    NSMutableDictionary *env = NSProcessInfo.processInfo.environment.mutableCopy;
    env[@"D2BUDDY_OVERLAY"] = [root URLByAppendingPathComponent:@"d2-overlay-mac"].path;
    env[@"D2BUDDY_DESKTOP"] = @"1";
    p.environment = env;
    NSPipe *pipe = [NSPipe pipe];
    NSPipe *keyboard = [NSPipe pipe];
    p.standardInput = keyboard;
    p.standardOutput = p.standardError = pipe;
    NSError *error = nil;
    if (![p launchAndReturnError:&error]) {
        [self log:[NSString stringWithFormat:@"无法启动，请检查应用是否完整。%@\n",error.localizedDescription]];
        return;
    }
    worker = p;
    input = [mode isEqualToString:@"watch"] ? keyboard : nil;
    currentMode = [mode copy];
    setup.enabled = NO;
    check.enabled = YES;
    start.enabled = [mode isEqualToString:@"watch"];
    start.title = [mode isEqualToString:@"watch"] ? @"停止教练" : @"启动教练";
    voice.enabled = [mode isEqualToString:@"voice"];
    voice.title = [mode isEqualToString:@"voice"] ? @"停止语音" : @"语音教练";
    __weak Desktop *weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        NSMutableData *pending = [NSMutableData data];
        while (YES) @autoreleasepool {
            NSData *data = pipe.fileHandleForReading.availableData;
            if (!data.length) break;
            [pending appendData:data];
            NSString *text = [[NSString alloc] initWithData:pending encoding:NSUTF8StringEncoding];
            if (!text && pending.length<65536) continue;
            pending.length = 0;
            if (text) dispatch_async(dispatch_get_main_queue(), ^{
                Desktop *strongSelf = weakSelf;
                if (strongSelf) [strongSelf log:text];
            });
        }
        [p waitUntilExit];
        dispatch_async(dispatch_get_main_queue(), ^{
            Desktop *strongSelf = weakSelf;
            if (!strongSelf) return;
            NSInteger status = p.terminationStatus;
#ifdef TEST_SETUP
            if ([mode isEqualToString:@"setup"]) exit(status);
#endif
            strongSelf->worker = nil;
            strongSelf->input = nil;
            strongSelf->currentMode = nil;
            strongSelf->setup.enabled = YES;
            strongSelf->check.enabled = YES;
            strongSelf->start.enabled = YES;
            strongSelf->voice.enabled = YES;
            strongSelf->start.title = @"启动教练";
            strongSelf->voice.title = @"语音教练";
            if (status==78 && ([mode isEqualToString:@"watch"] || [mode isEqualToString:@"voice"])) {
                [strongSelf log:@"请先连接 AI 模型，保存后再启动教练。\n"];
                [strongSelf openSettings:nil];
                if (strongSelf->settingsWindow) [strongSelf openAI:nil];
            } else if ([mode isEqualToString:@"watch"]) {
                [strongSelf log:@"教练已停止。\n"];
            } else if ([mode isEqualToString:@"voice"]) {
                [strongSelf log:@"语音教练已停止。\n"];
            } else if (status==0) {
                [strongSelf log:@"操作完成。\n"];
                if ([mode isEqualToString:@"setup"]) [strongSelf refreshStatus];
            } else if ([mode isEqualToString:@"setup"]) {
                [strongSelf log:@"配置未完成。如需手动设置，复制启动选项并追加到 Steam → Dota 2 → 属性 → 通用。\n"];
            } else {
                [strongSelf log:@"操作未完成，请查看上方提示。\n"];
            }
        });
    });
}
- (void)aiPreset:(NSPopUpButton *)sender {
    NSInteger i = sender.indexOfSelectedItem;
    aiURL.stringValue = @[@"https://api.deepseek.com",@"https://api.openai.com/v1",@"http://127.0.0.1:11434/v1",@""][i];
    aiModel.stringValue = @[@"deepseek-chat",@"gpt-4o-mini",@"llama3.1",@""][i];
    aiKey.stringValue = @"";
}
- (void)aiAction:(NSButton *)sender {
    BOOL clear = sender.tag == 2;
    if (clear) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"删除已保存的模型设置和密钥？";
        [alert addButtonWithTitle:@"取消"];
        [alert addButtonWithTitle:@"清除"];
        if ([alert runModal] != NSAlertSecondButtonReturn) return;
    }
    NSString *data = [NSString stringWithFormat:@"%@\n%@\n%@",aiURL.stringValue,aiModel.stringValue,aiKey.stringValue];
    for (NSControl *c in aiPanel.contentView.subviews) c.enabled = NO;
    aiStatus.stringValue = clear ? @"正在清除…" : @"正在测试连接，请稍候…";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        __block NSString *reply = [self capture:@[clear ? @"--ai-clear" : @"--ai-save"] data:clear ? nil : data];
        dispatch_async(dispatch_get_main_queue(), ^{
            for (NSControl *c in aiPanel.contentView.subviews) c.enabled = YES;
            if ([reply hasPrefix:@"OK "]) {
                aiKey.stringValue = @"";
                if (clear) { [aiProvider selectItemAtIndex:0]; [self aiPreset:aiProvider]; }
                reply = [reply substringFromIndex:3];
            }
            aiStatus.stringValue = reply.length ? reply : @"操作失败，请检查安装包和钥匙串权限";
        });
    });
}
- (void)closeAI:(id)sender {
    [settingsWindow endSheet:aiPanel];
    aiKey.stringValue = @"";
    aiPanel = nil;
}
- (void)openAI:(id)sender {
    aiPanel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,530,352) styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    aiPanel.title = @"AI 模型";
    NSView *v = aiPanel.contentView;
    MakeLabel(v,@"服务商",302);
    aiProvider = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(135,302,370,26) pullsDown:NO];
    [aiProvider addItemsWithTitles:@[@"DeepSeek",@"OpenAI",@"Ollama（本机）",@"自定义（兼容 OpenAI）"]];
    aiProvider.target = self;
    aiProvider.action = @selector(aiPreset:);
    [v addSubview:aiProvider];
    aiURL = [NSTextField new]; aiModel = [NSTextField new]; aiKey = [NSSecureTextField new];
    NSArray *fields = @[aiURL,aiModel,aiKey];
    for (int i=0;i<3;i++) {
        MakeLabel(v,@[@"API 地址",@"模型名称",@"API Key"][i],264-i*38);
        NSTextField *f = fields[i];
        f.frame = NSMakeRect(138,264-i*38,364,24);
        [v addSubview:f];
    }
    [self aiPreset:aiProvider];
    NSTextField *help = [NSTextField wrappingLabelWithString:@"从服务商控制台复制密钥，本机 Ollama 可留空。模型名按账号可用列表填写。测试及对局分析会调用模型，可能产生费用。启用后自动发送问题和相关对局信息。"];
    help.frame = NSMakeRect(24,116,482,60);
    [v addSubview:help];
    aiStatus = [NSTextField wrappingLabelWithString:@"尚未设置 AI 模型，请选择服务商并填写密钥。"];
    aiStatus.frame = NSMakeRect(24,62,482,46);
    [v addSubview:aiStatus];
    NSString *reply = [[self runCapture:@[@"--ai-get"]] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSArray *parts = [reply componentsSeparatedByString:@"\n"];
    if (parts.count == 2) {
        NSInteger i = 0;
        for (;i<3;i++) {
            [aiProvider selectItemAtIndex:i];
            [self aiPreset:aiProvider];
            if ([aiURL.stringValue isEqualToString:parts[0]]) break;
        }
        [aiProvider selectItemAtIndex:i];
        aiURL.stringValue = parts[0]; aiModel.stringValue = parts[1];
        aiStatus.stringValue = @"已配置。地址不变时留空可沿用已保存的密钥。";
    } else if (reply.length) aiStatus.stringValue = reply;
    for (int i=0;i<3;i++) {
        NSButton *button = [NSButton buttonWithTitle:@[@"测试并保存",@"清除配置",@"关闭"][i] target:self action:i==2 ? @selector(closeAI:) : @selector(aiAction:)];
        button.tag = i+1;
        button.frame = NSMakeRect(i==2 ? 382 : 20+i*134,18,126,32);
        [v addSubview:button];
    }
    [settingsWindow beginSheet:aiPanel completionHandler:nil];
}
- (void)openSettings:(id)sender {
    if (worker) { [self log:@"请先停止当前教练或操作。\n"]; return; }
    NSString *text = [self runCapture:@[@"--settings-get"]];
    if (!text) { [self log:@"无法读取设置，请检查应用是否完整。\n"]; return; }
    NSMutableDictionary *values = [NSMutableDictionary dictionary];
    for (NSString *line in [text componentsSeparatedByCharactersInSet:[NSCharacterSet newlineCharacterSet]]) {
        NSRange eq = [line rangeOfString:@"="];
        if (eq.location != NSNotFound && eq.location > 0)
            values[[line substringToIndex:eq.location]] = [line substringFromIndex:eq.location+1];
    }
    if (settingsWindow) {
        [settingsWindow orderOut:nil];
        [settingsWindow close];
        settingsWindow = nil;
    }
    settingsWindow = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,540,680)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable
        backing:NSBackingStoreBuffered defer:NO];
    settingsWindow.releasedWhenClosed = NO;
    settingsWindow.title = @"D2Buddy AI · 设置";
    NSView *v = settingsWindow.contentView;
    NSTextField *title = [NSTextField labelWithString:@"教练设置"];
    title.font = [NSFont systemFontOfSize:21 weight:NSFontWeightSemibold];
    title.frame = NSMakeRect(24,632,490,30);
    [v addSubview:title];
    CGFloat y = 594;
    MakeLabel(v, @"教练模式", y);
    MakePopup(v, @[@"大局（默认）", @"细节（更多对线提醒）"], 101, y,
              [values[@"coach_mode"] isEqualToString:@"detailed"] ? 1 : 0);
    y -= 38;
    MakeLabel(v, @"游戏模式", y);
    NSArray *gameCodes = @[@"auto",@"ranked",@"allpick",@"turbo"];
    NSArray *gameTitles = @[@"自动识别",@"排位",@"普通匹配",@"极速"];
    NSInteger gameIndex = [gameCodes indexOfObject:values[@"game_mode"] ?: @""];
    if (gameIndex == NSNotFound) gameIndex = 0;
    MakePopup(v, gameTitles, 102, y, gameIndex);
    y -= 38;
    MakeLabel(v, @"段位参考", y);
    NSArray *bracketTitles = @[@"不设置（全部段位）",@"1 先锋",@"2 卫士",@"3 骑士",@"4 尊享",@"5 传说",@"6 万古",@"7 超凡",@"8 冠绝"];
    NSInteger bracketIndex = MIN(MAX([values[@"stats_bracket"] integerValue], 0), 8);
    MakePopup(v, bracketTitles, 103, y, bracketIndex);
    y -= 38;
    MakeLabel(v, @"语音触发", y);
    MakePopup(v, @[@"自由麦（VAD 过滤）", @"唤醒词 + 对话窗口"], 104, y,
              [values[@"voice_trigger_mode"] isEqualToString:@"wake_word"] ? 1 : 0);
    y -= 38;
    MakeLabel(v, @"唤醒词", y);
    MakeInput(v, 105, y, values[@"wake_word"] ?: @"小布丁");
    y -= 38;
    MakeLabel(v, @"追问窗口（秒，5–60）", y);
    MakeInput(v, 106, y, values[@"voice_followup_sec"] ?: @"18");
    y -= 38;
    MakeLabel(v, @"句末静音（毫秒，250–1500）", y);
    MakeInput(v, 107, y, values[@"voice_endpoint_ms"] ?: @"360");
    NSButton *autoBoard = [NSButton checkboxWithTitle:@"保存对局后自动更新成长看板" target:nil action:nil];
    autoBoard.frame = NSMakeRect(180,322,330,24);
    autoBoard.tag = 108;
    autoBoard.state = [values[@"auto_dashboard"] isEqualToString:@"1"] ? NSControlStateValueOn : NSControlStateValueOff;
    [v addSubview:autoBoard];
    NSButton *barge = [NSButton checkboxWithTitle:@"允许说话打断当前播报" target:nil action:nil];
    barge.frame = NSMakeRect(180,294,330,24);
    barge.tag = 109;
    barge.state = [values[@"voice_barge_in"] isEqualToString:@"1"] ? NSControlStateValueOn : NSControlStateValueOff;
    [v addSubview:barge];
    MakeLabel(v, @"启动教练", 264);
    MakePopup(v, @[@"中文播报（不开麦）",@"仅文字"], 120, 264, [values[@"read_aloud"] integerValue]);
    MakeLabel(v, @"局势识别", 234);
    MakePopup(v, @[@"仅游戏数据",@"额外分析游戏画面（本地）"], 121, 234, [values[@"local_vision"] integerValue]);
    MakeLabel(v, @"悬浮窗位置", 204);
    MakePopup(v, @[@"右上角",@"左上角"], 122, 204, [values[@"panel_side"] integerValue]);
    MakeLabel(v, @"背景", 174);
    MakePopup(v, @[@"半透明",@"更透明",@"深色"], 123, 174, [values[@"panel_alpha"] integerValue]);
    MakeLabel(v, @"提醒字号", 144);
    MakePopup(v, @[@"标准",@"大字"], 124, 144, [values[@"panel_font"] integerValue]);
    MakeLabel(v, @"字幕保留", 114);
    MakePopup(v, @[@"4 秒",@"8 秒",@"12 秒"], 125, 114, [values[@"panel_hold"] integerValue]);
    MakeLabel(v, @"语音模型", 80);
    NSTextField *modelStatus = [NSTextField wrappingLabelWithString:@""];
    modelStatus.frame = NSMakeRect(180,72,330,34);
    modelStatus.font = [NSFont systemFontOfSize:12];
    modelStatus.textColor = [NSColor secondaryLabelColor];
    modelStatus.tag = 110;
    NSString *state = values[@"voice_models_status"] ?: @"missing";
    NSInteger mb = [values[@"voice_models_mb"] integerValue];
    if ([state isEqualToString:@"ready"]) {
        modelStatus.stringValue = [NSString stringWithFormat:@"已就绪（占用约 %ld MB）", (long)mb];
    } else if ([state isEqualToString:@"incomplete"]) {
        modelStatus.stringValue = @"下载不完整，点击「语音教练」可继续或重新下载";
    } else {
        modelStatus.stringValue = @"未下载，首次点击「语音教练」会自动下载";
    }
    [v addSubview:modelStatus];
    NSButton *remove = [NSButton buttonWithTitle:@"清理语音模型" target:self action:@selector(deleteVoiceModels:)];
    remove.frame = NSMakeRect(390,24,120,32);
    remove.enabled = ![state isEqualToString:@"missing"];
    [v addSubview:remove];
    NSButton *save = [NSButton buttonWithTitle:@"保存" target:self action:@selector(saveSettings:)];
    save.frame = NSMakeRect(24,24,100,32);
    [v addSubview:save];
    NSButton *cancel = [NSButton buttonWithTitle:@"取消" target:self action:@selector(closeSettings:)];
    cancel.frame = NSMakeRect(132,24,80,32);
    [v addSubview:cancel];
    NSButton *ai = [NSButton buttonWithTitle:@"AI 模型…" target:self action:@selector(openAI:)];
    ai.frame = NSMakeRect(226,24,130,32);
    [v addSubview:ai];
    [settingsWindow center];
    [settingsWindow makeKeyAndOrderFront:nil];
}
- (void)closeSettings:(id)sender {
    if (settingsWindow) {
        [settingsWindow orderOut:nil];
        [settingsWindow close];
        settingsWindow = nil;
    }
}
- (void)saveSettings:(id)sender {
    NSView *v = settingsWindow.contentView;
    NSPopUpButton *coach = (NSPopUpButton *)[v viewWithTag:101];
    NSPopUpButton *game = (NSPopUpButton *)[v viewWithTag:102];
    NSPopUpButton *bracket = (NSPopUpButton *)[v viewWithTag:103];
    NSPopUpButton *trigger = (NSPopUpButton *)[v viewWithTag:104];
    NSTextField *wake = (NSTextField *)[v viewWithTag:105];
    NSTextField *follow = (NSTextField *)[v viewWithTag:106];
    NSTextField *endpoint = (NSTextField *)[v viewWithTag:107];
    NSButton *autoBoard = (NSButton *)[v viewWithTag:108];
    NSButton *barge = (NSButton *)[v viewWithTag:109];
    NSString *wakeWord = [wake.stringValue stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
    if (!wakeWord.length || wakeWord.length > 24) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"唤醒词无效";
        alert.informativeText = @"请填写 1 到 24 个字符的唤醒词，例如「小布丁」。";
        [alert runModal];
        return;
    }
    NSCharacterSet *space = [NSCharacterSet whitespaceAndNewlineCharacterSet];
    NSInteger followSec = [[follow.stringValue stringByTrimmingCharactersInSet:space] integerValue];
    if (followSec < 5 || followSec > 60) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"追问窗口无效";
        alert.informativeText = @"请输入 5 到 60 之间的整数秒。";
        [alert runModal];
        return;
    }
    NSInteger endpointMs = [[endpoint.stringValue stringByTrimmingCharactersInSet:space] integerValue];
    if (endpointMs < 250 || endpointMs > 1500) {
        NSAlert *alert = [NSAlert new];
        alert.messageText = @"句末静音无效";
        alert.informativeText = @"请输入 250 到 1500 之间的整数毫秒。";
        [alert runModal];
        return;
    }
    NSArray *gameCodes = @[@"auto",@"ranked",@"allpick",@"turbo"];
    NSString *coachValue = coach.indexOfSelectedItem == 0 ? @"macro" : @"detailed";
    NSString *gameValue = gameCodes[(NSUInteger)game.indexOfSelectedItem];
    NSString *triggerValue = trigger.indexOfSelectedItem == 0 ? @"open_mic_vad" : @"wake_word";
    NSArray *args = @[
        @"--settings-set", [@"read_aloud=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:120] indexOfSelectedItem]],
        @"--settings-set", [@"local_vision=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:121] indexOfSelectedItem]],
        @"--settings-set", [@"panel_side=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:122] indexOfSelectedItem]],
        @"--settings-set", [@"panel_alpha=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:123] indexOfSelectedItem]],
        @"--settings-set", [@"panel_font=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:124] indexOfSelectedItem]],
        @"--settings-set", [@"panel_hold=" stringByAppendingFormat:@"%ld", (long)[(NSPopUpButton *)[v viewWithTag:125] indexOfSelectedItem]],
        @"--settings-set", [@"coach_mode=" stringByAppendingString:coachValue],
        @"--settings-set", [@"game_mode=" stringByAppendingString:gameValue],
        @"--settings-set", [@"stats_bracket=" stringByAppendingFormat:@"%ld", (long)bracket.indexOfSelectedItem],
        @"--settings-set", [@"auto_dashboard=" stringByAppendingString:(autoBoard.state == NSControlStateValueOn ? @"1" : @"0")],
        @"--settings-set", [@"voice_trigger_mode=" stringByAppendingString:triggerValue],
        @"--settings-set", [@"wake_word=" stringByAppendingString:wakeWord],
        @"--settings-set", [@"voice_followup_sec=" stringByAppendingFormat:@"%ld", (long)followSec],
        @"--settings-set", [@"voice_endpoint_ms=" stringByAppendingFormat:@"%ld", (long)endpointMs],
        @"--settings-set", [@"voice_barge_in=" stringByAppendingString:(barge.state == NSControlStateValueOn ? @"1" : @"0")]
    ];
    [self closeSettings:nil];
    [self runWorker:args mode:@"settings"];
}
- (void)deleteVoiceModels:(id)sender {
    NSAlert *alert = [NSAlert new];
    alert.messageText = @"清理已下载的语音模型？";
    alert.informativeText = @"会删除用户数据目录中的本地模型。下次使用语音教练时需要重新下载。";
    [alert addButtonWithTitle:@"删除"];
    [alert addButtonWithTitle:@"取消"];
    [alert beginSheetModalForWindow:settingsWindow completionHandler:^(NSModalResponse response) {
        if (response != NSAlertFirstButtonReturn) return;
        [self closeSettings:nil];
        [self runWorker:@[@"--voice-models-remove"] mode:@"models"];
    }];
}
- (void)showRoles:(NSButton *)sender {
    if ([currentMode isEqualToString:@"voice"]) {
        [self log:@"请直接说出位置，例如“我打三号位”。\n"];
        return;
    }
    if (!input || ![currentMode isEqualToString:@"watch"]) {
        [self log:@"请先启动教练并进入游戏。\n"];
        return;
    }
    NSMenu *menu = [NSMenu new];
    NSArray *roles = @[@"0  清除位置",@"1  优势路核心",@"2  中路",@"3  劣势路核心",@"4  游走辅助",@"5  保护辅助"];
    for (NSInteger i=0; i<roles.count; i++) {
        NSMenuItem *item = [menu addItemWithTitle:roles[i] action:@selector(selectRole:) keyEquivalent:@""];
        item.tag = i;
        item.target = self;
    }
    [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0,0) inView:sender];
}
- (void)selectRole:(NSMenuItem *)item {
    NSString *key = [NSString stringWithFormat:@"%ld\n",(long)item.tag];
    if (![input.fileHandleForWriting writeData:[key dataUsingEncoding:NSUTF8StringEncoding] error:NULL])
        [self log:@"教练连接已关闭。\n"];
}
- (void)click:(NSButton *)button {
    NSInteger tag = button.tag;
    if (tag==1) {
        [self refreshStatus];
        return;
    }
    if (tag==8) {
        [NSPasteboard.generalPasteboard clearContents];
        [NSPasteboard.generalPasteboard setString:@"-gamestateintegration" forType:NSPasteboardTypeString];
        [self log:@"已复制启动选项。请保留已有的选项。\n"];
        return;
    }
    if (tag==12) {
        if (worker) { [self log:@"请先停止当前教练或操作。\n"]; return; }
        [self openSettings:button];
        return;
    }
    if (tag>=4 && tag<=7) {
        if (!worker || !currentMode) { [self log:@"请先启动教练并进入游戏。\n"]; return; }
        if (![currentMode isEqualToString:@"watch"]) { [self log:@"语音教练运行时请直接说话提问。\n"]; return; }
        NSString *key = @[@"i\n",@"f\n",@"h\n",@"r\n"][tag-4];
        [input.fileHandleForWriting writeData:[key dataUsingEncoding:NSUTF8StringEncoding] error:NULL];
        return;
    }
    if (worker) {
        if ((tag==2 && [currentMode isEqualToString:@"watch"]) ||
            (tag==11 && [currentMode isEqualToString:@"voice"])) {
            [worker terminate];
        } else if (tag==2 || tag==11) {
            [self log:@"另一种教练正在运行，请先停止当前模式。\n"];
        } else {
            [self log:@"请先停止当前教练或操作。\n"];
        }
        return;
    }
    if (tag==0) [self runWorker:@[@"--desktop-setup"] mode:@"setup"];
    else if (tag==2) [self runWorker:@[@"--watch-dota"] mode:@"watch"];
    else if (tag==3) [self runWorker:@[@"--dashboard",@"--open"] mode:@"dashboard"];
    else if (tag==9) [self runWorker:@[@"--export-diagnostics"] mode:@"diagnostics"];
    else if (tag==10) [self runWorker:@[@"--download-update"] mode:@"update"];
    else if (tag==11) [self runWorker:@[@"--desktop-voice"] mode:@"voice"];
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender { return YES; }
- (void)applicationWillTerminate:(NSNotification *)note {
    if (worker.running) [worker terminate];
    if (statusTask.running) [statusTask terminate];
}
@end

int main(void) {
    @autoreleasepool {
        signal(SIGPIPE,SIG_IGN);
        __attribute__((objc_precise_lifetime)) Desktop *delegate = [Desktop new];
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyRegular];
        NSApp.delegate = delegate;
        [NSApp run];
        (void)delegate;
    }
    return 0;
}
