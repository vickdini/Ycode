// Native side of the Flutter channels fixture. The app delegate registers
// event channels that stream from timers and dispatch queues while the app is
// idle, and calls into Dart with FlutterMethodChannel.invokeMethod. It keeps
// the stream handlers as `NSObject & FlutterStreamHandler` values and runs
// dispatch work off the main thread (DispatchProbe). It casts Swift protocol
// existentials (protocolProbe), waits with finite timeouts (waitProbe), uses
// standard library protocols, conditional conformances, and errors
// (stdlibProbe), and inactive, suspended, and targeted queues, work items, and
// timer sources (queueProbe). The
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

// Swift protocol existentials and casts that need protocol conformance lookup.
private protocol Greeter {
  func greet() -> String
}

private struct SmallGreeter: Greeter {
  let name: String
  func greet() -> String { "small " + name }
}

/// Too large for an existential's inline buffer, so containers box it.
private struct LargeGreeter: Greeter {
  let a: Int
  let b: Int
  let c: Int
  let d: Int
  let label: String
  func greet() -> String { "large \(a + b + c + d) " + label }
}

private final class ClassGreeter: Greeter {
  let name: String
  init(_ name: String) { self.name = name }
  func greet() -> String { "class " + name }
}

private final class ObjectGreeter: NSObject, Greeter {
  func greet() -> String { "object" }
}

/// Casts a value of a generic type, which reaches the runtime's dynamic cast
/// with the concrete type as the source.
private func genericGreeting<T>(_ value: T) -> String {
  if let greeter = value as? Greeter { return greeter.greet() }
  return "none"
}

/// Stores conformers in `[Greeter]` and `[Any]`, casts them back to `Greeter`
/// and to class-bound compositions with it, and reports what each call saw.
private func protocolProbe() -> String {
  let greeters: [Greeter] = [
    SmallGreeter(name: "s"), LargeGreeter(a: 1, b: 2, c: 3, d: 4, label: "l"),
    ClassGreeter("c"), ObjectGreeter(),
  ]
  var direct = ""
  for greeter in greeters { direct += (direct.isEmpty ? "" : ",") + greeter.greet() }
  let values: [Any] = ["text", 7, greeters[0], greeters[1], greeters[2], greeters[3]]
  var cast = ""
  var objects = 0
  var nsobjects = 0
  for value in values {
    if let greeter = value as? Greeter { cast += (cast.isEmpty ? "" : ",") + greeter.greet() }
    if let greeter = value as? AnyObject & Greeter {
      objects += 1
      cast += ",+" + greeter.greet()
    }
    if value is NSObject & Greeter { nsobjects += 1 }
  }
  let object: AnyObject = ClassGreeter("o")
  let fromObject = (object as? Greeter)?.greet() ?? "none"
  let generic = genericGreeting(LargeGreeter(a: 5, b: 5, c: 5, d: 5, label: "g"))
  let copies = greeters
  return "direct=" + direct + " cast=" + cast
    + " objects=\(objects) nsobjects=\(nsobjects) anyObject=" + fromObject
    + " generic=" + generic + " copy=" + copies[1].greet()
}

private func describe(_ result: DispatchTimeoutResult) -> String {
  switch result {
  case .success: return "success"
  case .timedOut: return "timedOut"
  @unknown default: return "unknown"
  }
}

/// Waits with finite timeouts on a worker thread, runs a work item and a
/// concurrent loop, and reports the results on the main queue.
private func waitProbe(_ done: @escaping (String) -> Void) {
  DispatchQueue.global(qos: .userInitiated).async {
    let never = DispatchSemaphore(value: 0)
    let timedOut = describe(never.wait(timeout: .now() + .milliseconds(50)))
    let wall = describe(never.wait(wallTimeout: .now() + 0.05))
    let group = DispatchGroup()
    var worked = 0
    DispatchQueue.global(qos: .utility).async(group: group) { worked += 1 }
    let groupResult = describe(group.wait(timeout: .now() + 5))
    let lock = DispatchQueue(label: "ycode.apply")
    var sum = 0
    DispatchQueue.concurrentPerform(iterations: 4) { index in
      lock.sync { sum += index + 1 }
    }
    var itemRuns = 0
    let item = DispatchWorkItem { itemRuns += 1 }
    DispatchQueue.global().async(execute: item)
    item.wait()
    // libdispatch stops the app when a work item that was waited on runs again,
    // so a second item counts the synchronous perform().
    DispatchWorkItem { itemRuns += 1 }.perform()
    DispatchQueue.main.async {
      done(
        "semaphore=" + timedOut + " wall=" + wall + " group=" + groupResult
          + " worked=\(worked) apply=\(sum) item=\(itemRuns) label=" + lock.label)
    }
  }
}

// Casts that need conditional conformances, Error boxes, and the standard
// library's own conformances, written as plain Swift (stdlibProbe).

/// An array of greeters greets with each of them.
extension Array: Greeter where Element: Greeter {
  fileprivate func greet() -> String {
    var parts: [String] = []
    for element in self { parts.append(element.greet()) }
    return "[" + parts.joined(separator: "|") + "]"
  }
}

private enum ProbeError: Error {
  case missing(Int)
  case broken
}

private struct Labelled: CustomStringConvertible {
  let n: Int
  var description: String { "labelled \(n)" }
}

private protocol Named { var name: String { get } }
private protocol Aged { var age: Int { get } }
private protocol Tagged { var tag: String { get } }

private final class Person: Named, Aged, Tagged {
  var name: String { "ada" }
  var age: Int { 36 }
  var tag: String { "p" }
}

private func fail(_ code: Int) throws -> Int { throw ProbeError.missing(code) }

private func stdlibProbe() -> String {
  var parts: [String] = []
  let nested: Any = [SmallGreeter(name: "a"), SmallGreeter(name: "b")]
  parts.append("conditional=" + ((nested as? Greeter)?.greet() ?? "none"))
  let numbers: Any = [1, 2]
  parts.append("plain=\(numbers is Greeter)")

  let failure: Any = ProbeError.missing(7)
  if let error = failure as? Error, let probe = error as? ProbeError,
    case .missing(let code) = probe
  {
    parts.append("error=\(code)")
  }
  do {
    _ = try fail(3)
  } catch ProbeError.missing(let code) {
    parts.append("caught=\(code)")
  } catch {
    parts.append("caught=other")
  }

  let person: AnyObject = Person()
  if let named = person as? AnyObject & Named & Aged & Tagged {
    parts.append("three=\(named.name),\(named.age),\(named.tag)")
  }

  let values: [Any] = [42, "text", 2.5, true, [1, 2], Labelled(n: 3)]
  var described: [String] = []
  var printed: [String] = []
  for value in values {
    if let item = value as? CustomStringConvertible { described.append(item.description) }
    printed.append(String(describing: value))
  }
  parts.append("described=" + described.joined(separator: ";"))
  parts.append("printed=" + printed.joined(separator: ";"))

  let scalars: [Any] = [42, "text", 2.5, true, Labelled(n: 3)]
  var hashables = 0
  var keys: [AnyHashable] = []
  for value in scalars {
    if value is any Hashable { hashables += 1 }
    if let key = value as? AnyHashable { keys.append(key) }
  }
  parts.append(
    "hashables=\(hashables) keys=\(keys.count) same=\(keys[0] == AnyHashable(42)) "
      + "different=\(keys[0] == keys[1])")

  var squares: [Int] = []
  for i in 0..<4 { squares.append(i * i) }
  let ready = squares.count == 4
  parts.append("squares=\(squares) ready=\(ready)")
  return parts.joined(separator: " ")
}

/// Dispatch beyond plain queues, on a worker thread: an initially inactive queue,
/// a suspended queue, a queue whose target is suspended, QoS from a target queue
/// and from a work item, DispatchWorkItem notify and cancel, concurrentPerform
/// across workers, and a repeating timer source that cancels itself.
private func queueProbe(_ done: @escaping (String) -> Void) {
  DispatchQueue.global(qos: .userInitiated).async {
    var parts: [String] = []
    let signal = DispatchSemaphore(value: 0)

    let inactive = DispatchQueue(label: "ycode.inactive", attributes: .initiallyInactive)
    inactive.async { signal.signal() }
    let idle = describe(signal.wait(timeout: .now() + .milliseconds(50)))
    inactive.activate()
    parts.append("inactive=" + idle + "," + describe(signal.wait(timeout: .now() + 5)))

    let paused = DispatchQueue(label: "ycode.paused")
    paused.suspend()
    paused.async { signal.signal() }
    let held = describe(signal.wait(timeout: .now() + .milliseconds(50)))
    paused.resume()
    parts.append("suspended=" + held + "," + describe(signal.wait(timeout: .now() + 5)))

    let root = DispatchQueue(label: "ycode.root")
    let child = DispatchQueue(label: "ycode.child", target: root)
    root.suspend()
    child.async { signal.signal() }
    let blocked = describe(signal.wait(timeout: .now() + .milliseconds(50)))
    root.resume()
    parts.append("target=" + blocked + "," + describe(signal.wait(timeout: .now() + 5)))

    let utility = DispatchQueue(label: "ycode.utility", target: .global(qos: .utility))
    var inherited = false
    utility.async {
      inherited = qos_class_self() == QOS_CLASS_UTILITY
      signal.signal()
    }
    signal.wait()
    let plain = DispatchQueue(label: "ycode.plain")
    var raised = false
    plain.async(qos: .userInteractive) {
      raised = qos_class_self() == QOS_CLASS_USER_INTERACTIVE
      signal.signal()
    }
    signal.wait()
    parts.append("qos=\(inherited),\(raised)")

    var runs = 0
    let item = DispatchWorkItem { runs += 1 }
    item.notify(queue: plain) { signal.signal() }
    DispatchQueue.global().async(execute: item)
    signal.wait()
    let skipped = DispatchWorkItem { runs += 100 }
    skipped.cancel()
    plain.async(execute: skipped)
    plain.sync {}
    parts.append("item=\(runs) cancelled=\(skipped.isCancelled)")

    let meet = DispatchSemaphore(value: 0)
    var met = "none"
    DispatchQueue.concurrentPerform(iterations: 2) { index in
      if index == 0 {
        met = describe(meet.wait(timeout: .now() + 5))
      } else {
        meet.signal()
      }
    }
    parts.append("apply=" + met)

    var fires = 0
    let timer = DispatchSource.makeTimerSource(queue: plain)
    timer.setEventHandler {
      fires += 1
      if fires == 3 { timer.cancel() }
    }
    timer.setCancelHandler { signal.signal() }
    timer.schedule(deadline: .now() + .milliseconds(20), repeating: .milliseconds(20))
    timer.resume()
    signal.wait()
    parts.append("timer=\(fires),\(timer.isCancelled)")

    DispatchQueue.main.async { done(parts.joined(separator: " ")) }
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
      case "protocols":
        result(protocolProbe())
      case "waits":
        waitProbe { line in result(line) }
      case "stdlib":
        result(stdlibProbe())
      case "queues":
        queueProbe { line in result(line) }
      default:
        result(FlutterMethodNotImplemented)
      }
    }
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }
}
