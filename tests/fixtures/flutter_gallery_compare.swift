// Native side of the gallery-compare fixture: Dart's Platform.environment is
// empty on iOS, so the app delegate answers the `scene` method on the
// `gallery_compare` channel with the GALLERY_SCENE environment variable, which
// `xcrun simctl launch` sets from SIMCTL_CHILD_GALLERY_SCENE (as Ycode does).
// Copy this file over ios/Runner/AppDelegate.swift.

import Flutter
import UIKit

@main
@objc class AppDelegate: FlutterAppDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    GeneratedPluginRegistrant.register(with: self)
    let controller = window?.rootViewController as! FlutterViewController
    let channel = FlutterMethodChannel(
      name: "gallery_compare", binaryMessenger: controller.binaryMessenger)
    channel.setMethodCallHandler { call, result in
      if call.method == "scene" {
        result(ProcessInfo.processInfo.environment["GALLERY_SCENE"] ?? "")
      } else {
        result(FlutterMethodNotImplemented)
      }
    }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
