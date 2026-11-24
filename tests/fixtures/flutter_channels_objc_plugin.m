// Objective-C plugin for the Flutter channels fixture. It registers through
// GeneratedPluginRegistrant, answers a method call, reports what constant
// collection and number literals hold, and streams two events from an NSTimer
// before ending the stream.
//
// Create the plugin with
//   flutter create --template=plugin --platforms=ios -i objc ycode_objc_probe
// and copy this file over ios/Classes/YcodeObjcProbePlugin.m. See the README.

#import "YcodeObjcProbePlugin.h"

@interface YcodeObjcProbePlugin () <FlutterStreamHandler>
@property(nonatomic, copy) FlutterEventSink sink;
@property(nonatomic, strong) NSTimer *timer;
@property(nonatomic) NSInteger sent;
@end

@implementation YcodeObjcProbePlugin

+ (void)registerWithRegistrar:(NSObject<FlutterPluginRegistrar> *)registrar {
  YcodeObjcProbePlugin *instance = [[YcodeObjcProbePlugin alloc] init];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode_objc_probe"
                                  binaryMessenger:[registrar messenger]];
  [registrar addMethodCallDelegate:instance channel:channel];
  FlutterEventChannel *events =
      [FlutterEventChannel eventChannelWithName:@"ycode_objc_probe/events"
                                binaryMessenger:[registrar messenger]];
  [events setStreamHandler:instance];
}

- (void)handleMethodCall:(FlutterMethodCall *)call result:(FlutterResult)result {
  if ([@"hello" isEqualToString:call.method]) {
    result([@"objc " stringByAppendingString:call.arguments]);
  } else if ([@"literals" isEqualToString:call.method]) {
    result([self literals]);
  } else {
    result(FlutterMethodNotImplemented);
  }
}

// Literals whose elements are all constants. Current clang emits them as
// statically initialized NSConstantArray, NSConstantDictionary, and
// NSConstantIntegerNumber, NSConstantFloatNumber, and NSConstantDoubleNumber
// objects instead of calls to NSArray, NSDictionary, and NSNumber. The reply
// sends the collections themselves through the codec, then what messages and
// Core Foundation calls on them return.
- (NSArray *)literals {
  NSArray *array = @[ @"a", @"b", @3 ];
  NSDictionary *dictionary = @{@"k1" : @1, @"k2" : @"v", @"k0" : @[ @1, @2.5 ]};
  NSNumber *big = @(1234567890123LL);
  NSNumber *half = @0.5;
  NSNumber *single = @1.5f;
  NSInteger sum = 0;
  for (NSNumber *number in @[ @1, @2, @3 ]) {
    sum += number.integerValue;
  }
  NSMutableArray *grown = [array mutableCopy];
  [grown addObject:@"c"];
  return @[
    array,
    dictionary,
    @(array.count),
    array[1],
    [array objectAtIndex:2],
    @([array containsObject:@"b"]),
    @([array indexOfObject:@3]),
    @(dictionary.count),
    dictionary[@"k2"],
    [dictionary objectForKey:@"k0"],
    @(dictionary.allKeys.count),
    @([array copy] == array),
    @([dictionary copy] == dictionary),
    big,
    @(half.doubleValue * 4),
    @(single.floatValue * 2),
    @(big.longLongValue == 1234567890123LL),
    @(sum),
    @(CFArrayGetCount((__bridge CFArrayRef)array)),
    (__bridge id)CFDictionaryGetValue((__bridge CFDictionaryRef)dictionary, @"k1"),
    @(grown.count),
    @(array.count),
    @([array isKindOfClass:[NSArray class]]),
    @([dictionary isKindOfClass:[NSDictionary class]]),
    @([big isKindOfClass:[NSNumber class]]),
  ];
}

- (FlutterError *)onListenWithArguments:(id)arguments eventSink:(FlutterEventSink)events {
  self.sink = events;
  self.sent = 0;
  self.timer = [NSTimer scheduledTimerWithTimeInterval:0.15
                                                target:self
                                              selector:@selector(fire:)
                                              userInfo:nil
                                               repeats:YES];
  return nil;
}

- (void)fire:(NSTimer *)timer {
  self.sent += 1;
  self.sink(@(self.sent * 10));
  if (self.sent == 2) {
    [timer invalidate];
    self.timer = nil;
    self.sink(FlutterEndOfEventStream);
  }
}

- (FlutterError *)onCancelWithArguments:(id)arguments {
  [self.timer invalidate];
  self.timer = nil;
  self.sink = nil;
  return nil;
}

@end
