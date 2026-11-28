// The launcher shell for Flutter 3.38 and later, which uses UIKit scenes: an
// application delegate that is a FlutterImplicitEngineDelegate and a scene
// delegate that makes the window and FlutterViewController in code, as
// xcross's generic runner does, with an empty plugin registrant. Ycode adds
// Flutter.framework, the project's flutter_assets, and Info.plist with
// UIApplicationSceneManifest (see `ycode flutter run`).
#import <UIKit/UIKit.h>
#import <Flutter/Flutter.h>

@interface GeneratedPluginRegistrant : NSObject
+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry>*)registry;
@end
@implementation GeneratedPluginRegistrant
+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry>*)registry {}
@end

@interface AppDelegate : FlutterAppDelegate <FlutterImplicitEngineDelegate>
@end
@implementation AppDelegate
- (BOOL)application:(UIApplication*)application didFinishLaunchingWithOptions:(NSDictionary*)launchOptions {
  return [super application:application didFinishLaunchingWithOptions:launchOptions];
}
- (void)didInitializeImplicitFlutterEngine:(NSObject<FlutterImplicitEngineBridge>*)engineBridge {
  [GeneratedPluginRegistrant registerWithRegistry:engineBridge.pluginRegistry];
}
@end

@interface SceneDelegate : FlutterSceneDelegate
@end
@implementation SceneDelegate
- (void)scene:(UIScene*)scene willConnectToSession:(UISceneSession*)session options:(UISceneConnectionOptions*)connectionOptions {
  if (![scene isKindOfClass:[UIWindowScene class]]) return;
  FlutterViewController* controller = [[FlutterViewController alloc] initWithProject:nil nibName:nil bundle:nil];
  UIWindow* window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene*)scene];
  window.rootViewController = controller;
  self.window = window;
  [window makeKeyAndVisible];
  [super scene:scene willConnectToSession:session options:connectionOptions];
}
@end

int main(int argc, char* argv[]) {
  @autoreleasepool { return UIApplicationMain(argc, argv, nil, @"AppDelegate"); }
}
