// Records, in order, the application delegate callbacks and lifecycle
// notifications UIKit delivers, each with the applicationState the app sees
// at that moment, and the AppLifecycleState changes flutter_lifecycle.dart
// reports over the "ycode/lifecycle" method channel. Also counts CADisplayLink
// ticks and NSTimer firings, and logs both counts when the app enters the
// background and when it returns, so the test can check that frames stop
// while timers keep running.
//
// The log is an array of strings under "ycodeLifecycleLog" in the standard
// NSUserDefaults, which Ycode keeps in the app container:
//
//   d:<selector> s=<state>         an application delegate callback
//   n:<notification> s=<state>     a UIApplication notification
//   f:<state>                      a Flutter AppLifecycleState
//   bg dl=<ticks> t=<firings>      the counts on entering the background
//   fg dl=<ticks> t=<firings>      the counts on returning
//
// Build a Flutter 3.32.8 template with flutter_lifecycle.dart as its
// lib/main.dart and flutter_lifecycle.swift as its ios/Runner/AppDelegate.swift.
// Run "flutter build ios --simulator --debug --config-only", copy this file over
// ios/Runner/GeneratedPluginRegistrant.m, then build with xcodebuild so that
// Flutter does not regenerate the registrant.

#import "GeneratedPluginRegistrant.h"

#import <QuartzCore/QuartzCore.h>
#import <UIKit/UIKit.h>

// Formats a small integer without printf, which the compiler would turn into a
// fortified __snprintf_chk call.
static NSString *Integer(long value) {
  char digits[24];
  char *start = digits + sizeof(digits) - 1;
  BOOL negative = value < 0;
  unsigned long magnitude = negative ? (unsigned long)(-value) : (unsigned long)value;
  *start = 0;
  do {
    *--start = (char)('0' + magnitude % 10);
    magnitude /= 10;
  } while (magnitude > 0 && start > digits + 1);
  if (negative) {
    *--start = '-';
  }
  return [NSString stringWithUTF8String:start];
}

static NSMutableArray<NSString *> *lifecycleLog;
static long displayLinkTicks;
static long timerFirings;

static void Record(NSString *entry) {
  [lifecycleLog addObject:entry];
  [[NSUserDefaults standardUserDefaults] setObject:lifecycleLog forKey:@"ycodeLifecycleLog"];
}

static NSString *State(void) {
  return [@" s=" stringByAppendingString:Integer([[UIApplication sharedApplication] applicationState])];
}

static NSString *Counts(NSString *prefix) {
  NSString *text = [prefix stringByAppendingString:@" dl="];
  text = [text stringByAppendingString:Integer(displayLinkTicks)];
  text = [text stringByAppendingString:@" t="];
  return [text stringByAppendingString:Integer(timerFirings)];
}

@interface YcodeLifecycleProbe : NSObject
@end

@implementation YcodeLifecycleProbe

- (void)tick:(CADisplayLink *)link {
  displayLinkTicks++;
}

- (void)fire:(NSTimer *)timer {
  timerFirings++;
}

- (void)willResignActive:(NSNotification *)notification {
  Record([@"n:WillResignActive" stringByAppendingString:State()]);
}

- (void)didEnterBackground:(NSNotification *)notification {
  Record([@"n:DidEnterBackground" stringByAppendingString:State()]);
}

- (void)willEnterForeground:(NSNotification *)notification {
  Record([@"n:WillEnterForeground" stringByAppendingString:State()]);
}

- (void)didBecomeActive:(NSNotification *)notification {
  Record([@"n:DidBecomeActive" stringByAppendingString:State()]);
}

- (void)willTerminate:(NSNotification *)notification {
  Record([@"n:WillTerminate" stringByAppendingString:State()]);
}

@end

static YcodeLifecycleProbe *probe;

// The app delegate. flutter_lifecycle.swift starts the app with it.
@interface YcodeLifecycleAppDelegate : FlutterAppDelegate
@end

@implementation YcodeLifecycleAppDelegate

- (instancetype)init {
  return [super init];
}

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
  lifecycleLog = [NSMutableArray array];
  Record([@"d:didFinishLaunching" stringByAppendingString:State()]);
  [GeneratedPluginRegistrant registerWithRegistry:self];
  return [super application:application didFinishLaunchingWithOptions:launchOptions];
}

- (void)applicationWillResignActive:(UIApplication *)application {
  Record([@"d:applicationWillResignActive" stringByAppendingString:State()]);
}

- (void)applicationDidEnterBackground:(UIApplication *)application {
  Record([@"d:applicationDidEnterBackground" stringByAppendingString:State()]);
  Record(Counts(@"bg"));
}

- (void)applicationWillEnterForeground:(UIApplication *)application {
  Record(Counts(@"fg"));
  Record([@"d:applicationWillEnterForeground" stringByAppendingString:State()]);
}

- (void)applicationDidBecomeActive:(UIApplication *)application {
  Record([@"d:applicationDidBecomeActive" stringByAppendingString:State()]);
}

- (void)applicationWillTerminate:(UIApplication *)application {
  Record([@"d:applicationWillTerminate" stringByAppendingString:State()]);
}

@end

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeLifecycleProbe"];
  // Two statements, so that clang doesn't fuse them into objc_alloc_init.
  probe = [YcodeLifecycleProbe alloc];
  probe = [probe init];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center addObserver:probe
             selector:@selector(willResignActive:)
                 name:UIApplicationWillResignActiveNotification
               object:nil];
  [center addObserver:probe
             selector:@selector(didEnterBackground:)
                 name:UIApplicationDidEnterBackgroundNotification
               object:nil];
  [center addObserver:probe
             selector:@selector(willEnterForeground:)
                 name:UIApplicationWillEnterForegroundNotification
               object:nil];
  [center addObserver:probe
             selector:@selector(didBecomeActive:)
                 name:UIApplicationDidBecomeActiveNotification
               object:nil];
  [center addObserver:probe
             selector:@selector(willTerminate:)
                 name:UIApplicationWillTerminateNotification
               object:nil];
  CADisplayLink *link = [CADisplayLink displayLinkWithTarget:probe selector:@selector(tick:)];
  [link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
  [NSTimer scheduledTimerWithTimeInterval:0.1
                                   target:probe
                                 selector:@selector(fire:)
                                 userInfo:nil
                                  repeats:YES];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/lifecycle"
                                  binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    if ([call.method isEqualToString:@"state"]) {
      Record([@"f:" stringByAppendingString:call.arguments]);
    }
    result(nil);
  }];
}

@end
