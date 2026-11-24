// Starts the location fixture with the Objective-C app delegate in
// flutter_location.m, as flutter_permissions.swift does. Replaces
// ios/Runner/AppDelegate.swift.
import UIKit

@main
enum Main {
  static func main() {
    _ = UIApplicationMain(
      CommandLine.argc, CommandLine.unsafeArgv, nil, "YcodeLocationAppDelegate")
  }
}
