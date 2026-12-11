// Native side of the on-screen keyboard fixture (flutter_soft_keyboard.dart).
// It observes UIKit's six keyboard notifications and sends each one, with its
// userInfo, to Dart over the "ycode/soft_keyboard" method channel as
// "<code>,<begin y>,<begin width>,<begin height>,<end x>,<end y>,<end width>,<end height>,
// <duration ms>,<curve>,<local>", in whole points, where the code is C for
// UIKeyboardWillChangeFrameNotification, S for WillShow, H for WillHide, and
// c, s, h for the Did notifications. It also logs the line with NSLog, so
// running the app in Apple's Simulator measures the keyboard, and answers the
// "scene" method with the SOFT_KEYBOARD_SCENE environment variable, which
// `xcrun simctl launch` and Ycode set from SIMCTL_CHILD_SOFT_KEYBOARD_SCENE.
//
// It also observes five of the notifications with blocks
// (addObserverForName:object:queue:usingBlock:), some on the main queue and
// some with a nil queue, and sends their codes as "block" calls. The DidShow
// block removes the WillChangeFrame block observer with removeObserver:, so
// later WillChangeFrame notifications reach only the selector observer.
//
// Build a Flutter 3.32.8 template with flutter_soft_keyboard.dart as its
// lib/main.dart, run "flutter build ios --simulator --debug --config-only",
// copy this file over ios/Runner/GeneratedPluginRegistrant.m, then build with
// xcodebuild (tests/fixtures/build-fixtures.sh soft-keyboard).

#import "GeneratedPluginRegistrant.h"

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

static long Round(double value) { return (long)(value < 0 ? value - 0.5 : value + 0.5); }

@interface YcodeSoftKeyboardObserver : NSObject
@property(nonatomic, strong) FlutterMethodChannel *channel;
@end

@implementation YcodeSoftKeyboardObserver

- (void)report:(NSNotification *)notification code:(NSString *)code {
  NSDictionary *info = [notification userInfo];
  CGRect begin = [[info objectForKey:UIKeyboardFrameBeginUserInfoKey] CGRectValue];
  CGRect end = [[info objectForKey:UIKeyboardFrameEndUserInfoKey] CGRectValue];
  double duration = [[info objectForKey:UIKeyboardAnimationDurationUserInfoKey] doubleValue];
  long curve = [[info objectForKey:UIKeyboardAnimationCurveUserInfoKey] integerValue];
  BOOL local = [[info objectForKey:UIKeyboardIsLocalUserInfoKey] boolValue];
  NSArray *parts = @[
    code, Integer(Round(begin.origin.y)), Integer(Round(begin.size.width)),
    Integer(Round(begin.size.height)),
    Integer(Round(end.origin.x)), Integer(Round(end.origin.y)), Integer(Round(end.size.width)),
    Integer(Round(end.size.height)), Integer(Round(duration * 1000)), Integer(curve),
    local ? @"1" : @"0"
  ];
  NSString *line = [parts componentsJoinedByString:@","];
  NSLog(@"YcodeSoftKeyboard %@", line);
  [self.channel invokeMethod:@"event" arguments:line];
}

- (void)willChangeFrame:(NSNotification *)notification {
  [self report:notification code:@"C"];
}

- (void)willShow:(NSNotification *)notification {
  [self report:notification code:@"S"];
}

- (void)willHide:(NSNotification *)notification {
  [self report:notification code:@"H"];
}

- (void)didChangeFrame:(NSNotification *)notification {
  [self report:notification code:@"c"];
}

- (void)didShow:(NSNotification *)notification {
  [self report:notification code:@"s"];
}

- (void)didHide:(NSNotification *)notification {
  [self report:notification code:@"h"];
}

@end

static YcodeSoftKeyboardObserver *observer;
// The block observers' opaque observer objects, kept strongly as an app would.
static id willChangeFrameToken;
static NSMutableArray *blockTokens;

static NSString *Code(NSString *name) {
  NSDictionary *codes = @{
    UIKeyboardWillChangeFrameNotification : @"C",
    UIKeyboardWillShowNotification : @"S",
    UIKeyboardWillHideNotification : @"H",
    UIKeyboardDidChangeFrameNotification : @"c",
    UIKeyboardDidShowNotification : @"s",
    UIKeyboardDidHideNotification : @"h",
  };
  NSString *code = [codes objectForKey:name];
  return code == nil ? @"?" : code;
}

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeSoftKeyboardProbe"];
  // Two statements, so that clang doesn't fuse them into objc_alloc_init.
  observer = [YcodeSoftKeyboardObserver alloc];
  observer = [observer init];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/soft_keyboard"
                                  binaryMessenger:[registrar messenger]];
  observer.channel = channel;
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    NSString *scene = [[[NSProcessInfo processInfo] environment] objectForKey:@"SOFT_KEYBOARD_SCENE"];
    result(scene == nil ? @"" : scene);
  }];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center addObserver:observer
             selector:@selector(willChangeFrame:)
                 name:UIKeyboardWillChangeFrameNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(willShow:)
                 name:UIKeyboardWillShowNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(willHide:)
                 name:UIKeyboardWillHideNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(didChangeFrame:)
                 name:UIKeyboardDidChangeFrameNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(didShow:)
                 name:UIKeyboardDidShowNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(didHide:)
                 name:UIKeyboardDidHideNotification
               object:nil];
  // The blocks capture the observer object strongly, so their copies keep it
  // alive and releasing them releases it.
  YcodeSoftKeyboardObserver *target = observer;
  blockTokens = [NSMutableArray array];
  NSArray *names = @[
    UIKeyboardWillShowNotification, UIKeyboardWillHideNotification,
    UIKeyboardDidChangeFrameNotification, UIKeyboardDidHideNotification
  ];
  for (NSUInteger index = 0; index < names.count; index++) {
    NSOperationQueue *queue = index % 2 == 0 ? [NSOperationQueue mainQueue] : nil;
    id token = [center addObserverForName:[names objectAtIndex:index]
                                   object:nil
                                    queue:queue
                               usingBlock:^(NSNotification *notification) {
                                 [target.channel invokeMethod:@"block"
                                                    arguments:Code([notification name])];
                               }];
    [blockTokens addObject:token];
  }
  willChangeFrameToken = [center addObserverForName:UIKeyboardWillChangeFrameNotification
                                             object:nil
                                              queue:nil
                                         usingBlock:^(NSNotification *notification) {
                                           [target.channel invokeMethod:@"block"
                                                              arguments:Code([notification name])];
                                         }];
  id didShowToken = [center addObserverForName:UIKeyboardDidShowNotification
                                        object:nil
                                         queue:[NSOperationQueue mainQueue]
                                    usingBlock:^(NSNotification *notification) {
                                      [target.channel invokeMethod:@"block"
                                                         arguments:Code([notification name])];
                                      if (willChangeFrameToken != nil) {
                                        [[NSNotificationCenter defaultCenter]
                                            removeObserver:willChangeFrameToken];
                                        willChangeFrameToken = nil;
                                      }
                                    }];
  [blockTokens addObject:didShowToken];
}

@end
