// Exercises Core Location directly next to the geolocator plugin, and reports
// to flutter_location.dart over the "ycode/location" method channel as keyed
// rows:
//
//   a  the probe manager's authorization status and accuracy authorization
//   o  -requestLocation: latitude and longitude with five decimals, or "E" and
//      the kCLErrorDomain code (0 location unknown, 1 denied)
//   u  a manager updating with a 10 m distance filter and kilometer accuracy:
//      updates, failures, and the last error code ("-" without one)
//   r  that manager's latest horizontal accuracy
//   m  CLLocationCoordinate2DIsValid of (37, -122) and of (91, 0), and the
//      distance in kilometers from Apple Park to the Ferry Building
//   i  a CLLocation made with initWithCoordinate:altitude:horizontalAccuracy:
//      verticalAccuracy:timestamp: reads back its altitude, accuracies, speed,
//      course, and coordinate
//
// The Dart side sends "start" once geolocator has asked for permission.
//
// Build a Flutter 3.32.8 template with flutter_location.dart as its
// lib/main.dart, geolocator 14.0.2 (geolocator_apple 2.4.3), and
// flutter_permissions.swift's UIApplicationMain wrapper naming
// YcodeLocationAppDelegate as ios/Runner/AppDelegate.swift. Run "flutter build
// ios --simulator --debug --config-only", copy this file over
// ios/Runner/GeneratedPluginRegistrant.m, then build with xcodebuild so that
// Flutter does not regenerate the registrant.

#import "GeneratedPluginRegistrant.h"

#import <CoreLocation/CoreLocation.h>
#import <UIKit/UIKit.h>
#import <geolocator_apple/GeolocatorPlugin.h>

// The probe avoids constant collection literals and printf-style formatting.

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

// A value with five decimals.
static NSString *Decimal5(double value) {
  long scaled = (long)(value * 100000.0 + (value < 0 ? -0.5 : 0.5));
  BOOL negative = scaled < 0;
  unsigned long magnitude = negative ? (unsigned long)(-scaled) : (unsigned long)scaled;
  NSString *fraction = Integer((long)(magnitude % 100000 + 100000));
  NSString *text = [Integer((long)(magnitude / 100000))
      stringByAppendingString:[@"." stringByAppendingString:[fraction substringFromIndex:1]]];
  return negative ? [@"-" stringByAppendingString:text] : text;
}

static long Round(double value) { return (long)(value + (value < 0 ? -0.5 : 0.5)); }

static NSString *Join(NSArray<NSString *> *parts) {
  NSString *joined = @"";
  for (NSUInteger index = 0; index < parts.count; index++) {
    joined = [joined stringByAppendingString:parts[index]];
  }
  return joined;
}

@interface YcodeLocationProbe : NSObject <FlutterPlugin, CLLocationManagerDelegate>
@property(nonatomic, strong) FlutterMethodChannel *channel;
@property(nonatomic, strong) NSMutableArray<NSString *> *pending;
@property(nonatomic) BOOL dartReady;
@property(nonatomic) BOOL started;
@property(nonatomic, strong) CLLocationManager *oneShot;
@property(nonatomic, strong) CLLocationManager *updater;
@property(nonatomic) int updates;
@property(nonatomic) int failures;
@property(nonatomic) long lastError;
@end

@implementation YcodeLocationProbe

+ (void)registerWithRegistrar:(NSObject<FlutterPluginRegistrar> *)registrar {
}

- (void)record:(NSString *)event {
  dispatch_async(dispatch_get_main_queue(), ^{
    if (self.dartReady) {
      [self.channel invokeMethod:@"event" arguments:event];
    } else {
      [self.pending addObject:event];
    }
  });
}

- (void)start {
  if (self.started) {
    return;
  }
  self.started = YES;
  self.lastError = -1;
  [self record:Join(@[
    @"a", Integer(self.oneShot.authorizationStatus), @",",
    Integer(self.oneShot.accuracyAuthorization)
  ])];

  CLLocationCoordinate2D park = CLLocationCoordinate2DMake(37.3349, -122.009);
  CLLocationCoordinate2D invalid = CLLocationCoordinate2DMake(91.0, 0.0);
  CLLocation *apple = [[CLLocation alloc] initWithLatitude:park.latitude longitude:park.longitude];
  CLLocation *ferry = [[CLLocation alloc] initWithLatitude:37.7955 longitude:-122.3937];
  [self record:Join(@[
    @"m", CLLocationCoordinate2DIsValid(CLLocationCoordinate2DMake(37.0, -122.0)) ? @"1" : @"0",
    @",", CLLocationCoordinate2DIsValid(invalid) ? @"1" : @"0", @",",
    Integer(Round([apple distanceFromLocation:ferry] / 1000.0))
  ])];

  CLLocation *made = [[CLLocation alloc] initWithCoordinate:CLLocationCoordinate2DMake(48.8584, 2.2945)
                                                   altitude:35.0
                                         horizontalAccuracy:12.0
                                           verticalAccuracy:4.0
                                                  timestamp:[NSDate date]];
  [self record:Join(@[
    @"i", Integer(Round(made.altitude)), @",", Integer(Round(made.horizontalAccuracy)), @",",
    Integer(Round(made.verticalAccuracy)), @",", Integer(Round(made.speed)), @",",
    Integer(Round(made.course)), @",", Decimal5(made.coordinate.latitude)
  ])];

  [self.oneShot requestLocation];
  self.updater = [[CLLocationManager alloc] init];
  self.updater.delegate = self;
  self.updater.desiredAccuracy = kCLLocationAccuracyKilometer;
  self.updater.distanceFilter = 10.0;
  self.updater.allowsBackgroundLocationUpdates = NO;
  [self.updater startUpdatingLocation];
}

- (void)reportUpdater {
  [self record:Join(@[
    @"u", Integer(self.updates), @",", Integer(self.failures), @",",
    self.lastError < 0 ? @"-" : Integer(self.lastError)
  ])];
}

- (void)locationManager:(CLLocationManager *)manager didUpdateLocations:(NSArray<CLLocation *> *)locations {
  CLLocation *location = locations.lastObject;
  if (manager == self.oneShot) {
    [self record:Join(@[
      @"o", Decimal5(location.coordinate.latitude), @",", Decimal5(location.coordinate.longitude)
    ])];
  } else if (manager == self.updater) {
    self.updates++;
    [self reportUpdater];
    [self record:[@"r" stringByAppendingString:Integer(Round(location.horizontalAccuracy))]];
  }
}

- (void)locationManager:(CLLocationManager *)manager didFailWithError:(NSError *)error {
  if (manager == self.oneShot) {
    [self record:[@"oE" stringByAppendingString:Integer(error.code)]];
  } else if (manager == self.updater) {
    self.failures++;
    self.lastError = error.code;
    [self reportUpdater];
  }
}

- (void)handleMethodCall:(FlutterMethodCall *)call result:(FlutterResult)result {
  if ([call.method isEqualToString:@"events"]) {
    NSArray *events = [self.pending copy];
    [self.pending removeAllObjects];
    self.dartReady = YES;
    result(events);
  } else if ([call.method isEqualToString:@"start"]) {
    [self start];
    result(nil);
  } else {
    result(FlutterMethodNotImplemented);
  }
}

@end

static YcodeLocationProbe *probe;

// The app delegate. The Swift entry point starts the app with it.
@interface YcodeLocationAppDelegate : FlutterAppDelegate
@end

@implementation YcodeLocationAppDelegate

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
  [GeolocatorPlugin registerWithRegistrar:[registry registrarForPlugin:@"GeolocatorPlugin"]];
  NSObject<FlutterPluginRegistrar> *registrar = [registry registrarForPlugin:@"YcodeLocationProbe"];
  probe = [[YcodeLocationProbe alloc] init];
  probe.pending = [NSMutableArray array];
  probe.channel = [FlutterMethodChannel methodChannelWithName:@"ycode/location"
                                              binaryMessenger:[registrar messenger]];
  [registrar addMethodCallDelegate:probe channel:probe.channel];
  probe.oneShot = [[CLLocationManager alloc] init];
  probe.oneShot.delegate = probe;
}

@end
