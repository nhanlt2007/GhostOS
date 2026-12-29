// Dedicated AppKit target for the AX smoke test. No access to user documents.
#import <Cocoa/Cocoa.h>
// Expose the backing NSTextField value explicitly, even without a system AX client.
@interface TestField : NSTextField
@end
@implementation TestField
- (id)accessibilityValue { return self.stringValue; }
- (void)setAccessibilityValue:(id)value {
    if (self.isEnabled && self.isEditable && [value isKindOfClass:NSString.class]) self.stringValue = value;
}
@end
@interface Fixture : NSObject <NSApplicationDelegate>
@property(strong) NSWindow *window;
@property(strong) NSTextField *field;
@property BOOL internalTest;
@end
@implementation Fixture
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    self.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,390,152)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    self.window.title = @"GhostOS AX Test";
    NSTextField *info = [NSTextField labelWithString:@"GhostOS  /  Accessibility check"];
    info.frame = NSMakeRect(20,107,350,23);
    self.field = [[TestField alloc] initWithFrame:NSMakeRect(20,64,350,28)];
    NSButton *verify = [NSButton buttonWithTitle:@"Verify GhostOS" target:self action:@selector(verify:)];
    verify.frame = NSMakeRect(210,16,165,34);
    [self.field setAccessibilityElement:YES];
    [self.field setAccessibilityRole:NSAccessibilityTextFieldRole];
    [verify setAccessibilityElement:YES];
    [verify setAccessibilityRole:NSAccessibilityButtonRole];
    [verify setAccessibilityTitle:@"Verify GhostOS"];
    for (NSView *v in @[info, self.field, verify]) [self.window.contentView addSubview:v];
    [self.window center];
    [self.window makeKeyAndOrderFront:nil];
    if (!self.internalTest) [self.window makeFirstResponder:self.field];
    [NSApp activateIgnoringOtherApps:YES];
    if (self.internalTest) {
        [self.window makeFirstResponder:nil];
        dispatch_async(dispatch_get_main_queue(), ^{
            // Walk only our own view hierarchy. Never ask for system-wide AX privileges.
            BOOL sawField = NO, sawButton = NO;
            for (NSView *v in self.window.contentView.subviews) {
                if (v == self.field && [v.accessibilityRole isEqualToString:NSAccessibilityTextFieldRole]) sawField = YES;
                if (v == verify && [v.accessibilityRole isEqualToString:NSAccessibilityButtonRole] &&
                    [v.accessibilityTitle isEqualToString:@"Verify GhostOS"]) sawButton = YES;
            }
            if (!sawField || !sawButton) { fprintf(stderr,"Unexpected accessibility roles or title\n"); exit(4); }
            [self.field setAccessibilityValue:@"GhostOS AX 2026"];
            if (![[self.field accessibilityValue] isEqual:@"GhostOS AX 2026"]) {
                fprintf(stderr,"AX value did not round-trip\n"); exit(5);
            }
            puts("AppKit AXTextField + AXButton | accessibilityValue verified");
            fflush(stdout);
            if (![verify accessibilityPerformPress]) { fprintf(stderr,"AX press refused\n"); exit(6); }
        });
    }
    [NSTimer scheduledTimerWithTimeInterval:10 repeats:NO block:^(NSTimer *timer){exit(3);}];
}
- (void)verify:(id)sender {
    if (![self.field.stringValue isEqualToString:@"GhostOS AX 2026"]) exit(2);
    puts("AX_CALLBACK_OK");
    fflush(stdout);
    [NSApp terminate:nil];
}
@end
int main(int argc, const char **argv) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        __attribute__((objc_precise_lifetime)) Fixture *fixture = [Fixture new];
        fixture.internalTest = argc==2 && strcmp(argv[1],"--internal")==0;
        NSApp.delegate = fixture;
        [NSApp run];
    }
    return 0;
}
