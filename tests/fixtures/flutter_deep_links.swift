// Starts the deep links fixture with the Objective-C app delegate in
// flutter_deep_links.m, so that launch options reach FlutterAppDelegate without
// Swift bridging them to [UIApplication.LaunchOptionsKey: Any], which Ycode's
// Swift runtime doesn't support yet. Replaces ios/Runner/AppDelegate.swift.
import UIKit

@main
enum Main {
  static func main() {
    _ = UIApplicationMain(
      CommandLine.argc, CommandLine.unsafeArgv, nil, "YcodeDeepLinksAppDelegate")
  }
}
