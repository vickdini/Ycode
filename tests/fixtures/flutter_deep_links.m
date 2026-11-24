// Records the URLs and user activities UIKit delivers to the app, checks that the
// app can open its own URL scheme, and presents a stack of view controllers.
// Reports everything to flutter_deep_links.dart over the "ycode/deep_links"
// method channel.
//
// The probe registers as an application delegate, as plugins such as app_links
// do, so FlutterAppDelegate forwards the launch options,
// application:openURL:options:, and application:continueUserActivity:... to it
// through FlutterPluginAppLifeCycleDelegate. It returns NO from both so that
// FlutterAppDelegate also sends each link to Flutter's router.
//
// Build a Flutter 3.32.8 template with flutter_deep_links.dart as its
// lib/main.dart and flutter_deep_links.swift as its ios/Runner/AppDelegate.swift.
// Run "flutter build ios --simulator --debug --config-only", copy this file over
// ios/Runner/GeneratedPluginRegistrant.m, then build with xcodebuild so that
// Flutter does not regenerate the registrant. See the README for the Info.plist
// and entitlements the fixture needs.

#import "GeneratedPluginRegistrant.h"

#import <UIKit/UIKit.h>

@interface YcodeDeepLinksProbe : NSObject <FlutterPlugin>
@property(nonatomic, strong) FlutterMethodChannel *channel;
@property(nonatomic, strong) NSMutableArray<NSString *> *pending;
@property(nonatomic) BOOL dartReady;
@end

@implementation YcodeDeepLinksProbe

+ (void)registerWithRegistrar:(NSObject<FlutterPluginRegistrar> *)registrar {
}

- (void)record:(NSString *)event {
  if (self.dartReady) {
    [self.channel invokeMethod:@"event" arguments:event];
  } else {
    [self.pending addObject:event];
  }
}

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
  NSURL *url = launchOptions[UIApplicationLaunchOptionsURLKey];
  if (url != nil) {
    [self record:[@"launch-url:" stringByAppendingString:url.absoluteString]];
  }
  NSDictionary *activity = launchOptions[UIApplicationLaunchOptionsUserActivityDictionaryKey];
  if (activity != nil) {
    NSString *type = activity[UIApplicationLaunchOptionsUserActivityTypeKey];
    [self record:[@"launch-activity:" stringByAppendingString:type ?: @"(none)"]];
  }
  return YES;
}

- (BOOL)application:(UIApplication *)application
            openURL:(NSURL *)url
            options:(NSDictionary<UIApplicationOpenURLOptionsKey, id> *)options {
  [self record:[@"open:" stringByAppendingString:url.absoluteString]];
  return NO;
}

- (BOOL)application:(UIApplication *)application
    continueUserActivity:(NSUserActivity *)userActivity
      restorationHandler:(void (^)(NSArray *))restorationHandler {
  NSString *event = [NSString stringWithFormat:@"activity:%@ %@", userActivity.activityType,
                                               userActivity.webpageURL.absoluteString];
  [self record:event];
  return NO;
}

- (void)openSelf:(FlutterResult)result {
  UIApplication *app = UIApplication.sharedApplication;
  NSURL *own = [NSURL URLWithString:@"ycode-deep-links://self"];
  NSURL *universal = [NSURL URLWithString:@"https://links.ycode.example/universal/self"];
  BOOL canOpen = [app canOpenURL:own];
  [app openURL:own
      options:@{}
      completionHandler:^(BOOL opened) {
        [app openURL:universal
            options:@{UIApplicationOpenURLOptionUniversalLinksOnly : @YES}
            completionHandler:^(BOOL universalOnly) {
              result([NSString stringWithFormat:@"canOpen=%d opened=%d universalOnly=%d",
                                                canOpen, opened, universalOnly]);
            }];
      }];
}

// Presents A on the root, B on A, then dismisses B from A, B from itself, and
// finally the whole stack from the root. Presenting C on the root while it
// already presents A must do nothing.
- (void)present:(FlutterResult)result {
  UIViewController *root = UIApplication.sharedApplication.delegate.window.rootViewController;
  UIViewController *a = [[UIViewController alloc] init];
  UIViewController *b = [[UIViewController alloc] init];
  UIViewController *c = [[UIViewController alloc] init];
  NSMutableArray<NSString *> *failures = [NSMutableArray array];
  void (^check)(BOOL, NSString *) = ^(BOOL ok, NSString *what) {
    if (!ok) {
      [failures addObject:what];
    }
  };
  __block BOOL cShown = NO;
  [root presentViewController:a
                     animated:YES
                   completion:^{
                     check(root.presentedViewController == a, @"root>a");
                     check(a.presentingViewController == root, @"a<root");
                     [root presentViewController:c
                                        animated:NO
                                      completion:^{
                                        cShown = YES;
                                      }];
                     [a presentViewController:b
                                     animated:YES
                                   completion:^{
                                     check(!cShown && c.presentingViewController == nil, @"c");
                                     check(root.presentedViewController == a, @"root>a 2");
                                     check(a.presentedViewController == b, @"a>b");
                                     check(b.presentingViewController == a, @"b<a");
                                     check(b.presentedViewController == nil, @"b>nil");
                                     [a dismissViewControllerAnimated:YES
                                                           completion:^{
                                                             check(a.presentedViewController == nil, @"a>nil");
                                                             check(b.presentingViewController == nil, @"b<nil");
                                                             check(root.presentedViewController == a, @"root>a 3");
                                                             [a presentViewController:b
                                                                             animated:NO
                                                                           completion:^{
                                                                             [b dismissViewControllerAnimated:NO
                                                                                                   completion:^{
                                                                                                     check(a.presentedViewController == nil, @"self-dismiss");
                                                                                                     [a presentViewController:b
                                                                                                                     animated:NO
                                                                                                                   completion:^{
                                                                                                                     [root dismissViewControllerAnimated:YES
                                                                                                                                              completion:^{
                                                                                                                                                check(root.presentedViewController == nil, @"root>nil");
                                                                                                                                                check(a.presentingViewController == nil, @"a<nil");
                                                                                                                                                check(b.presentingViewController == nil, @"b<nil 2");
                                                                                                                                                result(failures.count == 0 ? @"ok" : [failures componentsJoinedByString:@","]);
                                                                                                                                              }];
                                                                                                                   }];
                                                                                                   }];
                                                                           }];
                                                           }];
                                   }];
                   }];
}

- (void)handleMethodCall:(FlutterMethodCall *)call result:(FlutterResult)result {
  if ([call.method isEqualToString:@"events"]) {
    NSArray *events = [self.pending copy];
    [self.pending removeAllObjects];
    self.dartReady = YES;
    result(events);
  } else if ([call.method isEqualToString:@"openSelf"]) {
    [self openSelf:result];
  } else if ([call.method isEqualToString:@"present"]) {
    [self present:result];
  } else {
    result(FlutterMethodNotImplemented);
  }
}

@end

// The app delegate. flutter_deep_links.swift starts the app with it.
@interface YcodeDeepLinksAppDelegate : FlutterAppDelegate
@end

@implementation YcodeDeepLinksAppDelegate

- (instancetype)init {
  return [super init];
}

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
  [GeneratedPluginRegistrant registerWithRegistry:self];
  return [super application:application didFinishLaunchingWithOptions:launchOptions];
}

@end

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar = [registry registrarForPlugin:@"YcodeDeepLinksProbe"];
  YcodeDeepLinksProbe *probe = [[YcodeDeepLinksProbe alloc] init];
  probe.pending = [NSMutableArray array];
  probe.channel = [FlutterMethodChannel methodChannelWithName:@"ycode/deep_links"
                                              binaryMessenger:[registrar messenger]];
  [registrar addMethodCallDelegate:probe channel:probe.channel];
  [registrar addApplicationDelegate:probe];
}

@end
