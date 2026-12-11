// A UIKit app for measuring the on-screen keyboard in Apple's Simulator; Ycode
// doesn't run it. It logs each keyboard notification with its userInfo, the
// CAAnimation UIKit makes for a view animated with the notification's
// duration and curve (a CASpringAnimation for curve 7), that view's
// presentation-layer position at every display link frame, and the
// notifications as the focus moves between fields of the same and another
// keyboard type, then resigns. PROBE_SCENE (SIMCTL_CHILD_PROBE_SCENE) holds
// `switch` to move the focus, and `landscape` or `portrait` to fix the
// orientation; set UIRequiresFullScreen in its Info.plist so that iPads honor
// it. Build and run, with the iOS Simulator SDK:
//
//   xcrun clang -fobjc-arc -target arm64-apple-ios17.0-simulator \
//     -isysroot $(xcrun --sdk iphonesimulator --show-sdk-path) \
//     -framework UIKit -framework QuartzCore -framework CoreGraphics \
//     uikit_keyboard_probe.m -o Probe.app/Probe
//   codesign -s - Probe.app && xcrun simctl install <udid> Probe.app
//   SIMCTL_CHILD_PROBE_SCENE=landscape,switch xcrun simctl launch <udid> <bundle id>
//
// and read the `YKP` lines with `xcrun simctl spawn <udid> log stream`.
#import <UIKit/UIKit.h>
#import <QuartzCore/QuartzCore.h>

static NSString *R(CGRect r) { return [NSString stringWithFormat:@"%g,%g,%g,%g", r.origin.x, r.origin.y, r.size.width, r.size.height]; }

@interface VC : UIViewController
@property(nonatomic, strong) NSArray<UITextField *> *fields;
@property(nonatomic, strong) UIView *probe;
@property(nonatomic) CFTimeInterval start;
@property(nonatomic) CFTimeInterval animStart;
@end

@implementation VC
- (void)viewDidLoad {
  [super viewDidLoad];
  self.view.backgroundColor = UIColor.whiteColor;
  NSMutableArray *fields = [NSMutableArray array];
  NSArray *types = @[@(UIKeyboardTypeDefault), @(UIKeyboardTypeDefault), @(UIKeyboardTypeNumberPad), @(UIKeyboardTypeEmailAddress)];
  for (NSUInteger i = 0; i < types.count; i++) {
    UITextField *f = [[UITextField alloc] initWithFrame:CGRectMake(20, 80 + 50 * i, 300, 40)];
    f.borderStyle = UITextBorderStyleRoundedRect;
    f.keyboardType = [types[i] integerValue];
    f.placeholder = [NSString stringWithFormat:@"Field %lu", (unsigned long)i];
    [self.view addSubview:f];
    [fields addObject:f];
  }
  self.fields = fields;
  self.probe = [[UIView alloc] initWithFrame:CGRectZero];
  self.probe.hidden = YES;
  [self.view addSubview:self.probe];
  NSNotificationCenter *c = NSNotificationCenter.defaultCenter;
  for (NSString *name in @[UIKeyboardWillChangeFrameNotification, UIKeyboardWillShowNotification, UIKeyboardDidChangeFrameNotification, UIKeyboardDidShowNotification, UIKeyboardWillHideNotification, UIKeyboardDidHideNotification]) {
    [c addObserver:self selector:@selector(note:) name:name object:nil];
  }
  self.start = CACurrentMediaTime();
}
- (void)viewDidAppear:(BOOL)animated {
  [super viewDidAppear:animated];
  NSLog(@"YKP appear bounds=%@ screen=%@", R(self.view.bounds), R(UIScreen.mainScreen.bounds));
  NSString *scene = NSProcessInfo.processInfo.environment[@"PROBE_SCENE"] ?: @"";
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 1 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
    NSLog(@"YKP step focus0");
    [self.fields[0] becomeFirstResponder];
  });
  if ([scene containsString:@"switch"]) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      NSLog(@"YKP step focus1 (same type)");
      [self.fields[1] becomeFirstResponder];
    });
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      NSLog(@"YKP step focus2 (number pad)");
      [self.fields[2] becomeFirstResponder];
    });
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 7 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
      NSLog(@"YKP step focus3 (email)");
      [self.fields[3] becomeFirstResponder];
    });
  }
  dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 9 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
    NSLog(@"YKP step resign");
    [self.view endEditing:YES];
  });
}
- (UIInterfaceOrientationMask)supportedInterfaceOrientations {
  NSString *scene = NSProcessInfo.processInfo.environment[@"PROBE_SCENE"] ?: @"";
  return [scene containsString:@"landscape"] ? UIInterfaceOrientationMaskLandscapeRight : [scene containsString:@"portrait"] ? UIInterfaceOrientationMaskPortrait : UIInterfaceOrientationMaskAll;
}
- (void)tick:(CADisplayLink *)link {
  CFTimeInterval t = CACurrentMediaTime() - self.animStart;
  CALayer *p = self.probe.layer.presentationLayer;
  NSLog(@"YKP curve t=%.4f y=%.3f", t, p.frame.origin.y);
  if (t > 0.75) [link invalidate];
}
- (void)note:(NSNotification *)n {
  NSDictionary *i = n.userInfo;
  CGRect b = [i[UIKeyboardFrameBeginUserInfoKey] CGRectValue];
  CGRect e = [i[UIKeyboardFrameEndUserInfoKey] CGRectValue];
  double d = [i[UIKeyboardAnimationDurationUserInfoKey] doubleValue];
  long curve = [i[UIKeyboardAnimationCurveUserInfoKey] integerValue];
  NSLog(@"YKP t=%.3f %@ begin=%@ end=%@ dur=%g curve=%ld local=%@ keys=%lu", CACurrentMediaTime() - self.start, n.name, R(b), R(e), d, curve, i[UIKeyboardIsLocalUserInfoKey], (unsigned long)i.count);
  if ([n.name isEqualToString:UIKeyboardWillShowNotification] || [n.name isEqualToString:UIKeyboardWillHideNotification]) {
    [UIView animateWithDuration:d delay:0 options:(UIViewAnimationOptions)(curve << 16) animations:^{
      self.probe.frame = CGRectMake(0, self.probe.frame.origin.y == 0 ? 100 : 0, 0, 0);
      [self.probe layoutIfNeeded];
      CAAnimation *a = [self.probe.layer animationForKey:@"position"];
      if ([a isKindOfClass:[CASpringAnimation class]]) {
        CASpringAnimation *s = (CASpringAnimation *)a;
        NSLog(@"YKP anim spring mass=%g stiffness=%g damping=%g v0=%g duration=%g settling=%g", s.mass, s.stiffness, s.damping, s.initialVelocity, s.duration, s.settlingDuration);
      } else if ([a isKindOfClass:[CABasicAnimation class]]) {
        CAMediaTimingFunction *f = a.timingFunction; float p1[2], p2[2];
        [f getControlPointAtIndex:1 values:p1]; [f getControlPointAtIndex:2 values:p2];
        NSLog(@"YKP anim basic %@ duration=%g cp=%g,%g,%g,%g", NSStringFromClass(a.class), a.duration, p1[0], p1[1], p2[0], p2[1]);
      } else {
        NSLog(@"YKP anim other %@", a);
      }
    } completion:nil];
    self.animStart = CACurrentMediaTime();
    CADisplayLink *link = [CADisplayLink displayLinkWithTarget:self selector:@selector(tick:)];
    [link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
  }
  if ([n.name hasPrefix:@"UIKeyboardDid"]) {
    // Where the keyboard's views are now.
    for (UIWindow *w in UIApplication.sharedApplication.windows) {
      NSLog(@"YKP window %@ %@", NSStringFromClass(w.class), R(w.frame));
    }
  }
}
@end

@interface AppDelegate : UIResponder <UIApplicationDelegate>
@property(nonatomic, strong) UIWindow *window;
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)o {
  self.window = [[UIWindow alloc] initWithFrame:UIScreen.mainScreen.bounds];
  self.window.rootViewController = [VC new];
  [self.window makeKeyAndVisible];
  return YES;
}
@end

int main(int argc, char **argv) {
  @autoreleasepool { return UIApplicationMain(argc, argv, nil, NSStringFromClass(AppDelegate.class)); }
}
