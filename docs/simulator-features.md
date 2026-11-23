# Ycode simulator feature checklist

Ycode targets an open-source iOS and iPadOS compatibility runtime on x86-64 Windows and Linux. App preview runs locally on those hosts. This checklist covers simulator behavior and the developer workflows that feed into it.

Update the matching entry alongside each feature change and link the fixture, test, or release that verifies it. Record the host, device profile, and app or framework version when they affect the result. Keep partially supported features open and name the remaining behavior.

## Current coverage

- [x] Run prepared ARM64 iOS Simulator bundles on x86-64 Windows and Linux. Flutter 3.32.8 fixtures cover the counter, AppBar, gradients, bitmaps, nine-patches, and texture atlases. [Cross-platform Flutter regression run](https://github.com/vickdini/Ycode/actions/runs/45122628001)
- [x] Dispatch a single pointer gesture and basic text input. Real Flutter fixtures cover list scrolling and native TextField editing. [Cross-platform Flutter regression run](https://github.com/vickdini/Ycode/actions/runs/45122628001)
- [x] Provide a Windows installer, Linux packages, and a VS Code extension with commands for the demo, a Flutter workspace, and a simulator bundle. [Preview release](https://github.com/vickdini/Ycode/releases/tag/v0.2.0-preview.1) · [User manual](user-manual.md)
- [x] Save a full-resolution PNG from the preview and restart an app from the preview window. Rust regression tests cover PNG pixel fidelity and stopping a busy guest. Desktop verification is tracked below. [User manual](user-manual.md#run-an-ios-simulator-app)
- [x] Save the final framebuffer as PNG from a headless run, including after a scripted tap. The Flutter counter fixture verified a 1170×2532 PNG and both legacy PPM outputs on arm64 macOS. [Flutter regression test](../tests/flutter_counter.py)
- [x] Select between 390×844 at 3× and iPhone SE (3rd generation) 375×667 at 2× in the preview or terminal. The real Flutter counter renders and responds to a tap in both configurations on arm64 macOS. [Flutter regression test](../tests/flutter_counter.py)
- [x] Resolve data imports such as native plugin classes from the declared framework inside the app bundle. A guest regression fixture reads a data symbol through this path.
- [x] Resolve existing metadata for registered Swift Objective-C classes, including stable Swift classes built for older iOS deployment targets. The guest regression fixture verifies the class lookup. [Swift runtime metadata](https://github.com/swiftlang/swift/blob/main/stdlib/public/runtime/Metadata.cpp)
- [x] Prepare the main storyboard and set the app delegate's window before the launch callback. A Flutter fixture obtains the native registrar and binary messenger during launch and renders both counter frames on arm64 macOS. [Registrar fixture](../tests/fixtures/flutter_registrar.m)

## Devices and application lifecycle

- [ ] Add more iPhone and iPad profiles. Verify each profile's safe areas, status bars, and device traits.
- [x] Rotate a running Flutter preview between portrait and one landscape direction. An arm64 macOS fixture verifies guest relayout, a 2532×1170 landscape frame, and a tap on a landscape-only control. [Rotation fixture](../tests/fixtures/flutter_rotation.dart) · [Regression test](../tests/flutter_rotation.py)
- [ ] Add the other landscape direction, upside-down portrait, animated transitions, and app orientation-policy enforcement. Verify both directions interactively on Windows and Linux.
- [ ] Simulate face-up and face-down orientation independently of screen rotation. Add iPad resizing, multitasking, and external displays.
- [ ] Create, duplicate, boot, shut down, restart, reset, and delete persistent simulated devices. Support multiple devices and windows, and select a runtime version per device.
- [ ] Install, update, list, launch, terminate, and uninstall apps by bundle identifier. Preserve per-app data across restarts and erase it when the app or device is reset.
- [ ] Implement the home screen, app switcher, launch handoff, foreground and background notifications, interruptions, lock and unlock, and scene lifecycle.
- [ ] Simulate Home, Sleep/Wake, volume, Action button, and shake events. Add configurable status bar indicators, time, battery, and carrier.
- [ ] Add app-visible Siri and App Intents test scenarios, biometric success and failure, device audio routing, and hardware keyboard connection controls.
- [ ] Cover paired-device, foldable, and multi-display scenarios relevant to iOS and iPadOS, along with CarPlay and integrations with other simulated device families.

[Apple's device interaction controls](https://developer.apple.com/documentation/xcode/interacting-with-your-app-in-device-hub) · [Apple's device configuration](https://developer.apple.com/documentation/xcode/configuring-the-environment-of-a-simulated-device)

## Input, accessibility, and display

- [ ] Verify double tap, touch and hold, drag and drop, swipe timing, edge gestures, and cancelled gestures against apps that handle them.
- [ ] Support multiple simultaneous touches, pinch and rotate gestures, mouse and trackpad scrolling, hover, controllers, and supported accessories.
- [ ] Support keyboard layouts, modifier keys, shortcuts, selection and cursor movement, clipboard copy and paste, IME composition, autocorrect, dictation, and on-screen keyboard behavior.
- [ ] Apply appearance, Dynamic Type, contrast, bold text, reduced motion, preferred language, locale, region, and time zone to the guest. Send trait changes to live apps.
- [ ] Expose the guest accessibility tree to host inspection and test tools. Simulate screen-reader focus, navigation, actions, and announcements.
- [ ] Verify the PNG save dialog on both target desktops. Add capture from an already-running session, clipboard capture, simulated photo-library capture, and screen recording.
- [ ] Complete UIKit and Core Animation compositing and the rendering APIs used by SwiftUI, Flutter, MAUI, and Tauri. Expand text, image, color, animation, and GPU coverage with real app fixtures.
- [ ] Add WebKit and WKWebView compatibility for Tauri and MAUI Blazor apps, including JavaScript bridges, navigation, input, storage, and media.

[Apple's display and accessibility settings](https://developer.apple.com/documentation/xcode/configuring-the-environment-of-a-simulated-device) · [Apple's screenshot and recording controls](https://developer.apple.com/documentation/xcode/capturing-screenshots-and-videos-from-devices)

## System services and native plugins

- [ ] Resolve bundled Objective-C and Swift plugin dependencies and exercise registration, method channels, event channels, and callbacks end to end.
- [x] Run `path_provider` against a writable, per-app guest filesystem. On arm64 macOS, the Flutter 3.32.8 fixture with `path_provider` 2.1.5 and `path_provider_foundation` 2.4.1 runs the plugin on the host Swift runtime. It resolves `/home/ycode/Documents` and `/home/ycode/Library/Caches`, writes and reads back a file, and renders `Read/write OK` at 390×844 and on the iPhone SE profile. The app container is in memory by default; `YCODE_APP_CONTAINER` keeps it in a host folder. CI on Windows and Linux needs the `flutter-path-provider.zip` fixture on the release tag. [Fixture source](../tests/fixtures/flutter_path_provider.dart) · [Regression test](../tests/flutter_path_provider.py) · [Swift runtime](../src/simulator_swift/mod.rs) · [App container](../src/simulator_container.rs)
- [x] Run `url_launcher` with external URLs. On arm64 macOS, the Flutter 3.32.8 fixture with `url_launcher` 6.3.2 and `url_launcher_ios` 6.3.4 checks an `https` URL, a `tel` URL, and an unregistered scheme, then opens an `https` URL with `LaunchMode.externalApplication`. It renders `https: true`, `tel: true`, `custom: false`, and `opened: true` at 390×844 and on the iPhone SE profile. Ycode models the reference simulator's Safari, Mail, Messages, and Phone: `canOpenURL:` is true for `http`, `https`, `mailto`, `tel`, `sms`, and the app's own `CFBundleURLTypes` schemes when `LSApplicationQueriesSchemes` lists the scheme. Opening such a URL reports success and prints `Guest opened URL: …`, which the preview toolbar also shows. `YCODE_OPEN_URLS=host` also opens `http` and `https` URLs in the host browser. The host Swift runtime adds `Bool`, `URL(string:)`, tuple and imported C type metadata, and `Dictionary` literals, up-casts, and `NSDictionary` bridging. CI on Windows and Linux needs the `flutter-url-launcher.zip` fixture on the release tag. [Fixture source](../tests/fixtures/flutter_url_launcher.dart) · [Regression test](../tests/flutter_url_launcher.py) · [URL handling](../src/simulator_urls.rs)
- [x] Run `shared_preferences` through its default `SharedPreferences` API with preferences that last across restarts. On arm64 macOS, the Flutter 3.32.8 fixture with `shared_preferences` 2.5.3 and `shared_preferences_foundation` 2.5.4 runs the plugin on the host Swift runtime, which adds `Dictionary` (native storage with `String` and `Int` hashing, literals, iteration, the subscript setter, `filter`, and `NSDictionary` bridging), tuples, `Bool`, `Double`, `Never`, `String` hashing and `hasPrefix`, and `NSNumber` casts. The fixture stores a string, an integer, a Boolean, a double, and a string list, removes a key, reloads the values, and renders them at 390×844 and on the iPhone SE profile. `NSUserDefaults` saves each domain to `Library/Preferences/<domain>.plist` in the app container, so with `YCODE_APP_CONTAINER` the fixture's launch count reaches 2 on its second run. CI on Windows and Linux needs the `flutter-shared-preferences.zip` fixture on the release tag. [Fixture source](../tests/fixtures/flutter_shared_preferences.dart) · [Regression test](../tests/flutter_shared_preferences.py) · [Swift Dictionary](../src/simulator_swift/hashed.rs) · [NSUserDefaults](../src/simulator_defaults.rs)
- [x] Read, write, list, and remove preferences through `SharedPreferencesAsync`. Its Flutter fixture checks the values and persisted launch count across two launches on arm64 macOS. [Async fixture](../tests/fixtures/flutter_shared_preferences_async.dart) · [Regression test](../tests/flutter_shared_preferences.py)
- [ ] Complete `SharedPreferencesAsync` allow-list filtering and clearing with `Set` and `Dictionary.Keys`. Expand app storage, keychain, and app group container support.
- [ ] Verify `url_launcher`'s in-app browser end to end, including its Swift weak delegate and session lifetime. Ycode can present `SFSafariViewController`, report its URL, and notify the delegate. Deliver the app's own URL schemes to its delegate and add universal links.
- [ ] Add privacy prompts and controls for grant, deny, revoke, and reset. Model app-visible permission states for camera, microphone, photos, contacts, location, calendars, and notifications.
- [ ] Simulate Core Location with fixed coordinates, waypoints, routes, and GPX inputs. Cover motion and sensor events exposed by the reference simulator.
- [ ] Deliver local notifications and injected APNs payloads, including background delivery and extension handling. Track APNs sandbox integration and entitlement dependencies.
- [ ] Provide photo and video import, media library fixtures, audio input and output, and camera or microphone scenarios supported by the reference simulator.
- [ ] Test guest networking, host services, offline transitions, latency, and packet loss. Add background tasks, scheduled fetch, and other simulator-supported OS services as app fixtures require them.
- [ ] Extend Darwin, system framework, Objective-C, and Swift coverage. The host Swift runtime covers the 86 Swift symbols `path_provider_foundation` imports: object allocation and reference counting, `swift_once`, `String`, interpolation, `Array`, hashing, dynamic casts, mangled type lookup, witness tables, `Error`, and Foundation bridging for `String`, `Array`, `Int`, `URL`, and `Data`. The last strong release runs the object's `deinit` and destroyer and frees its memory, which outstanding unowned references keep until they are released. Weak references read `nil` once the object deinits, and reading an unowned reference to a deallocated object stops the app. On arm64 macOS, a Flutter 3.32.8 fixture checks `deinit`, weak, and unowned references at launch and renders the result at 390×844 and on the iPhone SE profile. Array storage frees its buffer without destroying the elements. Weak and unowned references to Objective-C objects aren't zeroed when the object is released. The runtime can box Swift values as `__SwiftValue`. Broader casts to protocol existentials remain open. Verify real UIKit, SwiftUI, MAUI, Tauri, and Flutter apps with common plugins. [Lifetimes fixture](../tests/fixtures/flutter_swift_lifetimes.swift) · [Regression test](../tests/flutter_swift_lifetimes.py)
- [ ] Track guest architecture and iOS runtime versions, including older x86-64-only simulator bundles and ARM64 debug and release bundles built with multiple Flutter and Xcode toolchains.

[Apple's simulated location and APNs support](https://developer.apple.com/documentation/xcode-release-notes/xcode-14-release-notes) · [Apple's permissions and push simulation examples](https://developer.apple.com/videos/play/wwdc2020/10647/)

## Developer tooling and distribution

- [ ] Provide scriptable device and app lifecycle controls, launch arguments and environment, screenshot and video capture, media import, deep links, injected notifications and location, reset, and machine-readable status.
- [ ] Add guest logs, symbolicated crash reports, debugger attachment, and test automation for UI and service behavior. Surface runtime diagnostics in VS Code.
- [ ] Let VS Code choose a device, build or locate an app, launch and stop it, and attach hot reload or the debugger where the framework supports it.
- [ ] Produce simulator bundles from Flutter, .NET MAUI, and Tauri projects directly on Windows and Linux. Verify plugin builds and one-command build-and-preview for each framework.
- [ ] Finish the device build workflow for Flutter, .NET MAUI, and Tauri. Verify installable IPAs, signing and provisioning, and the distribution workflow for each framework.
- [ ] Verify the installed app and VS Code preview end to end on graphical x86-64 Windows and Linux desktops, including install, first launch, restart, real app interaction, upgrade, and uninstall.

[Apple's simulator command-line reference](https://developer.apple.com/documentation/xcode/xcode-command-line-tool-reference)
