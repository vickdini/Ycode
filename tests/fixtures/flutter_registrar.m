// Verifies that a Flutter app can access its native registrar and binary
// messenger during the app delegate's launch callback.
//
// With Flutter 3.32.8 and Xcode 16.4 (iOS Simulator SDK 18.5), create a stock
// counter app with "flutter create --platforms=ios ycode_registrar_fixture".
// From that project, run "flutter build ios --simulator --debug --config-only",
// then copy this file over ios/Runner/GeneratedPluginRegistrant.m.
// Run xcodebuild with the following arguments to preserve the custom registrant:
//   -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug
//   -sdk iphonesimulator -destination 'generic/platform=iOS Simulator'
//   -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO
// Pass build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app
// to tests/flutter_counter.py and verify both rendered frames.

#import "GeneratedPluginRegistrant.h"

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeLaunchProbe"];
  if (registrar == nil || [registrar messenger] == nil) {
    __builtin_trap();
  }
}

@end
