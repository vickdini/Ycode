// The launcher shell for Flutter before 3.38: an application delegate that
// makes the window and FlutterViewController in code, as the Flutter app
// template's Main storyboard and AppDelegate do, with an empty plugin
// registrant. Ycode adds Flutter.framework, the project's flutter_assets, and
// Info.plist (see `ycode flutter run`).
#import <UIKit/UIKit.h>
#import <Flutter/Flutter.h>

@interface GeneratedPluginRegistrant : NSObject
+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry>*)registry;
@end
@implementation GeneratedPluginRegistrant
+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry>*)registry {}
@end

@interface AppDelegate : FlutterAppDelegate
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication*)application didFinishLaunchingWithOptions:(NSDictionary*)launchOptions {
  FlutterViewController* controller = [[FlutterViewController alloc] initWithProject:nil nibName:nil bundle:nil];
  self.window = [[UIWindow alloc] initWithFrame:UIScreen.mainScreen.bounds];
  self.window.rootViewController = controller;
  [self.window makeKeyAndVisible];
  [GeneratedPluginRegistrant registerWithRegistry:self];
  return [super application:application didFinishLaunchingWithOptions:launchOptions];
}
@end

int main(int argc, char* argv[]) {
  @autoreleasepool { return UIApplicationMain(argc, argv, nil, @"AppDelegate"); }
}
