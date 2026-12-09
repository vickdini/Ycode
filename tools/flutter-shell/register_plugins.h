// Registers the native plugins Ycode selected for the project. Info.plist's
// YcodeNativePlugins lists each one's Objective-C runtime class name and
// registrar key, as Flutter's GeneratedPluginRegistrant registers them. The
// plugins shells link every plugin framework weakly, and Ycode keeps only the
// frameworks of the listed plugins, so the classes are looked up by name.
#import <objc/runtime.h>

static void RegisterPlugins(NSObject<FlutterPluginRegistry>* registry) {
  NSArray* plugins = [NSBundle.mainBundle objectForInfoDictionaryKey:@"YcodeNativePlugins"];
  for (NSDictionary* plugin in plugins) {
    NSString* name = [plugin objectForKey:@"class"];
    Class<FlutterPlugin> pluginClass = (Class<FlutterPlugin>)objc_getClass(name.UTF8String);
    if (pluginClass == nil) {
      NSLog(@"Ycode shell: no plugin class %@", name);
      continue;
    }
    [pluginClass registerWithRegistrar:[registry registrarForPlugin:[plugin objectForKey:@"registrar"]]];
  }
}
