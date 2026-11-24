// Reports the appearance, accessibility, locale, and time zone settings that
// UIKit and Foundation give the app to flutter_traits.dart over the
// "ycode/traits" method channel, and counts the change notifications the app
// receives.
//
// Build a Flutter 3.32.8 template with flutter_traits.dart as its
// lib/main.dart. Run "flutter build ios --simulator --debug --config-only",
// copy this file over ios/Runner/GeneratedPluginRegistrant.m, then build with
// xcodebuild so that Flutter does not regenerate the registrant. See the README
// for the full steps.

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

static NSString *Flag(BOOL value) { return value ? @"1" : @"0"; }

static NSString *OrNull(NSString *value) { return value == nil ? @"(nil)" : value; }

static int contentSizeChanges;
static int localeChanges;
static int timeZoneChanges;
static int accessibilityChanges;

@interface YcodeTraitsObserver : NSObject
@end

@implementation YcodeTraitsObserver

- (void)contentSizeChanged:(NSNotification *)notification {
  contentSizeChanges++;
}

- (void)localeChanged:(NSNotification *)notification {
  localeChanges++;
}

- (void)timeZoneChanged:(NSNotification *)notification {
  timeZoneChanges++;
}

- (void)accessibilityChanged:(NSNotification *)notification {
  accessibilityChanges++;
}

@end

static YcodeTraitsObserver *observer;

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeTraitsProbe"];
  // Two statements, so that clang doesn't fuse them into objc_alloc_init.
  observer = [YcodeTraitsObserver alloc];
  observer = [observer init];
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  [center addObserver:observer
             selector:@selector(contentSizeChanged:)
                 name:UIContentSizeCategoryDidChangeNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(localeChanged:)
                 name:NSCurrentLocaleDidChangeNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(timeZoneChanged:)
                 name:NSSystemTimeZoneDidChangeNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(accessibilityChanged:)
                 name:UIAccessibilityBoldTextStatusDidChangeNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(accessibilityChanged:)
                 name:UIAccessibilityReduceMotionStatusDidChangeNotification
               object:nil];
  [center addObserver:observer
             selector:@selector(accessibilityChanged:)
                 name:UIAccessibilityDarkerSystemColorsStatusDidChangeNotification
               object:nil];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/traits"
                                  binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    UITraitCollection *traits = [UITraitCollection currentTraitCollection];
    NSLocale *locale = [NSLocale currentLocale];
    NSTimeZone *zone = [NSTimeZone localTimeZone];
    NSArray<NSString *> *languages = [NSLocale preferredLanguages];
    NSString *languageList = [languages count] > 0 ? languages[0] : @"";
    if ([languages count] > 1) {
      languageList = [[languageList stringByAppendingString:@","] stringByAppendingString:languages[1]];
    }
    result(@[
      Integer([traits userInterfaceStyle]),
      Integer([traits accessibilityContrast]),
      Integer([traits legibilityWeight]),
      OrNull([traits preferredContentSizeCategory]),
      OrNull([[UIApplication sharedApplication] preferredContentSizeCategory]),
      Flag(UIAccessibilityIsBoldTextEnabled()),
      Flag(UIAccessibilityIsReduceMotionEnabled()),
      Flag(UIAccessibilityDarkerSystemColorsEnabled()),
      OrNull([locale localeIdentifier]),
      OrNull([locale objectForKey:NSLocaleLanguageCode]),
      OrNull([locale objectForKey:NSLocaleCountryCode]),
      OrNull([zone name]),
      Integer([zone secondsFromGMT] / 60),
      languageList,
      [[[[[[Integer(contentSizeChanges) stringByAppendingString:@","]
          stringByAppendingString:Integer(localeChanges)] stringByAppendingString:@","]
          stringByAppendingString:Integer(timeZoneChanges)] stringByAppendingString:@","]
          stringByAppendingString:Integer(accessibilityChanges)],
    ]);
  }];
}

@end
