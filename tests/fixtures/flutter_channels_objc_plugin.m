// Objective-C plugin for the Flutter channels fixture. It registers through
// GeneratedPluginRegistrant, answers a method call, and streams two events
// from an NSTimer before ending the stream.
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
  } else {
    result(FlutterMethodNotImplemented);
  }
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
