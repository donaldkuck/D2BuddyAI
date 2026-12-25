#import <Cocoa/Cocoa.h>
#import <signal.h>

@interface Desktop : NSObject <NSApplicationDelegate> {
    NSWindow *window;
    NSTextView *output;
    NSButton *setup, *check, *start, *voice;
    NSTask *worker, *statusTask;
    NSPipe *input;
    NSString *currentMode;
}
@end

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
    window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,630,520)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = @"D2Buddy AI · 本地文字教练";
    NSTextField *title = [NSTextField labelWithString:@"连接 Dota 2"];
    title.font = [NSFont systemFontOfSize:23 weight:NSFontWeightSemibold];
    title.frame = NSMakeRect(24,474,580,34);
    [window.contentView addSubview:title];
    NSTextField *help = [NSTextField wrappingLabelWithString:
        @"首次使用请完全退出 Steam 和 Dota 2，再点「一键配置」。\n应用会安装连接配置、自动识别当前 Steam 账号，并在修改前备份原文件。"];
    help.frame = NSMakeRect(24,424,585,46);
    help.font = [NSFont systemFontOfSize:14];
    [window.contentView addSubview:help];
    NSArray *titles = @[@"一键配置",@"检查连接",@"启动教练",@"成长看板",
                        @"下一件装备",@"发育还是跟团",@"显示 / 隐藏面板",@"赛后复盘",
                        @"复制启动选项",@"导出诊断包",@"检查更新",@"语音教练"];
    for (NSInteger i=0; i<titles.count; i++) {
        NSButton *button = [NSButton buttonWithTitle:titles[i] target:self action:@selector(click:)];
        button.tag = i;
        NSInteger row = i / 4;
        NSInteger top = row==0 ? 372 : row==1 ? 84 : 32;
        button.frame = NSMakeRect(18+(i%4)*148,top,142,38);
        [window.contentView addSubview:button];
        if (i==0) setup=button;
        if (i==1) check=button;
        if (i==2) start=button;
        if (i==11) voice=button;
    }
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(18,134,594,226)];
    scroll.hasVerticalScroller = YES;
    output = [[NSTextView alloc] initWithFrame:NSMakeRect(0,0,574,226)];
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
            if ([mode isEqualToString:@"watch"]) {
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
    else if (tag==10) [self runWorker:@[@"--check-update"] mode:@"update"];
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
