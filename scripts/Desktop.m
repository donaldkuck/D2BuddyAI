#import <Cocoa/Cocoa.h>
#import <signal.h>

@interface Desktop : NSObject <NSApplicationDelegate> {
    NSWindow *window;
    NSTextView *output;
    NSButton *setup, *check, *start;
    NSTask *worker;
    NSPipe *input;
}
@end

@implementation Desktop
- (void)log:(NSString *)text {
    [output.textStorage appendAttributedString:[[NSAttributedString alloc] initWithString:text attributes:@{
        NSForegroundColorAttributeName:NSColor.labelColor, NSFontAttributeName:[NSFont systemFontOfSize:13]}]];
    if (output.string.length > 24000)
        [output.textStorage deleteCharactersInRange:NSMakeRange(0, 8000)];
    [output scrollToEndOfDocument:nil];
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,600,460)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.title = @"D2Buddy AI · 本地文字教练";
    NSTextField *title = [NSTextField labelWithString:@"连接 Dota 2"];
    title.font = [NSFont systemFontOfSize:23 weight:NSFontWeightSemibold];
    title.frame = NSMakeRect(24,400,550,34);
    [window.contentView addSubview:title];
    NSTextField *help = [NSTextField wrappingLabelWithString:
        @"首次使用请配置游戏连接。在 Steam 库中右键 Dota 2，打开「属性 → 通用」。\n在启动选项末尾用空格隔开，追加 -gamestateintegration，然后重启游戏。"];
    help.frame = NSMakeRect(24,344,555,48);
    help.font = [NSFont systemFontOfSize:14];
    [window.contentView addSubview:help];
    NSArray *titles = @[@"配置游戏连接",@"复制启动选项",@"检查连接",@"启动教练",
                        @"下一件装备",@"发育还是跟团",@"显示 / 隐藏面板",@"赛后复盘"];
    for (NSInteger i=0; i<titles.count; i++) {
        NSButton *button = [NSButton buttonWithTitle:titles[i] target:self action:@selector(click:)];
        button.tag = i;
        button.frame = NSMakeRect(18+(i%4)*141,i<4?300:18,140,38);
        [window.contentView addSubview:button];
        if (i==0) setup=button;
        if (i==2) check=button;
        if (i==3) start=button;
    }
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(24,70,552,214)];
    scroll.hasVerticalScroller = YES;
    output = [[NSTextView alloc] initWithFrame:NSMakeRect(0,0,530,214)];
    output.editable = NO;
    output.verticallyResizable = YES;
    output.autoresizingMask = NSViewWidthSizable;
    output.textContainer.widthTracksTextView = YES;
    output.textContainerInset = NSMakeSize(8,8);
    scroll.documentView = output;
    [window.contentView addSubview:scroll];
    [self log:@"教练已停止。配置完成后，日常只需点击「启动教练」。\n关闭窗口即可停止教练。\n"];
#ifdef TEST_SETUP
    [setup performClick:nil];
    return;
#endif
    [window center];
    [window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
}
- (void)click:(NSButton *)button {
    NSInteger tag = button.tag;
    if (tag==1) {
        [NSPasteboard.generalPasteboard clearContents];
        [NSPasteboard.generalPasteboard setString:@"-gamestateintegration" forType:NSPasteboardTypeString];
        [self log:@"已复制启动选项。请保留已有的选项。\n"];
        return;
    }
    if (tag>=4) {
        if (!input) { [self log:@"请先启动教练并进入游戏。\n"]; return; }
        NSString *key = @[@"i\n",@"f\n",@"h\n",@"r\n"][tag-4];
        [input.fileHandleForWriting writeData:[key dataUsingEncoding:NSUTF8StringEncoding] error:NULL];
        return;
    }
    if (worker) {
        if (worker.running && tag==3) [worker terminate];
        return;
    }
    BOOL live = tag==3;
    NSURL *root = NSBundle.mainBundle.resourceURL;
    NSTask *p = [NSTask new];
    p.executableURL = [root URLByAppendingPathComponent:@"d2buddy-ai"];
    p.currentDirectoryURL = root;
    p.arguments = @[live ? @"--watch-dota" : tag==0 ? @"--install-gsi-cfg" : @"--check-gsi"];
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
    input = live ? keyboard : nil;
    setup.enabled = check.enabled = NO;
    start.enabled = live;
    start.title = live ? @"停止教练" : @"启动教练";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        NSMutableData *pending = [NSMutableData data];
        while (YES) @autoreleasepool {
            NSData *data = pipe.fileHandleForReading.availableData;
            if (!data.length) break;
            [pending appendData:data];
            NSString *text = [[NSString alloc] initWithData:pending encoding:NSUTF8StringEncoding];
            if (!text && pending.length<65536) continue;
            pending.length = 0;
            if (text) dispatch_async(dispatch_get_main_queue(), ^{ [self log:text]; });
        }
        [p waitUntilExit];
        dispatch_async(dispatch_get_main_queue(), ^{
#ifdef TEST_SETUP
            exit(p.terminationStatus);
#endif
            self->worker = nil;
            self->input = nil;
            self->setup.enabled = self->check.enabled = self->start.enabled = YES;
            self->start.title = @"启动教练";
            [self log:live ? @"教练已停止。\n" : p.terminationStatus==0 ? @"操作完成。\n" :
                @"请确认 Steam 已安装 Dota 2，并检查游戏目录写入权限。\n"];
        });
    });
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)sender { return YES; }
- (void)applicationWillTerminate:(NSNotification *)note { if (worker.running) [worker terminate]; }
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
