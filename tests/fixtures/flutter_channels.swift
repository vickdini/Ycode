// Native side of the Flutter channels fixture. The app delegate registers
// event channels that stream from timers and dispatch queues while the app is
// idle, and calls into Dart with FlutterMethodChannel.invokeMethod. It keeps
// the stream handlers as `NSObject & FlutterStreamHandler` values and runs
// dispatch work off the main thread (DispatchProbe). The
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

/// Runs dispatch work off the main thread and reports what it saw in one line:
/// global queue work with its QoS, two readers that overlap on a concurrent queue
/// (the first waits for the second), a barrier that waits for both and runs
/// alone, a serial queue that the main thread waits on synchronously while it
/// still has queued work, and a group that notifies the main queue.
private final class DispatchProbe {
  private let log = DispatchQueue(label: "ycode.log")
  private let store = DispatchQueue(
    label: "ycode.store", qos: .userInitiated, attributes: .concurrent)
  private let serial = DispatchQueue(label: "ycode.serial")
  private var events = ""
  private var serialOrder = ""
  private var offMain = 0
  private var utility = 0

  /// Appends to the event line from any thread through the serial log queue.
  private func note(_ event: String) {
    log.sync { events += " " + event }
  }

  func run(_ done: @escaping (String) -> Void) {
    let group = DispatchGroup()
    for _ in [1, 2, 3] {
      DispatchQueue.global(qos: .utility).async(group: group) {
        let main = Thread.isMainThread
        let qos = qos_class_self().rawValue == QOS_CLASS_UTILITY.rawValue
        self.log.sync {
          if !main { self.offMain += 1 }
          if qos { self.utility += 1 }
        }
      }
    }
    let overlap = DispatchSemaphore(value: 0)
    store.async(group: group) {
      overlap.wait()
      self.note("r1")
    }
    store.async(group: group) {
      self.note("r2")
      overlap.signal()
    }
    store.async(group: group, flags: .barrier) { self.note("w") }
    store.async(group: group) { self.note("r3") }
    serial.async { self.serialOrder += "s1" }
    serial.async { self.serialOrder += " s2" }
    serial.sync { self.serialOrder += " s3" }
    group.notify(queue: .main) {
      let main = Thread.isMainThread
      let events = self.log.sync { self.events }
      done(
        "offMain=\(self.offMain) utility=\(self.utility) main=\(main ? "true" : "false") "
          + "serial=\(self.serialOrder) store=\(events)")
    }
  }
}

// The stream handlers, stored as a protocol composition.
private let streamHandlers: [String: NSObject & FlutterStreamHandler] = [
  "ycode/ticks": TickStream(),
  "ycode/errors": ErrorStream(),
  "ycode/endless": EndlessStream(),
]

/// Counts the values that cast to `NSObject & FlutterStreamHandler`.
private func countStreamHandlers(_ values: [Any]) -> Int {
  var count = 0
  for value in values where value is NSObject & FlutterStreamHandler {
    count += 1
  }
  return count
}

private let dispatchProbe = DispatchProbe()

@main
@objc class AppDelegate: FlutterAppDelegate {
  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    GeneratedPluginRegistrant.register(with: self)
    let messenger = registrar(forPlugin: "YcodeChannels")!.messenger()
    for name in ["ycode/ticks", "ycode/errors", "ycode/endless"] {
      FlutterEventChannel(name: name, binaryMessenger: messenger)
        .setStreamHandler(streamHandlers[name])
    }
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
        let handlers = countStreamHandlers([TickStream(), "tick", NSObject(), ErrorStream()])
        result(
          "reply=\(pingReply) listens=\(listens) cancels=\(cancels) handlers=\(handlers)")
      case "dispatch":
        dispatchProbe.run { line in result(line) }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
