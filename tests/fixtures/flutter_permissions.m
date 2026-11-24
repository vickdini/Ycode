// Exercises the privacy permissions and notifications an iOS app sees, and
// reports them to flutter_permissions.dart over the "ycode/permissions" method
// channel as keyed rows:
//
//   b  authorization before asking: notifications, camera, microphone, photos,
//      location, contacts, calendars (one digit each)
//   r  the answers: granted flags, then the photos and location statuses
//   a  authorization after asking
//   x  legacy queries: +[CLLocationManager authorizationStatus],
//      +[PHPhotoLibrary authorizationStatus], and AVAudioSession's record
//      permission (u, d, or g)
//   c  location delegate callbacks: count and last status
//   q  pending notification requests after adding two and removing one, or the
//      error code when adding fails
//   w  notifications presented in the foreground: identifier and count
//   d  delivered notifications and the badge number
//   t  the tapped notification: identifier, D for the default action, and a
//      userInfo value
//   k  the remote notification device token length
//   n  a remote notification: its alert title and custom value
//
// Tapping the screen asks for reminders access, whose usage description the
// Info.plist lacks, so iOS stops the app.
//
// Build a Flutter 3.32.8 template with flutter_permissions.dart as its
// lib/main.dart and flutter_permissions.swift as its ios/Runner/AppDelegate.swift.
// Run "flutter build ios --simulator --debug --config-only", copy this file over
// ios/Runner/GeneratedPluginRegistrant.m, then build with xcodebuild so that
// Flutter does not regenerate the registrant. See the README for the Info.plist
// keys the fixture needs.

#import "GeneratedPluginRegistrant.h"

#import <AVFoundation/AVFoundation.h>
#import <Contacts/Contacts.h>
#import <CoreLocation/CoreLocation.h>
#import <EventKit/EventKit.h>
#import <Photos/Photos.h>
#import <UIKit/UIKit.h>
#import <UserNotifications/UserNotifications.h>

#pragma clang diagnostic ignored "-Wunguarded-availability-new"

// The probe avoids constant collection literals such as @[ @"a" ], which
// recent compilers emit as NSConstantArray objects, and @available checks.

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

static NSString *Join(NSArray<NSString *> *parts) {
  NSString *joined = @"";
  for (NSUInteger index = 0; index < parts.count; index++) {
    joined = [joined stringByAppendingString:parts[index]];
  }
  return joined;
}

@interface YcodePermissionsProbe
    : NSObject <FlutterPlugin, UNUserNotificationCenterDelegate, CLLocationManagerDelegate>
@property(nonatomic, strong) FlutterMethodChannel *channel;
@property(nonatomic, strong) NSMutableArray<NSString *> *pending;
@property(nonatomic) BOOL dartReady;
@property(nonatomic, strong) CLLocationManager *locationManager;
@property(nonatomic, copy) void (^locationAnswered)(void);
@property(nonatomic) int locationCallbacks;
@property(nonatomic) int presented;
@property(nonatomic, strong) EKEventStore *eventStore;
@end

@implementation YcodePermissionsProbe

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

- (void)statuses:(void (^)(NSString *))done {
  [[UNUserNotificationCenter currentNotificationCenter]
      getNotificationSettingsWithCompletionHandler:^(UNNotificationSettings *settings) {
        NSString *digits = Join(@[
          Integer(settings.authorizationStatus),
          Integer([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]),
          Integer([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio]),
          Integer([PHPhotoLibrary authorizationStatusForAccessLevel:PHAccessLevelReadWrite]),
          Integer(self.locationManager.authorizationStatus),
          Integer([CNContactStore authorizationStatusForEntityType:CNEntityTypeContacts]),
          Integer([EKEventStore authorizationStatusForEntityType:EKEntityTypeEvent]),
        ]);
        done(digits);
      }];
}

- (void)requestCalendars:(void (^)(BOOL))done {
  self.eventStore = [[EKEventStore alloc] init];
  if ([self.eventStore respondsToSelector:@selector(requestFullAccessToEventsWithCompletion:)]) {
    [self.eventStore requestFullAccessToEventsWithCompletion:^(BOOL granted, NSError *error) {
      done(granted);
    }];
  } else {
    [self.eventStore requestAccessToEntityType:EKEntityTypeEvent
                                    completion:^(BOOL granted, NSError *error) {
                                      done(granted);
                                    }];
  }
}

// Asks for each permission in turn, each from the previous one's answer.
- (void)start {
  [self statuses:^(NSString *before) {
    [self record:[@"b" stringByAppendingString:before]];
    UNUserNotificationCenter *center = [UNUserNotificationCenter currentNotificationCenter];
    UNAuthorizationOptions options =
        UNAuthorizationOptionAlert | UNAuthorizationOptionBadge | UNAuthorizationOptionSound;
    [center requestAuthorizationWithOptions:options
                          completionHandler:^(BOOL notifications, NSError *error) {
      [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo
                               completionHandler:^(BOOL camera) {
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio
                                 completionHandler:^(BOOL microphone) {
          [PHPhotoLibrary requestAuthorizationForAccessLevel:PHAccessLevelReadWrite
                                                     handler:^(PHAuthorizationStatus photos) {
            __weak YcodePermissionsProbe *weakSelf = self;
            self.locationAnswered = ^{
              YcodePermissionsProbe *probe = weakSelf;
              probe.locationAnswered = nil;
              CLAuthorizationStatus location = probe.locationManager.authorizationStatus;
              CNContactStore *contactStore = [[CNContactStore alloc] init];
              [contactStore requestAccessForEntityType:CNEntityTypeContacts
                                     completionHandler:^(BOOL contacts, NSError *contactsError) {
                [probe requestCalendars:^(BOOL calendars) {
                  [probe record:Join(@[
                    @"r", Flag(notifications), Flag(camera), Flag(microphone), Integer(photos),
                    Integer(location), Flag(contacts), Flag(calendars)
                  ])];
                  [probe finish:notifications];
                }];
              }];
            };
            dispatch_async(dispatch_get_main_queue(), ^{
              // An earlier answer stands, and asking again changes nothing.
              if (self.locationManager.authorizationStatus != kCLAuthorizationStatusNotDetermined) {
                self.locationAnswered();
              } else {
                [self.locationManager requestWhenInUseAuthorization];
              }
            });
          }];
        }];
      }];
    }];
  }];
}

- (void)finish:(BOOL)notifications {
  [self statuses:^(NSString *after) {
    [self record:[@"a" stringByAppendingString:after]];
    AVAudioSessionRecordPermission record = [[AVAudioSession sharedInstance] recordPermission];
    NSString *recordFlag = record == AVAudioSessionRecordPermissionGranted  ? @"g"
                           : record == AVAudioSessionRecordPermissionDenied ? @"d"
                                                                            : @"u";
    [self record:Join(@[
      @"x", Integer([CLLocationManager authorizationStatus]),
      Integer([PHPhotoLibrary authorizationStatus]), recordFlag
    ])];
    [self schedule];
  }];
  [[UIApplication sharedApplication] registerForRemoteNotifications];
}

// Schedules a notification for one second from now and another for an hour
// from now, then removes the second.
- (void)schedule {
  UNUserNotificationCenter *center = [UNUserNotificationCenter currentNotificationCenter];
  UNMutableNotificationContent *content = [[UNMutableNotificationContent alloc] init];
  content.title = @"Ycode";
  content.body = @"Scheduled";
  content.badge = [NSNumber numberWithInt:3];
  content.sound = [UNNotificationSound defaultSound];
  content.userInfo = [NSDictionary dictionaryWithObject:@"v" forKey:@"probe"];
  UNTimeIntervalNotificationTrigger *soon =
      [UNTimeIntervalNotificationTrigger triggerWithTimeInterval:1 repeats:NO];
  UNTimeIntervalNotificationTrigger *later =
      [UNTimeIntervalNotificationTrigger triggerWithTimeInterval:3600 repeats:NO];
  UNNotificationRequest *first = [UNNotificationRequest requestWithIdentifier:@"soon"
                                                                      content:content
                                                                      trigger:soon];
  UNNotificationRequest *second = [UNNotificationRequest requestWithIdentifier:@"later"
                                                                       content:content
                                                                       trigger:later];
  [center addNotificationRequest:first
           withCompletionHandler:^(NSError *error) {
    if (error != nil) {
      [self record:[@"qe" stringByAppendingString:Integer(error.code)]];
      return;
    }
    [center addNotificationRequest:second
             withCompletionHandler:^(NSError *secondError) {
      [center getPendingNotificationRequestsWithCompletionHandler:^(
                  NSArray<UNNotificationRequest *> *both) {
        [center removePendingNotificationRequestsWithIdentifiers:[NSArray arrayWithObject:@"later"]];
        [center getPendingNotificationRequestsWithCompletionHandler:^(
                    NSArray<UNNotificationRequest *> *remaining) {
          NSString *identifier = remaining.count > 0 ? remaining[0].identifier : @"-";
          [self record:Join(@[
            @"q", Integer(both.count), @",", Integer(remaining.count), @",", identifier
          ])];
        }];
      }];
    }];
  }];
}

- (void)reportDelivered {
  [[UNUserNotificationCenter currentNotificationCenter]
      getDeliveredNotificationsWithCompletionHandler:^(NSArray<UNNotification *> *delivered) {
        dispatch_async(dispatch_get_main_queue(), ^{
          NSInteger badge = [UIApplication sharedApplication].applicationIconBadgeNumber;
          [self record:Join(@[ @"d", Integer(delivered.count), @",", Integer(badge) ])];
        });
      }];
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
       willPresentNotification:(UNNotification *)notification
         withCompletionHandler:(void (^)(UNNotificationPresentationOptions))completionHandler {
  self.presented++;
  [self record:Join(@[
    @"w", notification.request.identifier, @",", Integer(self.presented)
  ])];
  completionHandler(UNNotificationPresentationOptionBanner | UNNotificationPresentationOptionList |
                    UNNotificationPresentationOptionSound | UNNotificationPresentationOptionBadge);
  dispatch_async(dispatch_get_main_queue(), ^{
    [self reportDelivered];
  });
}

- (void)userNotificationCenter:(UNUserNotificationCenter *)center
    didReceiveNotificationResponse:(UNNotificationResponse *)response
             withCompletionHandler:(void (^)(void))completionHandler {
  BOOL isDefault =
      [response.actionIdentifier isEqualToString:UNNotificationDefaultActionIdentifier];
  NSString *value = response.notification.request.content.userInfo[@"probe"];
  [self record:Join(@[
    @"t", response.notification.request.identifier, @",", isDefault ? @"D" : @"O", @",",
    value ?: @"-"
  ])];
  completionHandler();
}

- (void)locationManagerDidChangeAuthorization:(CLLocationManager *)manager {
  self.locationCallbacks++;
  [self record:Join(@[
    @"c", Integer(self.locationCallbacks), @",", Integer(manager.authorizationStatus)
  ])];
  if (self.locationAnswered != nil && manager.authorizationStatus != kCLAuthorizationStatusNotDetermined) {
    self.locationAnswered();
  }
}

- (void)application:(UIApplication *)application
    didRegisterForRemoteNotificationsWithDeviceToken:(NSData *)deviceToken {
  [self record:[@"k" stringByAppendingString:Integer(deviceToken.length)]];
}

- (BOOL)application:(UIApplication *)application
    didReceiveRemoteNotification:(NSDictionary *)userInfo
          fetchCompletionHandler:(void (^)(UIBackgroundFetchResult))completionHandler {
  NSDictionary *aps = userInfo[@"aps"];
  NSDictionary *alert = aps[@"alert"];
  NSString *title = alert[@"title"];
  NSString *custom = userInfo[@"probe"];
  [self record:Join(@[ @"n", title ?: @"-", @",", custom ?: @"-" ])];
  completionHandler(UIBackgroundFetchResultNewData);
  return YES;
}

// Reminders have no usage description in the Info.plist, so iOS stops the app.
- (void)requestReminders {
  EKEventStore *store = [[EKEventStore alloc] init];
  if ([store respondsToSelector:@selector(requestFullAccessToRemindersWithCompletion:)]) {
    [store requestFullAccessToRemindersWithCompletion:^(BOOL granted, NSError *error) {
      [self record:[@"m" stringByAppendingString:Flag(granted)]];
    }];
  }
}

- (void)handleMethodCall:(FlutterMethodCall *)call result:(FlutterResult)result {
  if ([call.method isEqualToString:@"events"]) {
    NSArray *events = [self.pending copy];
    [self.pending removeAllObjects];
    self.dartReady = YES;
    result(events);
    [self start];
  } else if ([call.method isEqualToString:@"reminders"]) {
    [self requestReminders];
    result(nil);
  } else {
    result(FlutterMethodNotImplemented);
  }
}

@end

static YcodePermissionsProbe *probe;

// The app delegate. flutter_permissions.swift starts the app with it.
@interface YcodePermissionsAppDelegate : FlutterAppDelegate
@end

@implementation YcodePermissionsAppDelegate

- (instancetype)init {
  return [super init];
}

- (BOOL)application:(UIApplication *)application
    didFinishLaunchingWithOptions:(NSDictionary *)launchOptions {
  [GeneratedPluginRegistrant registerWithRegistry:self];
  return [super application:application didFinishLaunchingWithOptions:launchOptions];
}

// FlutterAppDelegate forwards background pushes to plugins through
// forwardingTargetForSelector:, which compares selector pointers. Ycode doesn't
// unique selectors across images yet, so the app delegate hands them to the
// probe itself, as many apps do.
- (void)application:(UIApplication *)application
    didReceiveRemoteNotification:(NSDictionary *)userInfo
          fetchCompletionHandler:(void (^)(UIBackgroundFetchResult))completionHandler {
  [probe application:application
      didReceiveRemoteNotification:userInfo
            fetchCompletionHandler:completionHandler];
}

@end

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodePermissionsProbe"];
  probe = [[YcodePermissionsProbe alloc] init];
  probe.pending = [NSMutableArray array];
  probe.channel = [FlutterMethodChannel methodChannelWithName:@"ycode/permissions"
                                              binaryMessenger:[registrar messenger]];
  [registrar addMethodCallDelegate:probe channel:probe.channel];
  [registrar addApplicationDelegate:probe];
  [UNUserNotificationCenter currentNotificationCenter].delegate = probe;
  probe.locationManager = [[CLLocationManager alloc] init];
  probe.locationManager.delegate = probe;
}

@end
