# Testing Ycode

Unit tests run with `cargo test --release --locked`. The fixture tests below run real Flutter apps, built for the iOS simulator, in Ycode and check what they render. [run_fixtures.py](../tests/run_fixtures.py) runs them all; see [Development](development.md) for getting the fixture bundles. It also runs optimized builds of the fixtures with Objective-C plugins, as Release builds compile them: `tests/fixtures/build-fixtures.sh location-os location-os17` builds `location-os` (clang `-Os` and `swiftc -O` for iOS 15) and `location-os17` (the same for iOS 17, whose code calls the runtime's newer ARC entry points), and likewise for `sqflite`, `permission-handler`, `photos`, `device-info`, and `package-info`.

## The compatibility runtime

The [simulator feature checklist](simulator-features.md) tracks compatibility gaps and verified features.

The primary host targets are x86-64 Windows and Linux. Build Ycode for the host and the test executable for the ARM64 iOS simulator target. Ycode decodes the guest instructions in software, so an x86-64 host does not need an ARM CPU. The CI workflow builds and runs the ARM64 guest fixture tests on both x86-64 host targets. The CLI test generates an ARM64 Mach-O fixture in Rust, then runs it with the Ycode executable. The test requires neither Apple’s Simulator nor an iOS SDK.

Open **Open simulator demo** from the Ycode desktop app, or run `ycode preview`. The phone-sized window runs an embedded ARM64 Mach-O built for Ycode’s experimental UI import. Each click passes an event to the guest, which updates the counter and presents the result through the import. The host draws the widget. The demo needs neither Flutter nor Apple frameworks.

To run an iOS simulator `.app` bundle (such as `build/ios/iphonesimulator/Runner.app` from a Flutter project) in an interactive simulator window on Windows or Linux, click **Run iOS .app…** (or **Run Runner.app in simulator** inside an open project) in the Ycode desktop app, or run:

```sh
cargo run --release --locked -- preview /path/to/Runner.app
```

The simulator window streams rendered RGBA frames from Ycode's portable 2D software rasterizer and forwards mouse/pointer clicks and drags into the guest as `UITouch` and `UIEvent` sequences (`touchesBegan:withEvent:`, `touchesMoved:withEvent:`, `touchesEnded:withEvent:`, `touchesCancelled:withEvent:`), plus keyboard text, backspace, and return events into the active first responder (`insertText:` and `deleteBackward`).

`ycode simulate <app-bundle | mach-o>` runs the entry point of an ARM64 Mach-O built for the iOS simulator platform headlessly. Give it a simulator `.app` bundle, the executable inside one, or a standalone fixture. Add `--screenshot <png-path>` to save the final rendered frame as a PNG, or set `YCODE_SCREENSHOT_PPM=/path/to/frame.ppm` for PPM output. Set `YCODE_TAP="x,y"` to inject a tap after the first frame and capture the updated frame. Coordinates use the default device's 390×844 logical points. Ycode selects the ARM64 slice from universal executables. Guest addresses are separate from host pointers. It does not launch the Mach-O as a host process or load Apple frameworks.

```sh
cargo run --release --locked -- simulate /path/to/Runner.app
YCODE_TAP="346,800" cargo run --release --locked -- simulate /path/to/Runner.app --screenshot frame.png
cargo test --locked
```

### Flutter native plugins from source

This test exercises Ycode's package selection and registration as well as the plugins.
Build Ycode and its shell archives with `tools/build-flutter-shells.sh` on a Mac,
or install a Ycode package that includes the native plugin shells. Use Flutter
3.32.8 for the classic shell or Flutter 3.50.1 for the scene shell.

```sh
flutter create --platforms=android ycode_native_plugins_probe
cd ycode_native_plugins_probe
flutter pub add path_provider:2.1.5 path_provider_foundation:2.4.2 url_launcher:6.3.2 url_launcher_ios:6.3.4
cp /path/to/Ycode/tests/fixtures/flutter_native_plugins.dart lib/main.dart
YCODE_APP_LOG=1 ycode flutter run . --screenshot native-plugins.png
```

The launcher prints `classic-plugins shell` or `scene-plugins shell`, then
`YCODE_NATIVE_PLUGINS_OK` and a frame with “Native plugins passed”. The test
gets the Documents and Application Support paths, writes and reads a file,
checks that an unregistered URL scheme fails, and opens an HTTPS URL externally
and in Ycode's simulated in-app browser. Set `YCODE_APP_LOG` in your shell
before running Ycode on Windows.

`tests/flutter_shell_plugins.py` runs this for every plugin in the shells. For
each case it creates a project with `flutter create --platforms=android`, adds
the plugin at the shells' version, copies the fixture's probe
(`tests/fixtures/flutter_<name>.dart`) to `lib/main.dart`, writes the usage
descriptions the probe needs to `ios/Runner/Info.plist`, runs
`ycode flutter run . --screenshot`, and then runs the fixture's own test
(`tests/flutter_<name>.py`) on the assembled `build/ycode/Runner.app`, as on
the Xcode-built fixture. Two tests take an option for such apps:
`flutter_secure_storage.py --no-entitlements`, since the shells embed no
entitlements and the keychain's default access group is then the bundle
identifier, and `flutter_location.py --geolocator-only`, since the app has no
native Core Location probe. The `webview` and `webview-more` cases add
`webview_flutter` with the shell's `webview_flutter_wkwebview` (4.13.1 with
3.23.0 on Flutter 3.32.8, 4.14.1 with 3.27.2 on Flutter 3.50.1) and run the web
view fixtures' tests. The `counter` case checks that an app without
native plugins gets the plain shell, `native-plugins` is the test above, and
`combined` adds every plugin but `geolocator` (whose 14.0.2 can't be resolved
together with `connectivity_plus` 7.3.2) to one project and runs each probe in
it.

```sh
python3 tests/flutter_shell_plugins.py target/release/ycode
python3 tests/flutter_shell_plugins.py target/release/ycode --flutter ~/Developer/flutter-3.50/flutter/bin
python3 tests/flutter_shell_plugins.py target/release/ycode --only sqflite combined
```

Projects and frames go to `target/shell-plugins`. The first command uses the
`flutter` on PATH (3.32.8 here, the classic shells), the second Flutter 3.50.1
(the scene shells).

### Comparing rendering with Apple's Simulator

[compare_simulator.py](../tests/compare_simulator.py) measures how Ycode's frames differ from Apple's Simulator on a Mac with Xcode. It runs one `Runner.app` headless in Ycode and on a matching Apple simulator (Ycode's `iphone-16` profile on an "iPhone 16", `iphone-se` on an "iPhone SE (3rd generation)", `ipad-pro-11` on an "iPad Pro 11-inch (M4)", and so on), takes a screenshot of each at the device's pixel size, and writes them with a side-by-side image, a difference heat map, and `metrics.json`: the mean absolute difference, the share of pixels off by more than 16, an 8×8-window SSIM of the luma, and the mean colours, for the content, the status bar and home indicator strips, horizontal bands, and any `--region` or `--crop` (in points; crops are also saved zoomed). It creates its own simulator device, overrides its status bar to 9:41, sets the appearance and text size, and deletes the device afterwards unless `--keep-device` is given. It waits until Apple's screen stops changing (up to `--settle-timeout`; a blinking text cursor keeps it waiting that long). Apple's Simulator has no command-line taps, so input must happen at launch: `--env NAME=VALUE` reaches the app as `NAME` on both sides through `SIMCTL_CHILD_NAME`.

```sh
python3 -m venv target/compare-venv && target/compare-venv/bin/pip install pillow numpy
tests/fixtures/build-fixtures.sh gallery-compare
target/compare-venv/bin/python tests/compare_simulator.py \
  --app target/fixtures/gallery-compare/Runner.app --device iphone-16 --out target/compare/gallery \
  --crop card:0,590,140,60
target/compare-venv/bin/python tests/compare_simulator.py --app target/fixtures/gallery-compare/Runner.app \
  --device iphone-16 --out target/compare/gallery-dark-ax3 --appearance dark --content-size ax3
```

The `gallery-compare` fixture ([flutter_gallery_compare.dart](../tests/fixtures/flutter_gallery_compare.dart)) is a static Material screen: an app bar, text styles and a wrapped paragraph, buttons, a text field, selection controls, a slider, a card with a shadow, list tiles, chips, decoded images at several scales, a clipped image, gradients, icons, a floating action button and a navigation bar. `--env GALLERY_SCENE=dialog` opens an alert dialog at launch, `keyboard` focuses the text field, `bmp` decodes its images from BMP instead of PNG data, and `formats` from an animated GIF, an ICO and a lossless WebP; its app delegate ([flutter_gallery_compare.swift](../tests/fixtures/flutter_gallery_compare.swift)) passes the variable to Dart, whose `Platform.environment` is empty on iOS. Plain Ycode screenshots have no status bar or home indicator, so those strips are reported apart from the content; `--system-ui` adds Ycode's own, with its rounded screen corners and sensor housing, and masks Apple's corners black. Keep the screenshots out of the repository: they contain Apple's rendering.

The `text-compare` fixture ([flutter_text_compare.dart](../tests/fixtures/flutter_text_compare.dart), with the gallery's app delegate) draws black "Handgloves" rows on white, each in a box 1.5 times its size high, so that both sides put them at the same place. `GALLERY_SCENE` picks the rows: empty for 12–48 points at weights 400 and 700 in the theme's `CupertinoSystemText`, `display` for the same in `CupertinoSystemDisplay` (Material's display, headline, and `titleLarge` styles on iOS), `weights` for 100–900 at 17 and 34 points, `theme` for Material's text styles, and `opsz` for fixed optical sizes (which neither side honours: Flutter's system fonts keep their own); a `:alt` suffix draws "Wavy fox 27" instead. [text_compare_metrics.py](../tests/text_compare_metrics.py) reads the two screenshots and prints each row's ink width, height, and ink (the sum of darkness) with Ycode's as a ratio of Apple's:

```sh
tests/fixtures/build-fixtures.sh text-compare
target/compare-venv/bin/python tests/compare_simulator.py --app target/fixtures/text-compare/Runner.app \
  --device iphone-16 --out target/compare/text-display --env GALLERY_SCENE=display
target/compare-venv/bin/python tests/text_compare_metrics.py target/compare/text-display --scene display
```

The `system-ui` fixture ([flutter_system_ui.dart](../tests/fixtures/flutter_system_ui.dart), with the gallery's app delegate and `UIRequiresFullScreen` so that iPads rotate) checks the status bar, home indicator, and safe area. It fills the safe area with a tint and writes its size, padding, and view padding as rows of grey cells, as the device profile fixture does. `GALLERY_SCENE` takes comma-separated words: `light` or `dark` set the status bar style through an `AnnotatedRegion` (light or dark content), `hidden` hides the status bar with `SystemChrome.setEnabledSystemUIMode`, `bg=RRGGBB` sets the background, and `landscape` asks for landscape. `--system-ui` draws Ycode's status bar, and `--landscape` rotates Ycode after its first frame and measures the landscape strips; Apple's screenshot is turned to match. [status_bar_metrics.py](../tests/status_bar_metrics.py) finds each item in the two status bars (time, signal, Wi-Fi, battery, and an iPad's date and dots) and prints their boxes in points and Ycode's offsets from Apple's; `--ignore X0,X1` leaves out a span such as the Dynamic Island:

```sh
tests/fixtures/build-fixtures.sh system-ui
target/compare-venv/bin/python tests/compare_simulator.py --app target/fixtures/system-ui/Runner.app \
  --device ipad-pro-11 --out target/compare/system-ui-pad --system-ui --env GALLERY_SCENE=light,bg=203040
target/compare-venv/bin/python tests/status_bar_metrics.py --scale 2 --height 24 \
  target/compare/system-ui-pad/apple.png target/compare/system-ui-pad/ycode.png
```

Without Apple's Simulator, `python tests/flutter_system_ui.py /path/to/ycode /path/to/Runner.app frames` runs the fixture headless and checks Apple's measured safe areas with the status bar shown and hidden (iPhone SE, iPad Pro 11-inch, iPad 9th generation, in portrait and landscape) and that light and dark content draw the iPhone 16's time white or black.

Ycode's status bar shows what `YCODE_STATUS_BAR` sets, with `xcrun simctl status_bar override`'s flag names (`time=9:41,dataNetwork=wifi,wifiBars=3,cellularMode=active,cellularBars=4,batteryState=charged,batteryLevel=100`), the device's `status-bar` setting, or the MCP `set_status_bar` tool; without overrides it shows the host's time and the simulator's no-SIM dots, as Apple's does.

### Flutter counter compatibility test

The test uses the unmodified Flutter 3.32.8 counter template built in debug mode for the iOS simulator with Xcode 16.4. Prepare the bundle on a local Mac with that toolchain:

```sh
flutter create --platforms=ios ycode_flutter_fixture
cd ycode_flutter_fixture
flutter build ios --simulator --debug
```

Copy `build/ios/iphonesimulator/Runner.app` and remove any copied `libswift*.dylib` files from the copy's `Frameworks` directory. Keep the Flutter and app frameworks bundled with the template. On the host under test, use Python 3.9 or later:

```sh
python tests/flutter_counter.py /path/to/ycode /path/to/Runner.app frames
```

With Xcode 26 or later, which requires an iOS 15 deployment target, build outside folders that a file provider syncs, such as an iCloud Desktop, because code signing rejects the extended attributes those folders add. `flutter build ios --simulator` can fail to merge architectures, so generate the project and build the arm64 slice with `xcodebuild`:

```sh
flutter build ios --simulator --debug --config-only
xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO \
  IPHONEOS_DEPLOYMENT_TARGET=15.0
```

The deployment target on the command line also applies to plugin pods. The app is in `build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app`. Such builds link the app, its `Runner.debug.dylib`, and plugin frameworks with chained fixups (`LC_DYLD_CHAINED_FIXUPS` and `LC_DYLD_EXPORTS_TRIE`), which Ycode loads like classic dyld information, so no extra linker flags are needed.

On Windows, pass the path to `ycode.exe`. The test checks 1170×2532 screenshots in `frames` for the AppBar title and counter digit before and after a tap. It captures both PPM frames and saves the final frame as a PNG. The GitHub Actions workflow **Flutter simulator compatibility** runs the same test on x86-64 Linux and Windows. It takes a repository release tag whose `flutter-counter.zip` asset contains a top-level `Runner.app` directory prepared as above.

Use the same fixture to measure launch-to-first-frame time and the time from the first frame to the frame after a scripted tap. Build both executables in release mode with timing support, then run the comparison on the same host.

```sh
python3 tests/flutter_bench.py target/release/ycode /path/to/Runner.app --baseline /path/to/baseline/ycode
```

The script reports the median of three runs per executable. In GitHub Actions, set `benchmark_baseline` to a Git ref with timing support to build and compare both versions on each host. The workflow saves the measurements as `timings.txt` in each artifact.

To check linear, radial, and sweep gradients, build a second copy of the template with [flutter_gradients.dart](../tests/fixtures/flutter_gradients.dart) as its `lib/main.dart`. Run `python tests/flutter_gradients.py /path/to/ycode /path/to/Runner.app frames/gradients.ppm`. The GitHub Actions workflow can run this check when the same fixture release also contains `flutter-gradients.zip`.

For bitmap rendering, build a template copy using [flutter_bitmaps.dart](../tests/fixtures/flutter_bitmaps.dart) as its `lib/main.dart`. Run `python tests/flutter_bitmaps.py /path/to/ycode /path/to/Runner.app frames/bitmaps.ppm` to check a transformed raw image and a scaled PNG crop. The GitHub Actions workflow can run this check when the fixture release contains `flutter-bitmaps.zip`.

For nine-patches and texture atlases, use [flutter_slices.dart](../tests/fixtures/flutter_slices.dart) and run `python tests/flutter_slices.py /path/to/ycode /path/to/Runner.app frames/slices.ppm`. The CI fixture asset is `flutter-slices.zip`.

For touch scrolling, use [flutter_scroll.dart](../tests/fixtures/flutter_scroll.dart) and run `python tests/flutter_scroll.py /path/to/ycode /path/to/Runner.app frames`. The test sends a drag to a Flutter list and verifies its visible rows before and after. The CI fixture asset is `flutter-scroll.zip`. For a custom headless gesture, set `YCODE_DRAG="190,660;190,620;190,570;190,520"` with points in logical screen coordinates.

For keyboard text input, use [flutter_text.dart](../tests/fixtures/flutter_text.dart) and run `python tests/flutter_text.py /path/to/ycode /path/to/Runner.app frames`. The test taps the `TextField`, types `Ycode` via `YCODE_TEXT="Ycode"`, and verifies that the widget state updates. The CI fixture asset is `flutter-text.zip`.

For the on-screen keyboard, build the `soft-keyboard-v2` fixture (`tests/fixtures/build-fixtures.sh soft-keyboard-v2`, or `soft-keyboard-350` for the same app with Flutter 3.50.1 from `YCODE_FLUTTER_350`; the older `soft-keyboard` bundle lacks the block observers): [flutter_soft_keyboard.dart](../tests/fixtures/flutter_soft_keyboard.dart) with the native probe [flutter_soft_keyboard.m](../tests/fixtures/flutter_soft_keyboard.m) as its plugin registrant, which forwards UIKit's keyboard notifications and their userInfo to Dart, and also observes them with blocks (`addObserverForName:object:queue:usingBlock:`), removing one block observer from inside another. Run `python tests/flutter_soft_keyboard.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone` (or `iphone-se`). With `YCODE_SOFTWARE_KEYBOARD=on`, it focuses a field and checks `viewInsets.bottom` against the height measured in Apple's Simulator, the notifications, the Scaffold above the keyboard, and the keyboard's pixels; types with `YCODE_SOFT_KEYS`; submits with return and checks that the inset returns to 0; taps the number pad at the points `ycode keyboard-layout` prints; moves the focus to the number field and checks the two sets of Show notifications; checks the block observers' notifications; and checks dark mode and a connected hardware keyboard. `run_fixtures.py` runs it on both bundles (steps `soft_keyboard` and `soft_keyboard_350`). The same app measures Apple's Simulator: launch it with `SIMCTL_CHILD_SOFT_KEYBOARD_SCENE=focus` (or `plain`, `number`, `email`, `url`, with `,landscape`; add `late` to wait four seconds first, as Apple's Simulator starts a debug Flutter app slowly, and `switch` or `same` to move the focus two seconds later) and read the `YcodeSoftKeyboard` lines in the device log. iPads ignore a Flutter app's preferred orientations while it supports multitasking, so iPad landscape heights were measured with a UIKit probe whose Info.plist sets `UIRequiresFullScreen` and whose view controller supports only landscape; the same probe animated a view with the notification's duration and curve to read UIKit's keyboard spring.

For notifications the app posts itself, build the `app-notifications` fixture (`tests/fixtures/build-fixtures.sh app-notifications`): [flutter_app_notifications.dart](../tests/fixtures/flutter_app_notifications.dart) with the native probe [flutter_app_notifications.m](../tests/fixtures/flutter_app_notifications.m) as its plugin registrant and [flutter_app_notifications.swift](../tests/fixtures/flutter_app_notifications.swift) as its app delegate. The probe posts to selector and block observers through `NSNotificationCenter` and `NSNotificationQueue`, while the app launches and again from a method channel call, and logs what each observer heard and when each post returned; the Swift app delegate posts and observes with `NotificationCenter.default`. Run `python tests/flutter_app_notifications.py /path/to/ycode /path/to/Runner.app frames`, which compares the log, kept in the app container's NSUserDefaults, with iOS's order and checks the green result panel.

For live rotation, use [flutter_rotation.dart](../tests/fixtures/flutter_rotation.dart) as the main file in a Flutter 3.32.8 template. Run `python tests/flutter_rotation.py /path/to/ycode /path/to/Runner.app frames` to verify a portrait frame, landscape layout, and a tap on a control visible only in landscape. The CI fixture asset is `flutter-rotation.zip`.

For device profiles, build a template copy with [flutter_device_profile.dart](../tests/fixtures/flutter_device_profile.dart) as its `lib/main.dart` and the native probe [flutter_device_profile.m](../tests/fixtures/flutter_device_profile.m) as its plugin registrant. Build with `xcodebuild` so that Flutter keeps the custom registrant:

```sh
flutter create --platforms=ios ycode_device_profile_fixture
cd ycode_device_profile_fixture
cp /path/to/Ycode/tests/fixtures/flutter_device_profile.dart lib/main.dart
flutter build ios --simulator --debug --config-only
cp /path/to/Ycode/tests/fixtures/flutter_device_profile.m ios/Runner/GeneratedPluginRegistrant.m
xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO
```

Copy `build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app`, prepare it as for the counter, and zip it with `Runner.app` at the top level as `flutter-device-profile.zip`. Run `python tests/flutter_device_profile.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone-16-pro --landscape` for each profile. The app paints the safe area from `MediaQuery.padding` as a green box and encodes its size, pixel ratio, padding, view padding, and the native traits as rows of grey cells. The test checks the frame size, the box's edges, and every row in portrait and, with `--landscape`, after rotating. The native rows are the trait collection's and `UIDevice`'s idiom, the size classes, `UIDevice.model` and `name`, the `uname` and `hw.machine` values, `SIMULATOR_MODEL_IDENTIFIER`, `SIMULATOR_DEVICE_NAME`, the `UIApplication` status bar height, and the `UIWindowScene.statusBarManager` frame height, hidden state, and style.

For device settings, build a template copy with [flutter_traits.dart](../tests/fixtures/flutter_traits.dart) as its `lib/main.dart` and the native probe [flutter_traits.m](../tests/fixtures/flutter_traits.m) as its plugin registrant, the same way as the device profile fixture. Build outside an iCloud-synced folder such as `~/Desktop`, whose file attributes break code signing. Xcode 26 and later require iOS 15:

```sh
flutter create --platforms=ios ycode_traits_fixture
cd ycode_traits_fixture
cp /path/to/Ycode/tests/fixtures/flutter_traits.dart lib/main.dart
flutter build ios --simulator --debug --config-only
cp /path/to/Ycode/tests/fixtures/flutter_traits.m ios/Runner/GeneratedPluginRegistrant.m
xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO \
  IPHONEOS_DEPLOYMENT_TARGET=15.0
```

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-traits.zip`. Run `python tests/flutter_traits.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone`. The app encodes, as rows of grey cells, Flutter's platform brightness, text scale, bold text, reduce motion, high contrast, 24-hour clock, and disable animations flags, its locales, `Platform.localeName`, and `DateTime` time zone names and offsets now and in January, and the native trait collection, `UIApplication` content size category, `UIAccessibility` flags, `NSLocale`, `NSTimeZone`, preferred languages, and counts of the change notifications the app received. The test checks the default settings, a configured launch (dark, XXL text, bold text, reduce motion, increased contrast, French in France, and Paris time), and a live change after the first frame with `YCODE_SETTINGS_AFTER_FIRST_FRAME`.

For platform views, `tests/fixtures/build-fixtures.sh platform-views` builds a template copy with [flutter_platform_views.dart](../tests/fixtures/flutter_platform_views.dart) as its `lib/main.dart` and [flutter_platform_views.m](../tests/fixtures/flutter_platform_views.m), which registers a native view factory for `UiKitView`, as its plugin registrant, the same way as the device profile fixture. Run `python tests/flutter_platform_views.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone`. The test checks that the native view, its subview, and its rounded corner show where Flutter laid the `UiKitView` out, that a Flutter square drawn over it composes on top, and that a tap on the view reaches its `touchesEnded:withEvent:` (the view turns orange) and Dart (the tap count changes). Set `YCODE_TRACE_PLATFORM_VIEWS=1` to log the view hierarchy each time Ycode composes a platform view frame, and `YCODE_TRACE_MESSAGES=<text>` to log the Objective-C messages whose selector contains the text.

For animated images, `tests/fixtures/build-fixtures.sh animated-images` builds [flutter_animated_images.dart](../tests/fixtures/flutter_animated_images.dart) with the gallery's app delegate. It shows a GIF, a WebP, and an APNG that play once and a GIF clock that loops, all written by [make_animated_images.py](../tests/fixtures/make_animated_images.py) frame by frame so that each frame keeps its rectangle, disposal, and blending (rerun it to change them; it needs Pillow for the WebP frames). Run `python tests/flutter_animated_images.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone`. `YCODE_SCREENSHOT_EACH_FRAME_DIR` makes Ycode save every frame as `frame-<n>.ppm`. The test checks that each image reports every frame once, at its duration (the app logs `ANIM <name> frame <n> at <ms>`), that the clock's colours come in order, that the intermediate frames show the blended colours, and that the last frame shows what each image's disposal and blending leave. Apple's Simulator shows the same final frames.

For web views, `tests/fixtures/build-fixtures.sh webview` builds a template copy with [flutter_webview.dart](../tests/fixtures/flutter_webview.dart) as its `lib/main.dart` and `webview_flutter` 4.13.1, `webview_flutter_wkwebview` 3.23.0, and `webview_flutter_platform_interface` 2.14.0. Run `python tests/flutter_webview.py /path/to/ycode /path/to/Runner.app frames --device-profile iphone`. It needs the host's web engine (see [the user manual](user-manual.md#web-views)). The test taps the page's "Send" button, which posts a message to Dart and starts a navigation the app's delegate blocks, then the Flutter "Run JS" button, whose JavaScript turns the page blue and whose result Dart reads back; it checks the app's printed state and the page's pixels in the final frame. It runs with `YCODE_END_WHEN_IDLE=1`, which ends a headless run at its last frame once the app is idle and its input is done. Set `YCODE_TRACE_WEBVIEW=1` to log the commands Ycode sends the host's web engine and the events it reports, and `YCODE_WEBVIEW=off` to run as on a host without one.

For the `path_provider` plugin, build a template copy with [flutter_path_provider.dart](../tests/fixtures/flutter_path_provider.dart) as its `lib/main.dart` and pinned plugin versions:

```sh
flutter create --platforms=ios ycode_path_provider_fixture
cd ycode_path_provider_fixture
cp /path/to/Ycode/tests/fixtures/flutter_path_provider.dart lib/main.dart
flutter pub add path_provider:2.1.5 path_provider_foundation:2.4.1
flutter build ios --simulator --debug
```

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-path-provider.zip`. Run `python tests/flutter_path_provider.py /path/to/ycode /path/to/Runner.app frames`. The app writes a file to its Documents directory, reads it back, and shows the result with the Documents and Cache paths. The test checks the AppBar title and requires at least three result lines, with a short first line for `Read/write OK`, rather than the single `Loading` line. It captures frame 1 by default, where the result already shows. If the result arrives in a later frame, pass `--target-frames N`. The CI fixture asset is `flutter-path-provider.zip`.

For Swift object lifetimes, build a template copy with [flutter_swift_lifetimes.dart](../tests/fixtures/flutter_swift_lifetimes.dart) as its `lib/main.dart` and [flutter_swift_lifetimes.swift](../tests/fixtures/flutter_swift_lifetimes.swift) as its `ios/Runner/AppDelegate.swift`:

```sh
flutter create --platforms=ios ycode_swift_lifetimes_fixture
cd ycode_swift_lifetimes_fixture
cp /path/to/Ycode/tests/fixtures/flutter_swift_lifetimes.dart lib/main.dart
cp /path/to/Ycode/tests/fixtures/flutter_swift_lifetimes.swift ios/Runner/AppDelegate.swift
flutter build ios --simulator --debug
```

Prepare `Runner.app` as for the counter. Run `python tests/flutter_swift_lifetimes.py /path/to/ycode /path/to/Runner.app frames`. During launch, the app delegate drops the last strong reference to an object that holds a child object. It then checks that both `deinit`s ran and that a weak local and a weak property read `nil`, and sends the result to Dart over a `FlutterMethodChannel`. The test requires the green `Swift lifetimes OK` panel; a failure shows a red panel with the reason.

For platform channels, create two local plugins, an Objective-C one from [flutter_channels_objc_plugin.m](../tests/fixtures/flutter_channels_objc_plugin.m) and a Swift one from [flutter_channels_swift_plugin.swift](../tests/fixtures/flutter_channels_swift_plugin.swift). Then build an app that depends on both plugins, with [flutter_channels.dart](../tests/fixtures/flutter_channels.dart) as its `lib/main.dart` and [flutter_channels.swift](../tests/fixtures/flutter_channels.swift) as its `ios/Runner/AppDelegate.swift`. Build outside folders that a file provider syncs, such as an iCloud Desktop, because code signing rejects the extended attributes those folders add:

```sh
flutter create --template=plugin --platforms=ios -i objc ycode_objc_probe
cp /path/to/Ycode/tests/fixtures/flutter_channels_objc_plugin.m ycode_objc_probe/ios/Classes/YcodeObjcProbePlugin.m
flutter create --template=plugin --platforms=ios ycode_swift_probe
cp /path/to/Ycode/tests/fixtures/flutter_channels_swift_plugin.swift ycode_swift_probe/ios/Classes/YcodeSwiftProbePlugin.swift
flutter create --platforms=ios ycode_channels_fixture
cd ycode_channels_fixture
flutter pub add 'ycode_objc_probe:{"path":"../ycode_objc_probe"}' 'ycode_swift_probe:{"path":"../ycode_swift_probe"}'
cp /path/to/Ycode/tests/fixtures/flutter_channels.dart lib/main.dart
cp /path/to/Ycode/tests/fixtures/flutter_channels.swift ios/Runner/AppDelegate.swift
flutter build ios --simulator --debug
```

Xcode 27 rejects the template's iOS 12 deployment target. With Xcode 27, run `flutter build ios --simulator --debug --config-only` and build with `xcodebuild`, `ARCHS=arm64`, and `IPHONEOS_DEPLOYMENT_TARGET=15.0` as described for the counter.

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-channels.zip`. Run `python tests/flutter_channels.py /path/to/ycode /path/to/Runner.app frames`. `GeneratedPluginRegistrant` registers both plugins. The app delegate streams three events from a block-based `Timer`, reports an error from `DispatchQueue.main.asyncAfter`, and counts up on the main queue until Dart cancels the stream. It also calls into Dart with `invokeMethod` and checks the reply, keeps its stream handlers as `NSObject & FlutterStreamHandler` values, and runs dispatch work off the main thread on global, concurrent, and serial queues with a barrier, a semaphore, `sync` calls, and a group. It casts values to a Swift protocol and to class-bound compositions with it, and times out semaphore waits, waits on a group, and runs `concurrentPerform` and a `DispatchWorkItem`. Further probes cast with a conditional conformance, `Error`, `CustomStringConvertible`, `any Hashable`, and `AnyHashable`, and use inactive, suspended, and targeted queues, work item notifications and cancellation, and a timer source. The Objective-C plugin streams two events from an `NSTimer` and reports what constant `@[…]`, `@{…}`, and `@(n)` literals hold, which clang emits as static `NSConstantArray`, `NSConstantDictionary`, and `NSConstant*Number` objects. Dart listens to every stream and calls both plugins. When every result matches, it shows a green `Channels OK` panel; otherwise it shows a red panel with the mismatched keys and prints each mismatched result, which `YCODE_TRACE_FLUTTER=1` shows. The test checks that the first frame still shows the grey waiting panel, so later frames must come from the native events. It captures frame 20; the result shows by about frame 8, and Dart keeps redrawing a heartbeat after it.

For the `url_launcher` plugin, build a template copy with [flutter_url_launcher.dart](../tests/fixtures/flutter_url_launcher.dart) as its `lib/main.dart`, pinned plugin versions, and the `https` and `tel` schemes declared for querying:

```sh
flutter create --platforms=ios ycode_url_launcher_fixture
cd ycode_url_launcher_fixture
cp /path/to/Ycode/tests/fixtures/flutter_url_launcher.dart lib/main.dart
flutter pub add url_launcher:6.3.2 url_launcher_ios:6.3.4
/usr/libexec/PlistBuddy -c "Add :LSApplicationQueriesSchemes array" \
  -c "Add :LSApplicationQueriesSchemes:0 string https" \
  -c "Add :LSApplicationQueriesSchemes:1 string tel" ios/Runner/Info.plist
flutter build ios --simulator --debug
```

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-url-launcher.zip`. Run `python tests/flutter_url_launcher.py /path/to/ycode /path/to/Runner.app frames`. The app asks whether it can open an `https` URL, a `tel` URL, and a URL with an unregistered scheme, then opens `https://example.com/ycode`. It shows `https: true`, `tel: true`, `custom: false`, and `opened: true`. The test checks the AppBar title, the four result lines and their relative widths, and the `Guest opened URL: https://example.com/ycode` line that Ycode prints. The CI fixture asset is `flutter-url-launcher.zip`.

For `url_launcher`'s in-app browser, build another template copy with [flutter_url_launcher_inapp.dart](../tests/fixtures/flutter_url_launcher_inapp.dart) as its `lib/main.dart`:

```sh
flutter create --platforms=ios ycode_url_launcher_inapp_fixture
cd ycode_url_launcher_inapp_fixture
cp /path/to/Ycode/tests/fixtures/flutter_url_launcher_inapp.dart lib/main.dart
flutter pub add url_launcher:6.3.2 url_launcher_ios:6.3.4
/usr/libexec/PlistBuddy -c "Add :LSApplicationQueriesSchemes array" \
  -c "Add :LSApplicationQueriesSchemes:0 string https" ios/Runner/Info.plist
flutter build ios --simulator --debug
```

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-url-launcher-inapp.zip`. Run `python tests/flutter_url_launcher_inapp.py /path/to/ycode /path/to/Runner.app frames`, then again with `--user-closes`. The app opens `https://example.com/in-app` in `SFSafariViewController`, closes it with `closeInAppWebView()`, and opens `https://example.com/in-app-2`. By default both pages load, and the app shows `in-app: true`, `closed`, and `again: true`. With `--user-closes`, Ycode runs with `YCODE_IN_APP_BROWSER=close`, so the simulated user closes each browser before its page loads and both lines end in `false`. The test checks the AppBar title, the three result lines and their widths, and the `Guest opened URL in app`, `User closed in-app browser`, and `Guest closed in-app browser` lines that Ycode prints. The CI fixture asset is `flutter-url-launcher-inapp.zip`.

For URL schemes, universal links, and view controller presentation, build a template copy with [flutter_deep_links.dart](../tests/fixtures/flutter_deep_links.dart) as its `lib/main.dart`, [flutter_deep_links.swift](../tests/fixtures/flutter_deep_links.swift) as its `ios/Runner/AppDelegate.swift`, and the native probe [flutter_deep_links.m](../tests/fixtures/flutter_deep_links.m) as its plugin registrant. The app declares the `ycode-deep-links` scheme and claims `links.ycode.example` for universal links. Build outside folders that a file provider syncs, with `xcodebuild` so that Flutter keeps the custom registrant. Xcode 26 and later need an iOS 15 deployment target:

```sh
flutter create --platforms=ios ycode_deep_links_fixture
cd ycode_deep_links_fixture
cp /path/to/Ycode/tests/fixtures/flutter_deep_links.dart lib/main.dart
cp /path/to/Ycode/tests/fixtures/flutter_deep_links.swift ios/Runner/AppDelegate.swift
/usr/libexec/PlistBuddy -c "Add :CFBundleURLTypes array" -c "Add :CFBundleURLTypes:0 dict" \
  -c "Add :CFBundleURLTypes:0:CFBundleURLSchemes array" \
  -c "Add :CFBundleURLTypes:0:CFBundleURLSchemes:0 string ycode-deep-links" \
  -c "Add :LSApplicationQueriesSchemes array" \
  -c "Add :LSApplicationQueriesSchemes:0 string ycode-deep-links" ios/Runner/Info.plist
/usr/libexec/PlistBuddy -c "Add :com.apple.developer.associated-domains array" \
  -c "Add :com.apple.developer.associated-domains:0 string applinks:links.ycode.example" \
  ios/Runner/Runner.entitlements
flutter build ios --simulator --debug --config-only
cp /path/to/Ycode/tests/fixtures/flutter_deep_links.m ios/Runner/GeneratedPluginRegistrant.m
xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
  CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=-
```

Copy `build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app`, prepare it as for the counter, and zip it with `Runner.app` at the top level as `flutter-deep-links.zip`. Run `python tests/flutter_deep_links.py /path/to/ycode /path/to/Runner.app frames`. The Objective-C app delegate registers the probe, which receives the launch options, `application:openURL:options:`, and `application:continueUserActivity:restorationHandler:` through `FlutterAppDelegate`, as plugins do. The test runs the app twice. The first run launches it with `--launch-url ycode-deep-links://launch/1`, then opens `ycode-deep-links://mid/2` and the universal link `https://links.ycode.example/universal/3` with `--open-url`. The second run launches it with the universal link `https://links.ycode.example/universal/launch` through `YCODE_LAUNCH_URL`. Each time the app also checks and opens its own scheme, tries to open its own universal link with `UIApplicationOpenURLOptionUniversalLinksOnly`, and presents two stacked view controllers, checking `presentedViewController` and `presentingViewController` as it dismisses them in three ways. Dart collects the probe's events and the links Flutter's router pushes, and shows a green `Deep links OK` panel when every expected event arrived, red for an unexpected one, and grey while waiting. The test checks the panel and the link lines that Ycode prints. The CI fixture asset is `flutter-deep-links.zip`.

For privacy permissions and notifications, build a template copy with [flutter_permissions.dart](../tests/fixtures/flutter_permissions.dart) as its `lib/main.dart`, [flutter_permissions.swift](../tests/fixtures/flutter_permissions.swift) as its `ios/Runner/AppDelegate.swift`, and the native probe [flutter_permissions.m](../tests/fixtures/flutter_permissions.m) as its plugin registrant. The Info.plist describes every permission the probe asks for except reminders, and the entitlements grant `aps-environment` for remote notifications. Build it like the deep links fixture:

```sh
flutter create --platforms=ios --project-name ycode_permissions_fixture app
cd app
cp /path/to/Ycode/tests/fixtures/flutter_permissions.dart lib/main.dart
cp /path/to/Ycode/tests/fixtures/flutter_permissions.swift ios/Runner/AppDelegate.swift
/usr/libexec/PlistBuddy \
  -c "Add :NSCameraUsageDescription string 'Ycode checks camera access.'" \
  -c "Add :NSMicrophoneUsageDescription string 'Ycode checks microphone access.'" \
  -c "Add :NSPhotoLibraryUsageDescription string 'Ycode checks photo library access.'" \
  -c "Add :NSLocationWhenInUseUsageDescription string 'Ycode checks location access.'" \
  -c "Add :NSContactsUsageDescription string 'Ycode checks contacts access.'" \
  -c "Add :NSCalendarsUsageDescription string 'Ycode checks calendar access.'" \
  -c "Add :NSCalendarsFullAccessUsageDescription string 'Ycode checks calendar access.'" \
  -c "Add :UIBackgroundModes array" \
  -c "Add :UIBackgroundModes:0 string remote-notification" \
  ios/Runner/Info.plist
/usr/libexec/PlistBuddy -c "Add :aps-environment string development" ios/Runner/Runner.entitlements
flutter build ios --simulator --debug --config-only
cp /path/to/Ycode/tests/fixtures/flutter_permissions.m ios/Runner/GeneratedPluginRegistrant.m
xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
  CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=-
```

Copy `build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app`, prepare it as for the counter, and zip it with `Runner.app` at the top level as `flutter-permissions.zip`. The app delegate doesn't implement `application:didReceiveRemoteNotification:fetchCompletionHandler:`, so a background push reaches the probe only through `FlutterAppDelegate`'s forwarding to plugins registered as application delegates, which compares selector pointers across images. Earlier builds of the fixture passed the push on in the app delegate and linked with `-Wl,-no_fixup_chains`. Run `python tests/flutter_permissions.py /path/to/ycode /path/to/Runner.app frames`. After the first frame, the probe asks for each permission in turn from the previous one's completion handler or, for location, delegate callback, schedules a notification for one second later and another for an hour later, removes the second, and registers for remote notifications. Its delegate presents the notification as a banner with its badge, and reports the delivered notifications and a tapped notification's response. Dart draws each report as a row of grey cells. The test runs the app five times: the simulated user allows everything and taps the notification; a second launch with the same `YCODE_APP_CONTAINER` and `YCODE_PERMISSIONS=default=deny` still sees the stored answers, asks nothing, and receives an APNs payload through `--push`; a fresh container with `default=deny` sees every request denied and scheduling fail with `UNErrorDomain` code 1; `--privacy "reset all"` makes the app ask again; and a tap asks for reminders, which stops the app with iOS's missing usage description message. The CI fixture asset is `flutter-permissions.zip`.

For the `shared_preferences` plugin, build a template copy with [flutter_shared_preferences.dart](../tests/fixtures/flutter_shared_preferences.dart) as its `lib/main.dart` and pinned plugin versions:

```sh
flutter create --platforms=ios ycode_shared_preferences_fixture
cd ycode_shared_preferences_fixture
cp /path/to/Ycode/tests/fixtures/flutter_shared_preferences.dart lib/main.dart
flutter pub add shared_preferences:2.5.3 shared_preferences_foundation:2.5.4
flutter build ios --simulator --debug
```

Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-shared-preferences.zip`. Run `python tests/flutter_shared_preferences.py /path/to/ycode /path/to/Runner.app frames`. After its first Flutter frame callback, the app stores a string, an integer, a Boolean, a double, and a string list, removes another key, reloads every value from `NSUserDefaults`, and shows them with a launch count. The test launches the app twice with `YCODE_APP_CONTAINER` set to a fresh folder in `frames`. Each time it checks the AppBar title and four result lines. The completed result can appear in either of the first two captured frames. It then reads the saved `Library/Preferences/<bundle id>.plist`, whose launch count must be 1, then 2. The CI fixture asset is `flutter-shared-preferences.zip`.

For `SharedPreferencesAsync`, use [flutter_shared_preferences_async.dart](../tests/fixtures/flutter_shared_preferences_async.dart) with the same pinned plugin versions. Add `--async-preferences` to the test command to check persistence, key listing, allow-list filtering, and both selective and full clearing. The CI fixture asset is `flutter-shared-preferences-keys.zip`.

For the `flutter_secure_storage` plugin, build a template copy with [flutter_secure_storage.dart](../tests/fixtures/flutter_secure_storage.dart) as its `lib/main.dart` and pinned plugin versions:

```sh
flutter create --platforms=ios ycode_secure_storage_fixture
cd ycode_secure_storage_fixture
cp /path/to/Ycode/tests/fixtures/flutter_secure_storage.dart lib/main.dart
flutter pub add flutter_secure_storage:10.3.4 flutter_secure_storage_darwin:0.3.2
flutter build ios --simulator --debug
```

Simulator builds need no keychain-sharing entitlement: Xcode embeds `application-identifier` (`FAKETEAMID.<bundle id>`), which becomes the app's default keychain access group. When building with `xcodebuild`, keep ad-hoc signing (`CODE_SIGN_IDENTITY=-`) rather than `CODE_SIGNING_ALLOWED=NO`, which leaves out the entitlements; the fixture then sees the bare bundle identifier as its access group and reports a mismatch. Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-secure-storage.zip`. Run `python tests/flutter_secure_storage.py /path/to/ycode /path/to/Runner.app frames`. The app reads and increments a launch counter kept in the keychain, writes several keys, overwrites one, deletes another, and writes to a second keychain service with a different accessibility. It then checks `readAll`, `containsKey`, and `read`, clears the second service with `deleteAll`, and shows four result lines. The test launches the app twice with a fresh `YCODE_APP_CONTAINER`, checks the AppBar title and the result lines, and reads the saved `.ycode/keychain.plist`, whose launch counter must be 1, then 2. The CI fixture asset is `flutter-secure-storage.zip`.

For networking, build a template copy with [flutter_network.dart](../tests/fixtures/flutter_network.dart) as its `lib/main.dart`, add `http` 1.4.0 with `flutter pub add http:1.4.0`, and set `NSAppTransportSecurity` › `NSAllowsLocalNetworking` in `ios/Runner/Info.plist`. Run `flutter build ios --simulator --debug --config-only`, copy [flutter_network.m](../tests/fixtures/flutter_network.m) over `ios/Runner/GeneratedPluginRegistrant.m`, and build with `xcodebuild` and ad-hoc signing as for the counter; `tests/fixtures/build-fixtures.sh network` does all of this. Prepare `Runner.app` as for the counter and zip it with `Runner.app` at the top level as `flutter-network.zip`. Run `python tests/flutter_network.py /path/to/ycode /path/to/Runner.app frames`. The test starts an HTTP server and an HTTPS server on `127.0.0.1` with the test certificate in [tests/fixtures/network](../tests/fixtures/network), whose CA has no private key in the repository, and passes their ports to the app as `SIMCTL_CHILD_` environment variables. The app looks up `localhost`, makes a GET and a POST with `package:http`, fetches the CA and trusts it in a Dart `SecurityContext` for an HTTPS request, makes another HTTPS request that `badCertificateCallback` accepts, and makes a GET and a POST with `NSURLSession` through its native probe. It draws each result as a row of grey cells. The test runs the app online and with `YCODE_NETWORK=off`, where it also checks that `example.com` doesn't resolve, that `192.0.2.1` is unreachable, and that `NSURLSession` reports `NSURLErrorNotConnectedToInternet`. With `--external` or `YCODE_TEST_EXTERNAL_NETWORK=1`, the online run also fetches `https://example.com` with `package:http` and `NSURLSession`. The CI fixture asset is `flutter-network.zip`.

Ycode resolves calls through Mach-O import stubs and function-pointer imports, supplies a guest-only stack guard, and implements bounded guest memory copies, a bounded guest heap (`malloc`/`calloc`/`realloc`/`free`/`posix_memalign`), bundle-confined POSIX VFS/pipes, TCP sockets backed by host sockets with `kqueue` readiness and DNS through the host resolver (see [Network](user-manual.md#network)), virtual `/dev/urandom` and `/dev/null`, and page-granular `mmap`/`munmap`/`mprotect` (including `PROT_EXEC` JIT code pages), a portable Darwin C `_DefaultRuneLocale` table, `<math.h>` intrinsics, in-place guest `qsort`, cooperative multi-threaded `pthread` scheduling with per-thread stacks, TLS (`__tlv_bootstrap`), mutexes, condition variables, semaphores, and per-thread `CFRunLoop`/`CFRunLoopTimer` task wakeups, `dispatch_once`/`dispatch_once_f`, a guest-only environment with a virtual home directory, and logging handles. Reaching any other imported symbol reports its name. The runtime can look up regular symbols exported by the loaded executable through `dlsym` and preloads bundle-local `@rpath` dependencies for both executables and dynamically loaded libraries into guest memory. The loader applies legacy pointer rebases, identifies regular bindings by symbol name, resolves imported Objective-C superclasses against requested library exports, and executes Mach-O `__mod_init_func` C++ static initializers. Ycode indexes Objective-C classes and metaclasses declared by loaded images, runs `.cxx_construct` on allocated guest Objective-C++ objects, and provides guest-only Swift command-line arguments. A stock Flutter `.app` bundle reaches `UIApplicationMain`, runs all 363 `Flutter.framework` static initializers, initializes `AppDelegate`, `FlutterAppDelegate`, and `FlutterPluginAppLifeCycleDelegate`, completes `application:didFinishLaunchingWithOptions:` returning `YES`, parses its compiled `Main.storyboardc` (`NIBArchive`), instantiates `FlutterViewController` (`initWithCoder:` and `awakeFromNib`), configures `FlutterDartProject` from `App.framework` and `Flutter.framework`, initializes `FlutterEngine` and `FlutterView`, spawns Flutter's `ui`/`raster`/`io` threads via `flutter::ThreadHost`, initializes the Dart VM (snapshot deserialization, ARM64 JIT stub compilation, and VM isolate creation), creates a software-captured noop GPU surface on `io.flutter.1.raster`, drives `CADisplayLink` frame callbacks, shapes and lays out text via CoreText-compatible font descriptors and OpenType table/glyph/metric queries (including bundled fonts such as `MaterialIcons-Regular.otf`), intercepts `flutter::SurfaceFrame::Submit` to dispatch Flutter `DisplayList`, `DlPath`, and `TextFrame` operations into Ycode's portable software rasterizer, and delivers interactive `UITouch`/`UIEvent` taps to `FlutterViewController` to update application state and re-render frames. Ycode's existing Flutter and Tauri IPA build commands target devices and produce a different artifact.
