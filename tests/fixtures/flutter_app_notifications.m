// Native side of the app notifications fixture (flutter_app_notifications.dart):
// notifications the app posts itself through NSNotificationCenter, as plugins
// do. Each check posts and records, in order, what its observers heard and
// when the post returned, so the log shows that delivery is synchronous:
//
//   <check> post         just before a post
//   <check> returned     just after it returned
//   <observer>:<what>    an observer heard a notification
//
// It covers selector and block observers, posts with and without userInfo,
// observers registered without a name or without an object, nested posts,
// observers removed while a notification is being delivered (by another
// observer and by themselves), postNotification: with an NSNotification the
// app made (+notificationWithName:object:userInfo: and
// -initWithName:object:userInfo:), and block observers on the main queue and
// on an operation queue of the app's own, and NSNotificationQueue's posting
// styles and coalescing.
//
// The checks run twice: from registerWithRegistry: while the app launches
// ("launch"), and from the "run" call of the "ycode/app_notifications" method
// channel, after Flutter has drawn ("channel"), where the call's argument is the
// Swift checks' result (flutter_app_notifications.swift). The log is an array
// of strings under "ycodeAppNotificationsLog" in the standard NSUserDefaults,
// which tests/flutter_app_notifications.py reads from the app container.
//
// Build a Flutter 3.32.8 template with flutter_app_notifications.dart as its
// lib/main.dart and flutter_app_notifications.swift as its
// ios/Runner/AppDelegate.swift, run "flutter build ios --simulator --debug
// --config-only", copy this file over ios/Runner/GeneratedPluginRegistrant.m,
// then build with xcodebuild (tests/fixtures/build-fixtures.sh
// app-notifications).

#import "GeneratedPluginRegistrant.h"

#import <UIKit/UIKit.h>

static NSNotificationName const YcodeProbeNotification = @"YcodeProbeNotification";
static NSNotificationName const YcodeOtherNotification = @"YcodeOtherNotification";
static NSNotificationName const YcodeOuterNotification = @"YcodeOuterNotification";
static NSNotificationName const YcodeInnerNotification = @"YcodeInnerNotification";
static NSNotificationName const YcodeRemoveNotification = @"YcodeRemoveNotification";
static NSNotificationName const YcodeMadeNotification = @"YcodeMadeNotification";
static NSNotificationName const YcodeQueueNotification = @"YcodeQueueNotification";
static NSNotificationName const YcodeNowNotification = @"YcodeNowNotification";
static NSNotificationName const YcodeAsapNotification = @"YcodeAsapNotification";
static NSNotificationName const YcodeIdleNotification = @"YcodeIdleNotification";

static NSMutableArray<NSString *> *notificationLog;
// The "run" call's result, which waits for the queued notifications.
static FlutterResult pendingResult;
static NSNotification *madeNotification;

static void Record(NSString *entry) { [notificationLog addObject:entry]; }

// Saves the log once the checks' observers are gone: saving may post
// NSUserDefaultsDidChangeNotification, which an observer without a name would
// hear.
static void Save(void) {
  [[NSUserDefaults standardUserDefaults] setObject:notificationLog
                                            forKey:@"ycodeAppNotificationsLog"];
}

static NSString *Join(NSArray<NSString *> *parts) { return [parts componentsJoinedByString:@""]; }

// Describes a notification as "<name> object=<sender> info=<value>", naming
// the two senders the checks use.
static id senderOne;
static id senderTwo;

static NSString *Describe(NSNotification *notification) {
  id object = notification.object;
  NSString *sender = object == nil              ? @"nil"
                     : object == senderOne ? @"one"
                     : object == senderTwo ? @"two"
                                           : @"other";
  NSString *value = notification.userInfo[@"value"];
  return Join(@[
    notification.name, @" object=", sender, @" info=", value == nil ? @"nil" : value
  ]);
}

@interface YcodeNotificationObserver : NSObject
@property(nonatomic, copy) NSString *label;
@property(nonatomic, weak) YcodeNotificationObserver *victim;
@end

@implementation YcodeNotificationObserver

- (void)heard:(NSNotification *)notification {
  Record(Join(@[ self.label, @":", Describe(notification) ]));
}

// Hears the outer notification and posts the inner one from inside.
- (void)outer:(NSNotification *)notification {
  Record(Join(@[ self.label, @":outer begin" ]));
  [[NSNotificationCenter defaultCenter] postNotificationName:YcodeInnerNotification
                                                      object:nil];
  Record(Join(@[ self.label, @":outer end" ]));
}

// Removes another observer, which then hears nothing more of this post.
- (void)removeVictim:(NSNotification *)notification {
  Record(Join(@[ self.label, @":removes ", self.victim.label ]));
  [[NSNotificationCenter defaultCenter] removeObserver:self.victim];
}

// Checks that the notification posted is the one the app made.
- (void)made:(NSNotification *)notification {
  Record(Join(@[
    self.label, @":", Describe(notification),
    notification == madeNotification ? @" same" : @" different"
  ]));
}

@end

static YcodeNotificationObserver *Observer(NSString *label) {
  // Two statements, so that clang doesn't fuse them into objc_alloc_init.
  YcodeNotificationObserver *observer = [YcodeNotificationObserver alloc];
  observer = [observer init];
  observer.label = label;
  return observer;
}

static void RunChecks(NSString *phase) {
  NSNotificationCenter *center = [NSNotificationCenter defaultCenter];
  Record(Join(@[ @"begin ", phase ]));

  // Selector and block observers, with name and object filters.
  YcodeNotificationObserver *named = Observer(@"named");
  YcodeNotificationObserver *fromOne = Observer(@"fromOne");
  YcodeNotificationObserver *anyName = Observer(@"anyName");
  YcodeNotificationObserver *anyFromTwo = Observer(@"anyFromTwo");
  [center addObserver:named selector:@selector(heard:) name:YcodeProbeNotification object:nil];
  [center addObserver:fromOne
             selector:@selector(heard:)
                 name:YcodeProbeNotification
               object:senderOne];
  id block = [center addObserverForName:YcodeProbeNotification
                                 object:nil
                                  queue:nil
                             usingBlock:^(NSNotification *notification) {
                               Record(Join(@[ @"block:", Describe(notification) ]));
                             }];
  [center addObserver:anyName selector:@selector(heard:) name:nil object:nil];
  [center addObserver:anyFromTwo selector:@selector(heard:) name:nil object:senderTwo];

  Record(@"plain post");
  [center postNotificationName:YcodeProbeNotification object:nil];
  Record(@"plain returned");
  Record(@"info post");
  [center postNotificationName:YcodeProbeNotification
                        object:senderOne
                      userInfo:@{@"value" : @"v1"}];
  Record(@"info returned");
  Record(@"other post");
  [center postNotificationName:YcodeOtherNotification
                        object:senderTwo
                      userInfo:@{@"value" : @"v2"}];
  Record(@"other returned");

  [center removeObserver:anyName];
  [center removeObserver:anyFromTwo];
  [center removeObserver:fromOne name:YcodeProbeNotification object:senderOne];
  [center removeObserver:block];
  Record(@"removed post");
  [center postNotificationName:YcodeProbeNotification object:senderOne];
  Record(@"removed returned");
  [center removeObserver:named];

  // A post from inside an observer reaches its own observers first.
  YcodeNotificationObserver *outer = Observer(@"outer");
  YcodeNotificationObserver *inner = Observer(@"inner");
  [center addObserver:outer selector:@selector(outer:) name:YcodeOuterNotification object:nil];
  [center addObserver:inner selector:@selector(heard:) name:YcodeInnerNotification object:nil];
  Record(@"nested post");
  [center postNotificationName:YcodeOuterNotification object:nil];
  Record(@"nested returned");
  [center removeObserver:outer];
  [center removeObserver:inner];

  // Observers removed during a post: by the observer before them, and a
  // block observer by itself.
  YcodeNotificationObserver *remover = Observer(@"remover");
  YcodeNotificationObserver *victim = Observer(@"victim");
  YcodeNotificationObserver *survivor = Observer(@"survivor");
  remover.victim = victim;
  [center addObserver:remover
             selector:@selector(removeVictim:)
                 name:YcodeRemoveNotification
               object:nil];
  [center addObserver:victim selector:@selector(heard:) name:YcodeRemoveNotification object:nil];
  __block id selfRemoving = nil;
  selfRemoving = [center addObserverForName:YcodeRemoveNotification
                                     object:nil
                                      queue:nil
                                 usingBlock:^(NSNotification *notification) {
                                   Record(Join(@[ @"selfRemoving:", Describe(notification) ]));
                                   [[NSNotificationCenter defaultCenter] removeObserver:selfRemoving];
                                   selfRemoving = nil;
                                   Record(@"selfRemoving:removed itself");
                                 }];
  [center addObserver:survivor selector:@selector(heard:) name:YcodeRemoveNotification object:nil];
  Record(@"remove post");
  [center postNotificationName:YcodeRemoveNotification object:nil];
  Record(@"remove returned");
  Record(@"again post");
  [center postNotificationName:YcodeRemoveNotification object:nil];
  Record(@"again returned");
  [center removeObserver:remover];
  [center removeObserver:survivor];

  // postNotification: with notifications the app made.
  YcodeNotificationObserver *made = Observer(@"made");
  [center addObserver:made selector:@selector(made:) name:YcodeMadeNotification object:nil];
  madeNotification = [NSNotification notificationWithName:YcodeMadeNotification
                                                         object:senderOne
                                                       userInfo:@{@"value" : @"v3"}];
  Record(Join(@[ @"made name=", madeNotification.name, @" ", Describe(madeNotification) ]));
  Record(@"made post");
  [center postNotification:madeNotification];
  Record(@"made returned");
  madeNotification = [[NSNotification alloc] initWithName:YcodeMadeNotification
                                                         object:senderTwo
                                                       userInfo:nil];
  Record(@"init post");
  [center postNotification:madeNotification];
  Record(@"init returned");
  madeNotification = nil;
  [center removeObserver:made];

  // Block observers on the main queue and on the app's own operation queue
  // run before the post returns too.
  NSOperationQueue *queue = [[NSOperationQueue alloc] init];
  id onMain = [center addObserverForName:YcodeQueueNotification
                                  object:nil
                                   queue:[NSOperationQueue mainQueue]
                              usingBlock:^(NSNotification *notification) {
                                Record(Join(@[ @"mainQueue:", Describe(notification) ]));
                              }];
  id onQueue = [center addObserverForName:YcodeQueueNotification
                                   object:nil
                                    queue:queue
                               usingBlock:^(NSNotification *notification) {
                                 Record(Join(@[ @"ownQueue:", Describe(notification) ]));
                               }];
  Record(@"queue post");
  [center postNotificationName:YcodeQueueNotification object:nil];
  Record(@"queue returned");
  [center removeObserver:onMain];
  [center removeObserver:onQueue];

  // NSNotificationQueue: NSPostNow posts before returning; NSPostWhenIdle and
  // NSPostASAP post from the run loop after the checks, ASAP first, and the
  // second ASAP notification coalesces with the first (the observers are
  // registerWithRegistry:'s, and log "queued:" entries).
  YcodeNotificationObserver *now = Observer(@"postNow");
  [center addObserver:now selector:@selector(heard:) name:YcodeNowNotification object:nil];
  NSNotificationQueue *notificationQueue = [NSNotificationQueue defaultQueue];
  Record(@"now post");
  [notificationQueue enqueueNotification:[NSNotification notificationWithName:YcodeNowNotification
                                                                         object:nil]
                            postingStyle:NSPostNow];
  Record(@"now returned");
  [center removeObserver:now];
  [notificationQueue enqueueNotification:[NSNotification notificationWithName:YcodeIdleNotification
                                                                         object:nil]
                            postingStyle:NSPostWhenIdle];
  for (int i = 0; i < 2; i++) {
    [notificationQueue enqueueNotification:[NSNotification notificationWithName:YcodeAsapNotification
                                                                           object:nil]
                              postingStyle:NSPostASAP
                              coalesceMask:NSNotificationCoalescingOnName
                                  forModes:nil];
  }
  Record(@"queued");

  Record(Join(@[ @"end ", phase ]));
  Save();
}

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  notificationLog = [NSMutableArray array];
  senderOne = [[NSObject alloc] init];
  senderTwo = [[NSObject alloc] init];
  for (NSNotificationName name in @[ YcodeAsapNotification, YcodeIdleNotification ]) {
    [[NSNotificationCenter defaultCenter] addObserverForName:name
                                                      object:nil
                                                       queue:nil
                                                  usingBlock:^(NSNotification *notification) {
                                                    Record(Join(@[ @"queued:", notification.name ]));
                                                    Save();
                                                    if (name == YcodeIdleNotification && pendingResult) {
                                                      pendingResult(@"done");
                                                      pendingResult = nil;
                                                    }
                                                  }];
  }
  RunChecks(@"launch");
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeAppNotificationsProbe"];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/app_notifications"
                                  binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    if ([call.method isEqualToString:@"run"]) {
      Record(Join(@[ @"swift ", call.arguments ]));
      RunChecks(@"channel");
      // Answered once NSNotificationQueue has posted the idle notification.
      pendingResult = result;
    } else {
      result(FlutterMethodNotImplemented);
    }
  }];
}

@end
