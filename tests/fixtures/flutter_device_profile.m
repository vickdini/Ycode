// Reports the device traits that UIKit and libc give the app to
// flutter_device_profile.dart over the "ycode/device_profile" method channel.
//
// Build a Flutter 3.32.8 template with flutter_device_profile.dart as its
// lib/main.dart. Run "flutter build ios --simulator --debug --config-only",
// copy this file over ios/Runner/GeneratedPluginRegistrant.m, then build with
// xcodebuild so that Flutter does not regenerate the registrant. See the README
// for the full steps.

#import "GeneratedPluginRegistrant.h"

#import <UIKit/UIKit.h>
#include <stdlib.h>
#include <sys/sysctl.h>
#include <sys/utsname.h>

static NSString *IdiomName(UIUserInterfaceIdiom idiom) {
  switch (idiom) {
    case UIUserInterfaceIdiomPhone:
      return @"phone";
    case UIUserInterfaceIdiomPad:
      return @"pad";
    default:
      return @"other";
  }
}

static NSString *SizeClassName(UIUserInterfaceSizeClass sizeClass) {
  switch (sizeClass) {
    case UIUserInterfaceSizeClassCompact:
      return @"compact";
    case UIUserInterfaceSizeClassRegular:
      return @"regular";
    default:
      return @"unspecified";
  }
}

// Formats a small non-negative integer without printf, which the compiler
// would turn into a fortified __snprintf_chk call.
static NSString *Integer(int value) {
  char digits[12];
  char *start = digits + sizeof(digits) - 1;
  *start = 0;
  do {
    *--start = (char)('0' + value % 10);
    value /= 10;
  } while (value > 0 && start > digits);
  return [NSString stringWithUTF8String:start];
}

static NSString *CString(const char *value) {
  return value == NULL ? @"(null)" : [NSString stringWithUTF8String:value];
}

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeDeviceProfileProbe"];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/device_profile"
                                  binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    UIDevice *device = [UIDevice currentDevice];
    UITraitCollection *traits = [UITraitCollection currentTraitCollection];
    struct utsname name;
    uname(&name);
    char machine[64];
    size_t size = sizeof(machine);
    NSString *hardware = sysctlbyname("hw.machine", machine, &size, NULL, 0) == 0
                             ? CString(machine)
                             : @"error";
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    CGRect statusBar = [[UIApplication sharedApplication] statusBarFrame];
#pragma clang diagnostic pop
    UIWindowScene *scene =
        (UIWindowScene *)[[[UIApplication sharedApplication] connectedScenes] anyObject];
    UIStatusBarManager *manager = [scene statusBarManager];
    NSString *managerRow = [NSString
        stringWithFormat:@"s%@,%@,%@", Integer((int)[manager statusBarFrame].size.height),
                         Integer([manager isStatusBarHidden] ? 1 : 0),
                         Integer((int)[manager statusBarStyle])];
    result(@[
      IdiomName([traits userInterfaceIdiom]),
      IdiomName([device userInterfaceIdiom]),
      SizeClassName([traits horizontalSizeClass]),
      SizeClassName([traits verticalSizeClass]),
      [device model],
      [device name],
      CString(name.machine),
      hardware,
      CString(getenv("SIMULATOR_MODEL_IDENTIFIER")),
      CString(getenv("SIMULATOR_DEVICE_NAME")),
      Integer((int)statusBar.size.height),
      managerRow,
    ]);
  }];
}

@end
