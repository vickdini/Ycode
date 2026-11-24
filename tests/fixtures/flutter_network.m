// Native probe for flutter_network.dart on the "ycode/network" method channel.
//
// "config" returns the local test servers' ports and the network mode, which
// tests/flutter_network.py passes as SIMCTL_CHILD_NETWORK_HTTP_PORT,
// SIMCTL_CHILD_NETWORK_TLS_PORT, and SIMCTL_CHILD_NETWORK_MODE, as for
// `xcrun simctl launch`. "get" and "post" make NSURLSession requests and return
// the status code and body, or the NSError code.
//
// Build a Flutter 3.32.8 template with flutter_network.dart as its
// lib/main.dart. Run "flutter build ios --simulator --debug --config-only",
// copy this file over ios/Runner/GeneratedPluginRegistrant.m, then build with
// xcodebuild so that Flutter does not regenerate the registrant. See
// tests/fixtures/build-fixtures.sh.

#import "GeneratedPluginRegistrant.h"

#import <Foundation/Foundation.h>
#include <stdlib.h>

// Formats an integer without printf, which the compiler would turn into a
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

static NSString *Environment(const char *name) {
  const char *value = getenv(name);
  return value == NULL ? @"" : [NSString stringWithUTF8String:value];
}

static void Send(NSURLRequest *request, FlutterResult result) {
  NSURLSessionDataTask *task = [[NSURLSession sharedSession]
      dataTaskWithRequest:request
        completionHandler:^(NSData *data, NSURLResponse *response, NSError *error) {
          NSArray<NSString *> *values;
          if (error != nil) {
            values = @[ Integer([error code]) ];
          } else {
            NSHTTPURLResponse *http = (NSHTTPURLResponse *)response;
            NSString *body = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
            NSString *type = [[http allHeaderFields] objectForKey:@"Content-Type"];
            values = @[
              Integer([http statusCode]), body == nil ? @"(nil)" : body,
              type == nil ? @"(nil)" : type
            ];
          }
          dispatch_async(dispatch_get_main_queue(), ^{
            result(values);
          });
        }];
  [task resume];
}

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar =
      [registry registrarForPlugin:@"YcodeNetworkProbe"];
  FlutterMethodChannel *channel =
      [FlutterMethodChannel methodChannelWithName:@"ycode/network"
                                  binaryMessenger:[registrar messenger]];
  [channel setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {
    if ([[call method] isEqualToString:@"config"]) {
      result(@[
        Environment("NETWORK_HTTP_PORT"), Environment("NETWORK_TLS_PORT"),
        Environment("NETWORK_MODE")
      ]);
    } else if ([[call method] isEqualToString:@"get"]) {
      NSURL *url = [NSURL URLWithString:[call arguments]];
      Send([NSURLRequest requestWithURL:url], result);
    } else if ([[call method] isEqualToString:@"post"]) {
      NSMutableURLRequest *request =
          [NSMutableURLRequest requestWithURL:[NSURL URLWithString:[call arguments]]];
      [request setHTTPMethod:@"POST"];
      [request setValue:@"text/plain" forHTTPHeaderField:@"Content-Type"];
      [request setHTTPBody:[@"ping-123" dataUsingEncoding:NSUTF8StringEncoding]];
      Send(request, result);
    } else {
      result(FlutterMethodNotImplemented);
    }
  }];
}

@end
