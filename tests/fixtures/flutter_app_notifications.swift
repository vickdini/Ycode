// Swift side of the app notifications fixture: NotificationCenter.default's
// post(name:object:userInfo:), a closure observer from
// addObserver(forName:object:queue:using:), and an @objc selector observer
// that takes a Notification. The result ("OK" or what failed) reaches Dart
// over the "ycode/app_notifications_swift" method channel; Dart passes it to
// the Objective-C probe (flutter_app_notifications.m), which logs it.
//
// Copy this file over ios/Runner/AppDelegate.swift of the fixture's Flutter app
// (tests/fixtures/build-fixtures.sh app-notifications).

import Flutter
import UIKit

private let swiftNotification = Notification.Name("YcodeSwiftNotification")

private final class SelectorObserver: NSObject {
  var heard = 0
  var value = 0

  @objc func heard(_ notification: Notification) {
    heard += 1
    if let number = notification.userInfo?["value"] as? Int {
      value = number
    }
  }
}

private func checkNotifications() -> String {
  let center = NotificationCenter.default
  var heard = 0
  var value = 0
  var sameName = false
  let token = center.addObserver(forName: swiftNotification, object: nil, queue: nil) { notification in
    heard += 1
    sameName = notification.name == swiftNotification
    if let number = notification.userInfo?["value"] as? Int {
      value = number
    }
  }
  let observer = SelectorObserver()
  center.addObserver(
    observer, selector: #selector(SelectorObserver.heard(_:)), name: swiftNotification, object: nil)
  center.post(name: swiftNotification, object: nil, userInfo: ["value": 42])
  // Both observers ran before post returned.
  if heard != 1 { return "FAILED: the closure heard \(heard) before post returned" }
  if !sameName { return "FAILED: the closure saw another name" }
  if value != 42 { return "FAILED: the closure saw userInfo value \(value)" }
  if observer.heard != 1 || observer.value != 42 {
    return "FAILED: the selector observer heard \(observer.heard), value \(observer.value)"
  }
  center.removeObserver(token)
  center.removeObserver(observer)
  center.post(name: swiftNotification, object: nil)
  if heard != 1 || observer.heard != 1 { return "FAILED: removed observers heard a post" }
  return "OK"
}

@main
@objc class AppDelegate: FlutterAppDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    GeneratedPluginRegistrant.register(with: self)
    let result = checkNotifications()
    let messenger = registrar(forPlugin: "YcodeAppNotificationsSwift")!.messenger()
    let channel = FlutterMethodChannel(name: "ycode/app_notifications_swift", binaryMessenger: messenger)
    channel.setMethodCallHandler { _, reply in reply(result) }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
