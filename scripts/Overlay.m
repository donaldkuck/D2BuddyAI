#import <Cocoa/Cocoa.h>

@interface CoachPanel : NSPanel
@end
@implementation CoachPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
@end

static CoachPanel *panel;
static NSTextField *status, *advice, *outlook, *goal;
static NSColor *mint;
static NSDictionary *latest;
static double received;
static BOOL hidden, leftSide, forceCompact;
static int opacityStep;
static void applyOpacity(void) {
    const CGFloat alpha[] = {.55, .35, .80};
    panel.contentView.layer.backgroundColor =
        [NSColor colorWithSRGBRed:.045 green:.085 blue:.13 alpha:alpha[opacityStep]].CGColor;
}

static NSTextField *label(NSString *title, int x, int y, int width, int size, int lines, NSColor *color) {
    NSTextField *field = [NSTextField wrappingLabelWithString:title];
    field.font = [NSFont systemFontOfSize:size weight:size >= 15 ? NSFontWeightSemibold : NSFontWeightMedium];
    field.textColor = color;
    NSShadow *shadow = [NSShadow new];
    shadow.shadowColor = [NSColor.blackColor colorWithAlphaComponent:.95];
    shadow.shadowOffset = NSMakeSize(0, -1);
    shadow.shadowBlurRadius = 2;
    field.shadow = shadow;
    field.maximumNumberOfLines = lines;
    field.cell.truncatesLastVisibleLine = YES;
    int height = (size + 6) * lines;
    field.autoresizingMask = NSViewMinYMargin;
    field.frame = NSMakeRect(x, 218-y-height, width, height);
    [panel.contentView addSubview:field];
    return field;
}

// AppKit points, including negative coordinates on secondary screens.
static NSRect placement(NSRect area) {
    if (area.size.width < 640 || area.size.height < 360) return NSZeroRect;
    BOOL active = [latest[@"compact"] isEqual:@YES] && NSProcessInfo.processInfo.systemUptime - received < 8;
    CGFloat height = forceCompact || active || area.size.width < 1280 || area.size.height < 800 ? 112 : 218;
    CGFloat gap = MAX(52, round(area.size.height * .09));
    return NSMakeRect(leftSide ? NSMinX(area)+18 : NSMaxX(area)-326, NSMaxY(area)-gap-height, 308, height);
}

static NSRect gameArea(pid_t pid) {
    NSArray *screens = NSScreen.screens;
    if (!screens.count) return NSZeroRect;
    CGFloat top = NSMaxY([screens.firstObject frame]);
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    NSRect best = NSZeroRect;
    for (NSDictionary *info in windows) {
        if ([info[(id)kCGWindowOwnerPID] intValue] != pid || [info[(id)kCGWindowLayer] intValue] != 0) continue;
        CGRect bounds;
        if (!CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)info[(id)kCGWindowBounds], &bounds)) continue;
        bounds.origin.y = top - CGRectGetMaxY(bounds);
        for (NSScreen *screen in screens) {
            NSRect area = NSIntersectionRect(screen.visibleFrame, bounds);
            if (area.size.width * area.size.height > best.size.width * best.size.height) best = area;
        }
    }
    return best;
}

static void positionPanel(NSRect frame) {
    if (!NSEqualRects(panel.frame, frame)) {
        [panel setFrame:frame display:YES];
        for (NSView *view in panel.contentView.subviews)
            view.hidden = NSMinY(view.frame) < 0;
    }
}

static void followGame(void) {
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    BOOL show = !hidden && ([front.bundleIdentifier isEqual:@"com.valvesoftware.dota2"] ||
                            [front.executableURL.lastPathComponent isEqual:@"dota2"]);
    NSRect frame = show ? placement(gameArea(front.processIdentifier)) : NSZeroRect;
    if (!NSIsEmptyRect(frame)) {
        positionPanel(frame);
        if (!panel.visible) [panel orderFrontRegardless];
    } else if (panel.visible) [panel orderOut:nil];
}

static void refresh(void) {
    if (latest && NSProcessInfo.processInfo.systemUptime - received < 8) {
        status.stringValue = [@"●  已连接   " stringByAppendingString:latest[@"clock"]];
        status.textColor = mint;
        advice.stringValue = [latest[@"advice"] length] ? latest[@"advice"] : @"暂无新提醒";
        outlook.stringValue = [latest[@"outlook"] length] ? latest[@"outlook"] : @"等待比赛开始";
        goal.stringValue = latest[@"goal"];
    } else {
        status.stringValue = latest ? @"○  数据已过期" : @"○  等待推送";
        status.textColor = NSColor.systemOrangeColor;
        advice.stringValue = latest ? @"等待恢复连接" : @"已就绪，等待对局数据";
        outlook.stringValue = @"—";
        goal.stringValue = @"在 D2Buddy 主窗口点「本局位置」";
    }
}

static void update(NSData *line) {
    if (line.length <= 10) {
        NSString *cmd = [[NSString alloc] initWithData:line encoding:NSUTF8StringEncoding];
        cmd = [cmd stringByTrimmingCharactersInSet:NSCharacterSet.newlineCharacterSet];
        if ([cmd isEqual:@"toggle"]) hidden = !hidden;
        else if ([cmd isEqual:@"side"]) leftSide = !leftSide;
        else if ([cmd isEqual:@"compact"]) forceCompact = !forceCompact;
        else if ([cmd isEqual:@"opacity"]) {
            opacityStep = (opacityStep + 1) % 3;
            applyOpacity();
        } else return;
        followGame();
    } else {
        NSDictionary *data = [NSJSONSerialization JSONObjectWithData:line options:0 error:nil];
        if (![data isKindOfClass:NSDictionary.class]) return;
        for (NSString *key in @[@"clock", @"advice", @"outlook", @"goal"])
            if (![data[key] isKindOfClass:NSString.class]) return;
        latest = data;
        received = NSProcessInfo.processInfo.systemUptime;
    }
    refresh();
}

int main(int argc, char **argv) {
    @autoreleasepool {
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyAccessory];
        panel = [[CoachPanel alloc] initWithContentRect:NSMakeRect(0,0,308,218)
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        panel.opaque = NO;
        panel.backgroundColor = NSColor.clearColor;
        panel.ignoresMouseEvents = YES;
        panel.hidesOnDeactivate = NO;
        panel.level = NSFloatingWindowLevel;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorIgnoresCycle;
        panel.contentView.wantsLayer = YES;
        CALayer *layer = panel.contentView.layer;
        layer.cornerRadius = 14;
        NSDictionary *env = NSProcessInfo.processInfo.environment;
        leftSide = [env[@"D2_PANEL_SIDE"] boolValue];
        opacityStep = [env[@"D2_PANEL_ALPHA"] intValue];
        if (opacityStep < 0 || opacityStep > 2) opacityStep = 0;
        applyOpacity();
        layer.borderWidth = 1;
        layer.borderColor = [NSColor.whiteColor colorWithAlphaComponent:.15].CGColor;
        mint = [NSColor colorWithSRGBRed:.44 green:.92 blue:.78 alpha:1];
        NSColor *muted = [NSColor colorWithSRGBRed:.69 green:.77 blue:.84 alpha:1];
        label(@"D2BUDDY",16,13,80,12,1,mint);
        status = label(@"",100,13,192,12,1,mint);
        status.alignment = NSTextAlignmentRight;
        advice = label(@"",16,39,276,[env[@"D2_PANEL_FONT"] boolValue] ? 18 : 15,3,NSColor.whiteColor);
        label(@"局势",16,113,36,12,1,muted);
        outlook = label(@"",54,112,239,13,3,NSColor.whiteColor);
        label(@"训练",16,175,36,12,1,muted);
        goal = label(@"",54,174,239,13,2,mint);
        if (argc == 2 && !strcmp(argv[1],"--check")) {
            assert(!panel.canBecomeKeyWindow && !panel.canBecomeMainWindow && panel.ignoresMouseEvents);
            update([@"toggle\n" dataUsingEncoding:NSUTF8StringEncoding]);
            assert(hidden);
            update([NSData dataWithContentsOfFile:@"scripts/overlay-test.json"]);
            assert([advice.stringValue isEqual:@"测试提醒"] && [goal.stringValue isEqual:@"训练"]);
            NSArray *cases = [NSJSONSerialization JSONObjectWithData:
                [NSData dataWithContentsOfFile:@"scripts/overlay-layout.json"] options:0 error:nil];
            assert(cases.count >= 6);
            for (NSDictionary *item in cases) {
                CGFloat scale = [item[@"dpi"] doubleValue] / 96;
                NSRect area = NSMakeRect(-2048, 120, [item[@"width"] doubleValue]/scale, [item[@"height"] doubleValue]/scale);
                NSRect frame = placement(area);
                assert(frame.size.height == [item[@"panelHeight"] intValue]);
                if (NSIsEmptyRect(frame)) continue;
                assert(NSContainsRect(area, frame));
                positionPanel(frame);
                assert(!advice.hidden && !status.hidden && outlook.hidden == (frame.size.height == 112));
                assert(NSContainsRect(panel.contentView.bounds, advice.frame));
            }
            NSRect wide = NSMakeRect(-1920, 0, 1920, 1080);
            update([@"side\n" dataUsingEncoding:NSUTF8StringEncoding]);
            update([@"compact\n" dataUsingEncoding:NSUTF8StringEncoding]);
            update([@"opacity\n" dataUsingEncoding:NSUTF8StringEncoding]);
            assert(NSMinX(placement(wide)) == -1902 && placement(wide).size.height == 112);
            assert(panel.alphaValue == 1 && fabs(CGColorGetAlpha(layer.backgroundColor) - .35) < .01);
            update([@"side\n" dataUsingEncoding:NSUTF8StringEncoding]);
            update([@"compact\n" dataUsingEncoding:NSUTF8StringEncoding]);
            for (int i=0; i<2; i++) update([@"opacity\n" dataUsingEncoding:NSUTF8StringEncoding]);
            assert(NSMaxX(placement(wide)) == -18 && placement(wide).size.height == 218);
            assert(panel.alphaValue == 1 && hidden && fabs(CGColorGetAlpha(layer.backgroundColor) - .55) < .01);
            NSMutableDictionary *busy = latest.mutableCopy;
            busy[@"compact"] = @YES;
            update([NSJSONSerialization dataWithJSONObject:busy options:0 error:nil]);
            assert(placement(wide).size.height == 112);
            update([@"compact\n" dataUsingEncoding:NSUTF8StringEncoding]);
            update([NSData dataWithContentsOfFile:@"scripts/overlay-test.json"]);
            assert(placement(wide).size.height == 112);
            update([@"compact\n" dataUsingEncoding:NSUTF8StringEncoding]);
            assert(placement(wide).size.height == 218);
            update([NSJSONSerialization dataWithJSONObject:busy options:0 error:nil]);
            received -= 9;
            assert(placement(wide).size.height == 218);
            refresh();
            assert([outlook.stringValue isEqual:@"—"] && ![advice.stringValue isEqual:@"测试提醒"]);
            puts("Overlay checks passed");
            return 0;
        }
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
            char *buf = NULL;
            size_t capacity = 0;
            ssize_t n;
            while ((n = getline(&buf,&capacity,stdin)) > 0) @autoreleasepool {
                NSData *line = [NSData dataWithBytes:buf length:n];
                dispatch_async(dispatch_get_main_queue(), ^{ update(line); });
            }
            free(buf);
            dispatch_async(dispatch_get_main_queue(), ^{ [NSApp terminate:nil]; });
        });
        [NSTimer scheduledTimerWithTimeInterval:.5 repeats:YES block:^(NSTimer *timer){ followGame(); refresh(); }];
        [NSApp run];
    }
    return 0;
}
