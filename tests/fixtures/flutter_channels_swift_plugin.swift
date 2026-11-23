// Swift plugin for the Flutter channels fixture. It registers through
// GeneratedPluginRegistrant and answers a method call with its argument.
//
// Create the plugin with
//   flutter create --template=plugin --platforms=ios ycode_swift_probe
// and copy this file over ios/Classes/YcodeSwiftProbePlugin.swift. See the
// README.

import Flutter
import UIKit

public class YcodeSwiftProbePlugin: NSObject, FlutterPlugin {
  public static func register(with registrar: FlutterPluginRegistrar) {
    let channel = FlutterMethodChannel(
      name: "ycode_swift_probe", binaryMessenger: registrar.messenger())
    registrar.addMethodCallDelegate(YcodeSwiftProbePlugin(), channel: channel)
  }

  public func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    switch call.method {
    case "hello":
      result("swift \(call.arguments as? String ?? "?")")
    default:
      result(FlutterMethodNotImplemented)
    }
  }
}
