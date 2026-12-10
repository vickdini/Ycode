// Native side of the platform view fixture: a plugin-less app whose plugin
// registrant registers a FlutterPlatformViewFactory for "ycode/native-box".
// Each NativeBox is a UIView subclass with a solid background, a corner
// radius, and a blue square subview. A touch that ends inside the box turns
// its background orange and reports the tap to Dart over the
// "ycode/platform_views" method channel; flutter_platform_views.dart shows
// the count.
//
// Build a Flutter 3.32.8 template with flutter_platform_views.dart as its
// lib/main.dart. Run "flutter build ios --simulator --debug --config-only",
// copy this file over ios/Runner/GeneratedPluginRegistrant.m, then build with
// xcodebuild so that Flutter does not regenerate the registrant.

#import "GeneratedPluginRegistrant.h"

#import <UIKit/UIKit.h>

static FlutterMethodChannel *channel;
static long taps;

@interface NativeBox : UIView
@end

@implementation NativeBox

- (instancetype)initWithFrame:(CGRect)frame {
  if (self = [super initWithFrame:frame]) {
    self.backgroundColor = [UIColor colorWithRed:0.0 green:0.6 blue:0.2 alpha:1.0];
    self.layer.cornerRadius = 12;
    UIView *square = [[UIView alloc] initWithFrame:CGRectMake(20, 20, 60, 60)];
    square.backgroundColor = [UIColor colorWithRed:0.1 green:0.2 blue:0.9 alpha:1.0];
    [self addSubview:square];
  }
  return self;
}

- (void)touchesEnded:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
  taps += 1;
  self.backgroundColor = [UIColor colorWithRed:1.0 green:0.55 blue:0.0 alpha:1.0];
  [channel invokeMethod:@"tapped" arguments:@(taps)];
}

@end

@interface NativeBoxView : NSObject <FlutterPlatformView>
@property(nonatomic, strong) NativeBox *box;
@end

@implementation NativeBoxView

- (UIView *)view {
  return self.box;
}

@end

@interface NativeBoxFactory : NSObject <FlutterPlatformViewFactory>
@end

@implementation NativeBoxFactory

- (NSObject<FlutterPlatformView> *)createWithFrame:(CGRect)frame
                                    viewIdentifier:(int64_t)viewId
                                         arguments:(id)args {
  NativeBoxView *view = [[NativeBoxView alloc] init];
  view.box = [[NativeBox alloc] initWithFrame:frame];
  return view;
}

@end

@implementation GeneratedPluginRegistrant

+ (void)registerWithRegistry:(NSObject<FlutterPluginRegistry> *)registry {
  NSObject<FlutterPluginRegistrar> *registrar = [registry registrarForPlugin:@"YcodeNativeBox"];
  [registrar registerViewFactory:[[NativeBoxFactory alloc] init] withId:@"ycode/native-box"];
  channel = [FlutterMethodChannel methodChannelWithName:@"ycode/platform_views"
                                        binaryMessenger:[registrar messenger]];
}

@end
