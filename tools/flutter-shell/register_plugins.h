// The simulator shell registers the exact native plugins selected by Ycode.
#ifdef YCODE_NATIVE_PLUGINS
#import "path_provider_foundation-Swift.h"
#import "url_launcher_ios-Swift.h"
#endif

static void RegisterPlugins(NSObject<FlutterPluginRegistry>* registry) {
#ifdef YCODE_NATIVE_PLUGINS
  NSBundle* bundle = NSBundle.mainBundle;
  if ([[bundle objectForInfoDictionaryKey:@"YcodeRegisterPathProvider"] boolValue]) {
    [PathProviderPlugin registerWithRegistrar:[registry registrarForPlugin:@"PathProviderPlugin"]];
  }
  if ([[bundle objectForInfoDictionaryKey:@"YcodeRegisterUrlLauncher"] boolValue]) {
    [URLLauncherPlugin registerWithRegistrar:[registry registrarForPlugin:@"URLLauncherPlugin"]];
  }
#endif
}
