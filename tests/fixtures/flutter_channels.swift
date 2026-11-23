// Native side of the Flutter channels fixture. The app delegate registers
// event channels that stream from timers and dispatch queues while the app is
// idle, and calls into Dart with FlutterMethodChannel.invokeMethod. The
// Objective-C and Swift probe plugins (flutter_channels_objc_plugin.m and
// flutter_channels_swift_plugin.swift) register through
// GeneratedPluginRegistrant. flutter_channels.dart renders the results.
//
// Copy this file over ios/Runner/AppDelegate.swift. See the README for the
// full build steps.

import Flutter
import UIKit

// Counts how often Dart started and stopped listening, for the summary.
private var listens = 0
private var cancels = 0
private var pingReply = "none"

/// Sends three events from a repeating block-based Timer, then ends the stream.
private final class TickStream: NSObject, FlutterStreamHandler {
  private var timer: Timer?

  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink)
    -> FlutterError?
  {
    listens += 1
    var sent = 0
    timer = Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { timer in
      sent += 1
      events("tick \(sent)")
      if sent == 3 {
        timer.invalidate()
        events(FlutterEndOfEventStream)
      }
    }
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    timer?.invalidate()
    timer = nil
    return nil
  }
}

/// Reports an error from a delayed main-queue block, then ends the stream.
private final class ErrorStream: NSObject, FlutterStreamHandler {
  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink)
    -> FlutterError?
  {
    listens += 1
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
      events(FlutterError(code: "boom", message: "native error", details: 42))
      events(FlutterEndOfEventStream)
    }
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? { nil }
}

/// Counts up every 0.1 seconds on the main queue until Dart cancels.
private final class EndlessStream: NSObject, FlutterStreamHandler {
  private var active = false

  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink)
    -> FlutterError?
  {
    listens += 1
    active = true
    tick(1, events)
    return nil
  }

  private func tick(_ value: Int, _ events: @escaping FlutterEventSink) {
    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self] in
      guard let self, self.active else { return }
      events(value)
      self.tick(value + 1, events)
    }
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    active = false
    cancels += 1
    return nil
  }
}

@main
@objc class AppDelegate: FlutterAppDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    GeneratedPluginRegistrant.register(with: self)
    let messenger = registrar(forPlugin: "YcodeChannels")!.messenger()
    FlutterEventChannel(name: "ycode/ticks", binaryMessenger: messenger)
      .setStreamHandler(TickStream())
    FlutterEventChannel(name: "ycode/errors", binaryMessenger: messenger)
      .setStreamHandler(ErrorStream())
    FlutterEventChannel(name: "ycode/endless", binaryMessenger: messenger)
      .setStreamHandler(EndlessStream())
    let calls = FlutterMethodChannel(name: "ycode/calls", binaryMessenger: messenger)
    calls.setMethodCallHandler { call, result in
      switch call.method {
      case "start":
        // Call back into Dart once the app is idle and check the reply.
        DispatchQueue.main.async {
          calls.invokeMethod("ping", arguments: ["value": 41]) { reply in
            if let error = reply as? FlutterError {
              pingReply = "error \(error.code)"
            } else if let value = reply as? Int {
              pingReply = "\(value)"
            } else {
              pingReply = "unexpected \(String(describing: reply))"
            }
            calls.invokeMethod("pong", arguments: pingReply)
          }
        }
        result(nil)
      case "summary":
        result("reply=\(pingReply) listens=\(listens) cancels=\(cancels)")
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
