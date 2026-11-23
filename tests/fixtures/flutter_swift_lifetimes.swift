// Exercises Swift object lifetimes on the host Swift runtime: deinit, weak and
// unowned references. The result reaches Dart over a method channel and
// flutter_swift_lifetimes.dart renders it.
//
// Copy this file over ios/Runner/AppDelegate.swift of a stock Flutter app. See
// the README for the full build steps.

import Flutter
import UIKit

private var deinits = 0

private final class Child {
  deinit { deinits += 1 }
}

private final class Probe {
  // Destroying the probe releases the child from inside the probe's deinit.
  let child = Child()
  deinit { deinits += 1 }
}

private final class Holder {
  weak var target: Probe?
}

private func checkLifetimes() -> String {
  var strong: Probe? = Probe()
  weak var weakProbe = strong
  unowned let unownedProbe = strong!
  let holder = Holder()
  holder.target = strong
  // Reading the unowned reference needs a live object.
  _ = unownedProbe.child
  if weakProbe == nil || holder.target == nil || deinits != 0 {
    return "FAILED: references were not set"
  }
  strong = nil
  if weakProbe != nil { return "FAILED: weak local not nil" }
  if holder.target != nil { return "FAILED: weak property not nil" }
  if deinits != 2 { return "FAILED: deinits=\(deinits)" }
  return "OK"
}

@main
@objc class AppDelegate: FlutterAppDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    GeneratedPluginRegistrant.register(with: self)
    let result = checkLifetimes()
    let messenger = registrar(forPlugin: "YcodeSwiftLifetimes")!.messenger()
    let channel = FlutterMethodChannel(name: "ycode/swift_lifetimes", binaryMessenger: messenger)
    channel.setMethodCallHandler { _, reply in reply(result) }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
