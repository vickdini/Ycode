# Ycode User Manual

Ycode runs iOS simulator builds of apps on Windows, Linux, and macOS without Xcode. With it you can develop a Flutter app for iOS on any of them: run it with hot reload and the debugger, from the command line or VS Code, let an AI agent use it, and build the signed package for the App Store. Ycode is an early preview; [simulator-features.md](simulator-features.md) lists what works and what doesn't yet.

## Get Ycode

Download the package for your system from [Ycode releases](https://github.com/vickdini/Ycode/releases).

- On Windows, run `Ycode-Setup-x64.exe`. It's the only thing to download: the installer adds **Ycode** and **Ycode Simulator Demo** to the Start menu and brings everything `ycode flutter run` needs to run a Flutter app without a Mac (see [Develop a Flutter App on Windows](#develop-a-flutter-app-on-windows)):
  - If Flutter isn't installed (on PATH, in `FLUTTER_ROOT`, or in a usual folder such as `C:\src\flutter`), it offers **Download and install Flutter**, checked by default. A console window shows the download (about 1 GB) and extraction into `%LOCALAPPDATA%\Ycode\flutter`, and the installer adds its `bin` folder to your user PATH.
  - Flutter needs Git. If Git is missing, it offers to install it with `winget install --id Git.Git`, which may ask for administrator approval. Without winget, it tells you to install Git from git-scm.com.
  - If it finds Visual Studio Code, it offers to install the Ycode extension and Flutter's Flutter and Dart extensions.
  - It adds Ycode to Flutter's devices (`ycode flutter setup-device`), so `flutter run -d ycode` and the Flutter extension's device list can run the app with hot reload and the debugger (see [Hot reload and debugging](#hot-reload-and-debugging)).

  Open a new terminal or restart VS Code afterwards, so they see the new PATH.
- On Ubuntu or Debian, install `ycode-linux-x64.deb` with your package installer or run `sudo apt install ./ycode-linux-x64.deb`. Open **Ycode** from the applications menu. Without Flutter, run `ycode flutter install` to download the current stable Flutter into `~/.local/share/ycode/flutter`.
- On other Linux distributions, download `ycode-linux-x64.tar.gz`, extract it with `tar -xzf ycode-linux-x64.tar.gz`, then run `./ycode` from a graphical session.
- On a Mac (Apple silicon or Intel, no Xcode needed), download `ycode-macos.tar.gz` with `curl -LO https://github.com/vickdini/Ycode/releases/latest/download/ycode-macos.tar.gz` and extract it where you keep tools, for example `mkdir -p ~/.local && tar -xzf ycode-macos.tar.gz -C ~/.local`, which puts `ycode` in `~/.local/bin` and its launcher shells and VS Code extension in `~/.local/share/ycode`. Keep the two folders side by side. Then run `ycode flutter setup-device` and, for VS Code, `code --install-extension ~/.local/share/ycode/ycode.vsix`. The binary has an ad-hoc signature, not a notarized one: a copy downloaded with a browser is quarantined and macOS refuses to open it, so use `curl`, or remove the quarantine with `xattr -d com.apple.quarantine ~/.local/bin/ycode`. Each release also carries a Homebrew formula, `ycode.rb`, and its bottle.

The [Build Ycode runs](https://github.com/vickdini/Ycode/actions/workflows/build.yml) also provide portable builds for individual commits.

## Run an iOS Simulator App

1. Start Ycode and choose **Run iOS .app…**.
2. Select the complete simulator bundle, such as `Runner.app`. Keep its frameworks and assets inside the bundle.
3. Wait for the first frame, then click inside the simulator to send a touch. With the stock Flutter counter, click **+** to change the counter from `0` to `1`.

Ycode runs debug simulator builds from Flutter 3.32.8 and Flutter 3.50.1, whether built by Xcode or by xcross. Flutter 3.50's engine only renders with Metal, so Ycode gives it a Metal device without a GPU and draws each frame from Flutter's display lists, as it does for older versions. Plugins that xcross links into `FlutterPluginsGenerated.framework` and Swift Package Manager plugins that Xcode links into the app both work.

The window shows the app inside a drawing of the device, with its rounded screen corners, side buttons, and Dynamic Island, notch, or Home button. Ycode draws these shapes itself; they approximate the real devices. Only the screen takes touches, so clicks on the bezel do nothing. The window title shows the device, iOS version, and app, such as `iPhone 16 Pro — iOS 18.5 — Runner.app`. The bar below it has these buttons:

- ⏺ records the screen to a video; it turns into a red ⏹ that stops the recording. See [Record the screen](#record-the-screen).
- 📷 saves the current app screen as a full-resolution PNG.
- 🏠 is Home. It sends the app to the background and shows the home screen; see [Home screen, lock, and the app lifecycle](#home-screen-lock-and-the-app-lifecycle).
- ↺ and ↻ rotate the device left to landscape and right back to portrait.
- 🔍 opens the view menu: **Show device bezel** switches between the device and the screen alone, **Show status bar** draws the system status bar and home indicator, and the scale modes size the device. **Physical size** shows the device at about its real size, **Point accurate** shows one device point per window point, **Pixel accurate** shows one device pixel per display pixel, and **Fit to window** fits the device in the window. **Zoom in** and **Zoom out** change the size in steps. The window resizes to fit the device when you change the device, rotate, or change the scale. Physical size assumes 96 window points per inch on Windows and Linux and 110 on macOS; set `YCODE_HOST_DPI` to your display's points per inch to make it exact.
- ☰ opens the side panel with the other controls: **Save screenshot…**, **Restart app**, **Device**, **Open URL**, and the settings.

Above the title bar, the **File**, **Edit**, **Device**, **I/O**, **Features**, and **View** menus hold the same commands, arranged like the menus of Xcode's Simulator:

- **File**: **Open App…** opens another `.app` bundle in the window, **Save Screenshot…**, **Record Screen…** (**Stop Recording** while it records), **Restart App**, and **Close**.
- **Edit**: **Automatically Sync Pasteboard**, described in [Keyboard and pasteboard](#keyboard-and-pasteboard).
- **Device**: the device model, **Rotate Left**, **Rotate Right**, **Shake**, **Home**, **Lock**, and **Restart**. **Home** and **Lock** move the app between the foreground and the background, as described below. **Shake** sends the app a shake motion event: UIKit's `motionBegan:withEvent:` and `motionEnded:withEvent:` with `UIEventSubtypeMotionShake`, to the first responder or the root view controller. If neither handles motion, the terminal shows `Shake: the app doesn't handle motion events.` Flutter's own view controller doesn't, so a Flutter app only sees a shake through a plugin that does.
- **I/O**: **Keyboard** ▸ **Connect Hardware Keyboard** and **Toggle Software Keyboard**, described in [On-screen keyboard](#on-screen-keyboard).
- **Features**: **Appearance**, **Text Size**, **Bold Text**, **Increase Contrast**, and **Reduce Motion**, which work like the side panel's settings; **Open URL…**; **Permission Prompt**, which answers the prompt the app is waiting on; **Open Latest Notification**, which taps the latest notification banner; and **Location**, which has no simulated locations yet.
- **View**: the view options of 🔍 and **Show Controls**, which opens the side panel, and **Stay on Top**, which keeps the window above other windows. It's on by default; turning it off is remembered for later runs, and `YCODE_PREVIEW_ON_TOP=off` turns it off for one run.

The keyboard shortcuts are those of Xcode's Simulator. On Windows and Linux, press Ctrl where macOS uses ⌘:

| Command | macOS | Windows and Linux |
| --- | --- | --- |
| Save Screenshot | ⌘S | Ctrl+S |
| Record Screen / Stop Recording | ⌘R | Ctrl+R |
| Home | ⇧⌘H | Ctrl+Shift+H |
| Lock | ⌘L | Ctrl+L |
| Rotate Left | ⌘← | Ctrl+Left |
| Rotate Right | ⌘→ | Ctrl+Right |
| Shake | ⌃⌘Z | Ctrl+Shift+Z |
| Toggle Software Keyboard | ⌘K | Ctrl+K |
| Connect Hardware Keyboard | ⇧⌘K | Ctrl+Shift+K |

Shake uses Ctrl+Shift+Z on Windows and Linux because Ctrl+Alt acts as AltGr on many keyboard layouts. The shortcuts don't work while a text field in the window, such as the Open URL field, has the keyboard focus. While a text field in the app has the focus, Rotate Left and Rotate Right go to the app, where they move to the start and end of the line, and on Windows and Linux so does Ctrl+Shift+Z, which is Redo there; the other shortcuts still run their commands. The preview supports one landscape direction, so **Rotate Left** works from portrait and **Rotate Right** returns to portrait.

To open another app, drag its `.app` folder, or a folder that holds one `.app`, onto the window, or choose **File** > **Open App…**. The current app stops and the new one starts on the same device with the same settings. Extract a zip archive before you open the app inside it. Dropping an image adds it to the app's photo library instead; see [Photos](#photos).

To make a two-finger gesture, such as a pinch, hold Option on macOS or Alt on Windows and Linux with the pointer over the screen. Two circles show where the fingers touch: one under the pointer and one mirrored around the center of the screen. Drag to move both fingers, closer together or farther apart, and release the mouse button to lift them. Hold Shift as well to move both circles together without changing the distance between them; the new center stays until you release Option or Alt. Some Linux desktops move the window when you drag with Alt held; change the desktop's window-move key, for example to Super, to use the gesture there. In `simulate`, set `YCODE_PINCH` to semicolon-separated `x,y` points in portrait to script the same gesture: the first finger follows the points and the second mirrors it around the center of the screen.

### Record the screen

Ycode records the simulated screen to a video, as Xcode's Simulator does with **File** > **Record Screen** and `xcrun simctl io booted recordVideo`. It needs no other software: Ycode encodes H.264 itself and writes an MP4 that plays in browsers and media players and uploads to video sites such as X and LinkedIn. A path that ends in `.gif` makes an animated GIF instead.

- **In the window**: click ⏺ or choose **File** > **Record Screen…** (⌘R, or Ctrl+R on Windows and Linux) and pick where to save. Use the app; click ⏹ or press the shortcut again to stop. Closing the window also stops and saves the recording.
- **From the command line**: `ycode simulate Runner.app --record demo.mp4` records from the first frame until the run ends, then holds the last screen for a second. `--record-with-frame demo.mp4` draws the device around the screen, as `--screenshot-with-frame` does, on a light background.
- **For a Flutter project**: `ycode flutter run --record demo.mp4`, or set `YCODE_RECORD` to the video's path for any run, including `flutter run -d ycode` and the VS Code extension:

  ```powershell
  $env:YCODE_RECORD = "demo.mp4"; flutter run -d ycode
  ```

  The recording stops and is saved when the app stops. `YCODE_RECORD_WITH_FRAME` records with the device frame instead.
- **From an AI agent**: the `start_recording` and `stop_recording` tools of [`ycode mcp`](#let-an-ai-agent-use-the-app).

The video is in real time: it lasts as long as the recording did and shows what was on the screen at each moment, at 30 frames a second (set `YCODE_RECORD_FPS` to a rate from 1 to 60 to change it). A large screen is scaled to fit within 1920 × 1080 either way up, so an iPhone's 1170 × 2532 screen records at 886 × 1920; GIFs fit within 720 × 480. The window records the screen alone, as the 📷 screenshot does, without the status bar the window draws over it. If the device rotates during a recording, the rotated screen shows smaller inside the first orientation's picture. Ycode completes the MP4 every second while it records, so if Ycode is stopped abruptly, the video still plays up to the last second.

Ycode's H.264 encoder is Cisco's [OpenH264](https://www.openh264.org), compiled into Ycode from source. H.264 is covered by patents in some countries; Cisco's royalty-free patent license covers only the OpenH264 binaries Cisco distributes, not copies built from source. Check whether this matters where you distribute videos or Ycode itself.

### Keyboard and pasteboard

Your computer's keyboard works as a hardware keyboard connected to the device while the screen has the keyboard focus, which it has unless a text field in the window, such as Open URL, does; click the screen to give it back. Typing goes into the app's focused text field, the arrow keys move the insertion point, Shift with an arrow extends the selection, and Tab moves between fields. On macOS, ⌘, ⌥, ⌃, and ⇧ are the same keys on the device, so ⌘A selects all, ⌘C, ⌘X, and ⌘V copy, cut, and paste, ⌥← and ⌥→ move by word, and ⌘← and ⌘→ move to the start and end of the line. On Windows and Linux, Ctrl is ⌘ and Alt is ⌥: press Ctrl+C to copy and Alt+Left to move back a word. Those hosts have no key for ⌃ (Control) on the device. The app receives each key with `pressesBegan:withEvent:` and `pressesEnded:withEvent:`; Flutter passes them to Dart's `HardwareKeyboard`, `Shortcuts`, and focus traversal. Keys the app doesn't handle type into its focused text field, as on a device. Text from an input method arrives as marked text while you compose it.

The app has a pasteboard (`UIPasteboard`), which Flutter's `Clipboard` uses. With **Edit** > **Automatically Sync Pasteboard** selected, which is the default, text the app copies goes to your computer's clipboard, and text you copy on your computer is what the app pastes. Clear it to keep the two apart, or set `YCODE_PREVIEW_PASTEBOARD_SYNC=off` to start without it.

In `simulate`, the pasteboard starts empty and stays apart from your clipboard. Set `YCODE_PASTEBOARD` to put text on it at launch. Set `YCODE_KEYS` to press keys after the first frame: steps separated by semicolons, each a key with optional modifiers joined by `+`, or `type:` followed by text to type key by key. Keys are letters, digits, punctuation characters, `left`, `right`, `up`, `down`, `home`, `end`, `pageup`, `pagedown`, `return`, `tab`, `esc`, `space`, `backspace`, `delete` (Forward Delete), `capslock`, `semicolon`, `plus`, and `f1` to `f12`; modifiers are `shift`, `ctrl`, `alt` (or `option`), and `cmd`. Text uses a US keyboard layout, and characters without a key on it arrive as typed text. `mark:` followed by text sets marked text, as an input method does while composing, and `commit:` followed by text replaces it. Each step waits until the app has drawn a frame since the previous one. For example, `YCODE_KEYS='type:Hello;shift+left;shift+left;cmd+c;right;cmd+v'` types "Hello", selects "lo", copies it, and pastes it at the end.

### On-screen keyboard

When a text field in the app gets the focus and no hardware keyboard is connected, the on-screen keyboard slides up from the bottom of the screen, as on a device, and slides back down when the field loses the focus. The app gets UIKit's keyboard notifications with the keyboard's frame, a Flutter app's `MediaQuery.viewInsets.bottom` becomes the keyboard's height, and a `Scaffold` shrinks above it. Click its keys to type: shift capitalizes the next letter (click it twice quickly for caps lock), **123** and **#+=** show digits and symbols, **ABC** returns to letters, and return does what the field's text input action says, such as **done** or **search**. The field's keyboard type chooses the keyboard: email and URL fields get **@** or **.com** keys, and number and phone fields get a number pad. The keyboard has light and dark colors and is Ycode's own drawing, so it looks plainer than Apple's; its heights, its slide, and the notifications the app gets, also when the focus moves between fields, are those of Apple's Simulator.

In the window, the hardware keyboard starts disconnected, so the on-screen keyboard shows; your computer's keys still type into the app. **I/O** > **Keyboard** > **Connect Hardware Keyboard** (⇧⌘K) connects it, and the on-screen keyboard stops showing, as in Apple's Simulator; the choice is remembered. **Toggle Software Keyboard** (⌘K) shows or hides the on-screen keyboard without changing the connection. Set `YCODE_SOFTWARE_KEYBOARD=on` or `off` to choose for one run.

In `simulate`, a hardware keyboard is connected unless you set `YCODE_SOFTWARE_KEYBOARD=on`, so scripted runs that type with `YCODE_TEXT` or `YCODE_KEYS` behave as before. With it on, set `YCODE_SOFT_KEYS` to tap keys after the keyboard shows: key labels separated by semicolons, such as `YCODE_SOFT_KEYS='shift;h;i;123;1;return'`, where `shift`, `delete`, `space`, `return`, `123`, `abc`, and `#+=` name the other keys. `ycode keyboard-layout` prints a keyboard's keys and the points to tap them as JSON, for `--device-profile`, `--landscape`, `--keyboard-type` (UIKit's `UIKeyboardType` number), `--return-key`, and `--no-suggestions`. An agent connected through `ycode mcp` uses the `set_keyboard` tool.

### Home screen, lock, and the app lifecycle

**Home** (🏠, ⇧⌘H) sends the app to the background and shows Ycode's home screen: a gradient wallpaper with the app's icon and name and, when the app has set one, its badge. Click the icon (or its name) to bring the app back; it zooms out of the icon. **Lock** (⌘L) turns the screen off and backgrounds the app; press **Lock** again, or **Home**, to unlock and return to what was showing. Locking at the home screen sends the app nothing, since it is already in the background.

The icon is the largest PNG that `CFBundleIcons` names in the app's Info.plist, such as `AppIcon60x60@2x.png`, which Xcode copies into simulator builds, or another `AppIcon*.png` in the bundle. Ycode doesn't read compiled asset catalogs (`Assets.car`), so an app without such a PNG gets its initials on a colored square. The name is `CFBundleDisplayName`, or `CFBundleName`.

The app hears these changes as it would on iOS, in this order:

| Change | Application delegate and notifications | `applicationState` during the callback |
| --- | --- | --- |
| Launch | `application:didFinishLaunchingWithOptions:`, then `applicationDidBecomeActive:` and `UIApplicationDidBecomeActiveNotification` | inactive, then active |
| Home or lock | `applicationWillResignActive:` and `UIApplicationWillResignActiveNotification`, then `applicationDidEnterBackground:` and `UIApplicationDidEnterBackgroundNotification` | active, then background |
| Open or unlock | `applicationWillEnterForeground:` and `UIApplicationWillEnterForegroundNotification`, then `applicationDidBecomeActive:` and `UIApplicationDidBecomeActiveNotification` | background, then active |
| Restart or open another app | the above for going home if the app is in front, then `applicationWillTerminate:` and `UIApplicationWillTerminateNotification` | background |

An app whose Info.plist has `UIApplicationSceneManifest` also gets `UISceneWillDeactivateNotification`, `UISceneDidEnterBackgroundNotification`, `UISceneWillEnterForegroundNotification`, and `UISceneDidActivateNotification` just before each application notification. If the manifest names a scene delegate (`UISceneDelegateClassName`), Ycode creates it after launch, as UIKit does: it loads the scene's storyboard, calls `scene:willConnectToSession:options:`, and from then on sends `sceneWillEnterForeground:`, `sceneDidBecomeActive:`, `sceneWillResignActive:`, `sceneDidEnterBackground:`, and `sceneDidDisconnect:` to the scene delegate in place of the matching application delegate callbacks, before each notification. Flutter 3.50's app template and xcross builds use a scene delegate. `UIWindowScene.activationState` follows `applicationState`. Flutter's engine listens for these notifications: an `AppLifecycleListener` sees `inactive`, `hidden`, and `paused` when the app goes home or the device locks, and `hidden`, `inactive`, and `resumed` when it returns.

While the app is in the background, its display links stop, so it draws no frames, but its timers, dispatch queues, and other threads keep running. iOS suspends a backgrounded app after a few seconds; Ycode doesn't. Closing the window stops the app without `applicationWillTerminate:`.

In `simulate`, set `YCODE_LIFECYCLE_AFTER_FIRST_FRAME`, or pass `--lifecycle`, to script these changes: steps separated by semicolons, each `home`, `open`, `lock`, `unlock`, or `terminate`, optionally after a delay such as `2s:` counted in guest time from the first frame. Pass `--home-screenshot <png-path>`, or set `YCODE_HOME_SCREENSHOT`, to save the home screen each time it shows, inside the device as `--screenshot-with-frame` does. The terminal shows a `Lifecycle:` line for each change. A script that ends with the app in the background or terminated ends the run, since the app draws nothing more.

```sh
./ycode simulate /path/to/Runner.app --lifecycle "home;2s:open;4s:lock;6s:unlock" --home-screenshot home.png
```

Set `YCODE_PREVIEW_BEZEL` to `off` to start with the screen alone, and `YCODE_PREVIEW_STATUS_BAR` to `off` to start without the status bar.

Select **Restart app** in the side panel to stop the current session and launch the same app bundle again in the simulator window.

Use **Device** in the side panel to choose the simulated device. Changing the device restarts the app. Each device sets the screen size and scale, the safe area and status bar in both orientations, and the traits that the app reads from UIKit:

| Device | `YCODE_DEVICE_PROFILE` | Points (portrait) | Scale | Safe area, portrait (top, bottom) | Safe area, landscape | Status bar | Idiom and size classes |
| --- | --- | --- | --- | --- | --- | --- | --- |
| iPhone (390 × 844), default; an iPhone 14 | `iphone` | 390 × 844 | 3× | 47, 34 | 47 left and right, 21 bottom | 47 pt; hidden in landscape | phone; compact width, regular height; compact in landscape |
| iPhone SE (3rd generation) | `iphone-se` | 375 × 667 | 2× | 20, 0 | none | 20 pt; hidden in landscape | phone; compact width, regular height; compact in landscape |
| iPhone 16 | `iphone-16` | 393 × 852 | 3× | 59, 34 | 59 left and right, 21 bottom | 54 pt; hidden in landscape | phone; compact width, regular height; compact in landscape |
| iPhone 16 Plus | `iphone-16-plus` | 430 × 932 | 3× | 59, 34 | 59 left and right, 21 bottom | 54 pt; hidden in landscape | phone; compact width, regular height; regular width, compact height in landscape |
| iPhone 16e | `iphone-16e` | 390 × 844 | 3× | 47, 34 | 47 left and right, 21 bottom | 47 pt; hidden in landscape | phone; compact width, regular height; compact in landscape |
| iPhone 16 Pro | `iphone-16-pro` | 402 × 874 | 3× | 62, 34 | 62 left and right, 21 bottom | 54 pt; hidden in landscape | phone; compact width, regular height; compact in landscape |
| iPhone 16 Pro Max | `iphone-16-pro-max` | 440 × 956 | 3× | 62, 34 | 62 left and right, 21 bottom | 54 pt; hidden in landscape | phone; compact width, regular height; regular width, compact height in landscape |
| iPad Pro 11-inch (M4) | `ipad-pro-11` | 834 × 1210 | 2× | 24, 25 | 24 top, 25 bottom | 24 pt | pad; regular width and height |
| iPad Air 11-inch (M3) | `ipad-air-11` | 820 × 1180 | 2× | 24, 25 | 24 top, 25 bottom | 24 pt | pad; regular width and height |
| iPad Air 13-inch (M3) | `ipad-air-13` | 1024 × 1366 | 2× | 24, 25 | 24 top, 25 bottom | 24 pt | pad; regular width and height |
| iPad mini (A17 Pro) | `ipad-mini` | 744 × 1133 | 2× | 24, 25 | 24 top, 25 bottom | 24 pt | pad; regular width and height |
| iPad (9th generation) | `ipad-9th-gen` | 810 × 1080 | 2× | 20, 0 | 20 top | 20 pt | pad; regular width and height |

`UIApplication` and `UIWindowScene.statusBarManager` report each device's status bar frame and whether it is hidden. The status bar style is always the default. `UIDevice.model` reports `iPhone` or `iPad`, and `UIDevice.name` the simulated device's name, such as `iPhone 14`, as Xcode's simulator does (on a device, iOS 16 and later report the model to apps without the device name entitlement). As in Xcode's simulator, `uname` and `hw.machine` report `arm64`. `SIMULATOR_MODEL_IDENTIFIER` holds the device's model identifier, such as `iPhone17,1`, and `SIMULATOR_DEVICE_NAME` holds the device name. The screen sizes come from [Apple's Human Interface Guidelines](https://developer.apple.com/design/human-interface-guidelines/layout) and [iPad Pro specifications](https://www.apple.com/ipad-pro/specs/). The safe areas come from measurements of Xcode's simulator by [Use Your Loaf](https://useyourloaf.com/blog/iphone-16-screen-sizes/), including the [iPhone 14](https://useyourloaf.com/blog/iphone-14-screen-sizes/). The iPhone 16e has the iPhone 14's screen, and no published measurement covers it separately, so it uses the iPhone 14's safe areas.

The preview window draws a status bar with the time, signal, Wi-Fi, and battery and the home indicator over the app, where the device has them, beside the device's Dynamic Island or notch. They show where the system covers your app. Clear **Show status bar** in the view menu to hide them. Saved screenshots, from the preview or from `simulate --screenshot`, contain only the app's frame. To save the final frame inside the device as the preview shows it, pass `--screenshot-with-frame <png-path>` to `simulate`; it follows `YCODE_DEVICE_PROFILE`, `YCODE_PREVIEW_BEZEL`, and `YCODE_PREVIEW_STATUS_BAR`, and the area outside the device is transparent.

Use ↺ (rotate left) or ↻ (rotate right) to relayout a running Flutter preview. Wait for the resized frame before interacting again. This preview supports one landscape direction and applies the new size immediately.

You can also launch the simulator from a terminal:

```powershell
.\ycode.exe preview "C:\path\to\Runner.app"
```

```sh
./ycode preview /path/to/Runner.app
```

Set `YCODE_DEVICE_PROFILE` to a value from the table above, such as `ipad-pro-11`, before running `preview` or `simulate` to start on that device. The default is `iphone`.

Each app gets its own writable container at `/home/ycode` with `Documents`, `Library`, `Library/Caches`, `Library/Application Support`, and `tmp`. The app bundle is read-only. By default, the container is kept in memory and resets on every launch or restart. To keep the app's files between runs, set `YCODE_APP_CONTAINER` to a folder on your computer before running `preview` or `simulate`. Ycode loads that folder at launch and copies the app's changes into it. A file's contents are saved when the app closes the file or flushes it to disk.

Each app also has its own keychain, which plugins such as `flutter_secure_storage` use through the Security framework. Ycode stores generic and internet passwords with their account, service, label, and other attributes. The keychain follows the container: it is kept in memory by default, and with `YCODE_APP_CONTAINER` it is saved to `.ycode/keychain.plist` inside that folder, which the app's own file APIs can't see. On a device, keychain items survive deleting the app. In Ycode they last as long as the container folder, so pointing `YCODE_APP_CONTAINER` at a new folder starts with an empty keychain.

The app's keychain access groups come from the entitlements Xcode embeds in a simulator build: its `keychain-access-groups`, its `application-identifier` (for example `FAKETEAMID.com.example.app`), and its app groups. Without entitlements the bundle identifier is the only group. New items go into the first of these groups unless the app names another. Searches without a group cover all of the app's groups, and naming a group the app doesn't have fails with `errSecMissingEntitlement`. Items default to the `kSecAttrAccessibleWhenUnlocked` accessibility. Ycode stores and returns each item's accessibility and synchronizable flag and matches searches against them, but the simulated device never locks or syncs, so neither hides an item. Item dates, persistent references, access control objects, and keys, certificates, and identities aren't supported yet.

Set `YCODE_TIMINGS` to any value before running `simulate` to print timing lines for each rendered frame: the elapsed wall-clock milliseconds, the total number of guest instructions executed, and the instructions executed by each guest thread.

Guest time in `simulate` advances with the instructions the app runs and skips ahead while every app thread waits on a timer. If the app goes 10 minutes of guest time without rendering the next frame, `simulate` stops with an error instead of running until its instruction budget is spent. An app that has finished drawing and waits for input reaches this limit when you ask for more frames than it renders.

Ycode has no browser or other apps, so opening a link keeps your app on screen. The simulator acts as if Safari, Mail, Messages, and Phone are installed: apps can open `http`, `https`, `mailto`, `tel`, and `sms` URLs and the URL schemes in their own `CFBundleURLTypes`. A URL in one of the app's own schemes comes back to the app, as it does on a device. Each opened URL appears briefly at the bottom of the preview window, stays in its side panel, and appears in the terminal as `Guest opened URL: …`. As on a device, checking whether a URL can be opened requires listing its scheme under `LSApplicationQueriesSchemes` in the app's Info.plist. To also open `http` and `https` links in your computer's browser, set `YCODE_OPEN_URLS` to `host` before running `preview` or `simulate`.

You can open a link in the app from outside it, as if you tapped it in another app. In the preview, choose **Features** > **Open URL…**, or open the side panel with ☰ and use its **Open URL** field, then type the URL and select **Open** (**Open URL** in the side panel). From a terminal, pass `--launch-url <url>` to `simulate` to launch the app with a link, and `--open-url <url>` to open one after the first frame; repeat `--open-url` to open several in order. You can set `YCODE_LAUNCH_URL` to a URL and `YCODE_OPEN_URL` to one or more space-separated URLs instead.

```sh
./ycode simulate /path/to/Runner.app --launch-url myapp://item/1 --open-url https://links.example.com/item/2
```

A URL in one of the schemes in the app's `CFBundleURLTypes` reaches the app delegate's `application:openURL:options:`, or at launch also `UIApplicationLaunchOptionsURLKey`. An `https` URL on a domain the app claims with an `applinks:` entry in its associated domains entitlement is a universal link: the app delegate receives an `NSUserActivity` of type `NSUserActivityTypeBrowsingWeb` in `application:continueUserActivity:restorationHandler:`, or at launch also `UIApplicationLaunchOptionsUserActivityDictionaryKey`. Flutter's `FlutterAppDelegate` passes both to plugins and, unless `FlutterDeepLinkingEnabled` is off, to Flutter's router. Ycode reads the associated domains from the entitlements Xcode embeds in a simulator build and doesn't download the domain's `apple-app-site-association` file. The terminal shows `Launched the app with URL: …`, `Delivered URL to the app: …`, or `Delivered universal link to the app: …`. A URL the app doesn't claim opens in a built-in app instead, as described above. As on a device, an app that opens its own universal link gets Safari, and with `UIApplicationOpenURLOptionUniversalLinksOnly` the open fails. Links still go to the app delegate, also in an app with a scene delegate, where iOS would call `scene:openURLContexts:` or `scene:continueUserActivity:`. Launching an app whose Swift app delegate overrides `application(_:didFinishLaunchingWithOptions:)` with a link currently stops with a Swift dictionary bridging error.

Apps can also show a page in an in-app browser (`SFSafariViewController`), for example with Flutter's `launchUrl(uri, mode: LaunchMode.inAppBrowserView)`. Ycode doesn't draw the browser, so your app stays on screen. The page's URL appears briefly at the bottom of the preview window, stays in its side panel, and appears in the terminal as `Guest opened URL in app: …`. Ycode then tells the app that the page loaded, and the browser counts as open until the app closes it, for example with `closeInAppWebView()`. The terminal then shows `Guest closed in-app browser: …`. To test how your app handles a user who closes the browser right away, set `YCODE_IN_APP_BROWSER` to `close` before running `preview` or `simulate`. The browser then closes as soon as it opens, before its page finishes loading, and the terminal shows `User closed in-app browser: …`. With `url_launcher`, `launchUrl` then returns `false`.

Use `--screenshot` to save a full-resolution PNG from the terminal.

```powershell
.\ycode.exe simulate "C:\path\to\Runner.app" --screenshot frame.png
```

```sh
./ycode simulate /path/to/Runner.app --screenshot frame.png
```

The preview is experimental. Results vary by app, Flutter version, and plugin. For a sample, download `flutter-counter.zip` from the [Flutter counter fixture release](https://github.com/vickdini/Ycode/releases/tag/flutter-counter-fixture-3.32.8) and extract it. Preparing a new simulator bundle currently requires a compatible Flutter and Xcode toolchain on a local Mac. The preview itself runs locally on Windows or Linux with the prepared bundle.

### Permissions and notifications

Each run starts like a fresh install: the app hasn't asked for notifications, the camera, the microphone, photos, location, contacts, calendars, or reminders. When the app asks, iOS shows a permission prompt. In `simulate`, the simulated user answers it at once and the terminal shows the prompt and the answer, for example `Permission prompt: “Runner” Would Like to Access the Camera "Scan codes." answered Allow (camera: granted)`. The user allows everything by default, as you usually do when you test in Xcode's simulator. In the preview, the prompt appears below the device controls with **Allow** and **Don't Allow**, and in **Features** > **Permission Prompt**, and the app's completion handler runs once you answer.

Set `YCODE_PERMISSIONS` to choose the answers, as `service=answer` pairs separated by semicolons, for example `camera=allow;location=deny;default=deny`. The services are `notifications`, `camera`, `microphone`, `photos`, `location`, `contacts`, `calendars`, and `reminders`. The answers are `allow`, `deny`, `limited` (photos and contacts only), and `ask` (the preview's prompt). `default` sets the answer for services you don't list. For location, `allow` grants what the app asked for: while using the app, or always.

The app gets an answer only once, as on a device: later requests return the stored answer without a prompt. Ycode keeps the answers with the app container, in `.ycode/privacy.plist` inside `YCODE_APP_CONTAINER`, so a second launch with the same folder sees them. Without `YCODE_APP_CONTAINER`, every launch starts over. To change stored answers before the app starts, like `xcrun simctl privacy`, pass `--privacy` to `simulate` or set `YCODE_PRIVACY`, for example `--privacy "grant camera,photos;revoke location"`. `grant` allows, `revoke` denies, and `reset` forgets the answer so that the app asks again; `reset all` forgets every answer.

As on a device, the app's Info.plist must explain why it asks. If it lacks the usage description, such as `NSCameraUsageDescription` for the camera, asking stops the app with iOS's message: `This app has crashed because it attempted to access privacy-sensitive data without a usage description. …`. Location is the exception: iOS prints its message and ignores the request. Ycode supports the authorization APIs of `UNUserNotificationCenter`, `AVCaptureDevice`, `AVAudioSession`, `PHPhotoLibrary`, `CLLocationManager`, `CNContactStore`, and `EKEventStore`. The simulator has no cameras, microphones, contacts, or events yet: an allowed app finds no capture devices and no data. For photos, see [Photos](#photos), and for location, [Location](#location).

Apps can schedule local notifications with `UNUserNotificationCenter` and a time interval trigger, list and remove pending and delivered notifications, and set the app icon badge. Time follows the app's simulated clock, so a notification due in an hour fires after an hour of simulated time. The app is always in the foreground, so iOS asks the notification center delegate how to present a notification that fires. The terminal shows `Presented notification in the foreground: …` and the choice, and the preview shows the latest banner and the badge. Select **Open** next to the banner, or choose **Features** > **Open Latest Notification**, to tap it, which sends the delegate the response. In `simulate`, pass `--tap-notification <identifier>`, or set `YCODE_TAP_NOTIFICATION`, to tap a notification half a second after it appears; `*` taps any notification. Scheduling needs notification permission: without it, `addNotificationRequest:withCompletionHandler:` fails with `UNErrorDomain` error 1, as on a device.

An app with the `aps-environment` entitlement that registers for remote notifications receives a stable 32-byte device token for its bundle identifier through `application:didRegisterForRemoteNotificationsWithDeviceToken:`. Without the entitlement, it receives the error iOS reports. To deliver a push, write the APNs payload as JSON, as for `xcrun simctl push`, and pass `--push <file>` to `simulate` or list files in `YCODE_PUSH`. Ycode delivers each payload after the first frame: with `"content-available": 1`, to `application:didReceiveRemoteNotification:fetchCompletionHandler:`, and with an alert, a badge, or a sound, to the notification center delegate like a local notification.

### Location

Like Features → Location in Xcode's simulator, Ycode gives the app a simulated position. Choose it in the preview's side panel (☰) under **Location**: **None**, **Apple** (Apple Park in Cupertino), the **City Run**, **City Bicycle Ride**, and **Freeway Drive** routes, a custom latitude and longitude with **Set**, or a GPX file with **Load GPX…**. The running app moves at once, and the choice stays when you restart the app or change the device.

For `simulate`, pass `--location <location>` or set `YCODE_LOCATION`:

| Location | Meaning |
| --- | --- |
| `none` | Location services find no position. This is the default. |
| `37.3349,-122.009` | A fixed coordinate, optionally followed by an altitude in meters and a horizontal accuracy in meters, such as `51.5007,-0.1246,12,8`. Without an accuracy, positions are accurate to 5 meters. |
| `apple` | Apple Park. |
| `city-run`, `city-bicycle-ride`, `freeway-drive` | Loops in San Francisco at 3 m/s, along the Embarcadero at 6 m/s, and on Interstate 280 through Cupertino at 29 m/s. Ycode draws these routes itself; they are not Apple's. |
| `route.gpx` | A GPX file's track points, or else its route points or waypoints. Points with `<time>` play at their recorded pace on the app's simulated clock, and `<ele>` sets the altitude. Add `@<meters per second>`, such as `route.gpx@12`, to move at that speed instead; points without times move at 5 m/s. The device stops at the last point. |

To move the device while a headless run is going, set `YCODE_LOCATION_AFTER_FIRST_FRAME` to locations separated by semicolons, each optionally preceded by a delay in seconds after the first frame, such as `apple;5s:city-run;20s:none`.

The app sees the position only with location permission. `CLLocationManager`'s `startUpdatingLocation`, `requestLocation`, and `startMonitoringSignificantLocationChanges` send the delegate `locationManager:didUpdateLocations:` with a `CLLocation`: once for a fixed position, and about once a second while the device moves farther than the manager's `distanceFilter` (500 meters for significant changes). A coarser `desiredAccuracy`, such as `kCLLocationAccuracyKilometer`, reports that accuracy. Without a position, the delegate receives `locationManager:didFailWithError:` with `kCLErrorLocationUnknown`, and with permission denied, `kCLErrorDenied`; until the user answers the permission prompt, nothing arrives. `CLLocationManager.location` returns the current position. Each `CLLocation` has its coordinate, altitude, accuracies, speed, course, a timestamp on the simulated clock, and `distanceFromLocation:`, and reports that software simulated it. Background updates behave as in the foreground. The terminal shows each update, such as `Location update: 37.334900,-122.009020 ±5 m, speed -1.0 m/s, course -1`. Ycode doesn't simulate headings, region monitoring, or visits.

### Photos

Like Xcode's simulator, which comes with sample photos, Ycode gives each app a photo library. By default it holds four sample photos that Ycode draws itself: `Sunrise.jpg` (1200 × 800), `Meadow.png` (800 × 600), `Lagoon.jpg` (640 × 960, stored sideways with an EXIF orientation, as phones store portrait photos), and `Peaks.png` (1024 × 1024). Set `YCODE_PHOTOS` to a folder to use its PNG and JPEG images instead, in file name order, or to `none` for an empty library. The terminal lists the library when the app first opens a picker, for example `Photo library: Sunrise.jpg (1200×800), …`.

To add a photo, drag a `.png`, `.jpg`, or `.jpeg` file onto the preview window, as you would onto Xcode's simulator. Ycode keeps added photos with the app container, in `.ycode` inside `YCODE_APP_CONTAINER`, so they stay in the library on later launches with the same folder, after the sample photos or the `YCODE_PHOTOS` images. Dropping an `.app` still opens it.

Apps pick photos with `PHPickerViewController` or `UIImagePickerController`, as the `image_picker` Flutter plugin does. In the preview, the picker appears over the app's screen as a grid of the library's photos: click a photo to pick it, or, when the app lets you pick several, click photos to select them and then **Add**. **Cancel** picks nothing. In `simulate`, the simulated user answers each picker as `YCODE_PICK` says, in the order the app opens them, with answers separated by semicolons and the last answer used for any later pickers:

| Answer | Meaning |
| --- | --- |
| `first` | The first photo. This is the default. |
| `last` | The last photo, such as the latest one added. |
| `all` | Every photo, up to the picker's selection limit. |
| `cancel` | Cancel the picker. |
| `Sunrise.jpg,Peaks` | These photos, by file name, with or without the extension. A name that isn't in the library stops the run with the library's contents. |

For example, `YCODE_PICK="Sunrise.jpg;all;cancel"` picks Sunrise for the first picker, every photo for the second, and cancels the rest. Setting `YCODE_PICK` also answers pickers in the preview. The terminal shows each answer, such as `Photo picker: picked Sunrise.jpg` or `Photo picker: cancelled`.

The app receives the photos as iOS delivers them: `PHPickerResult`s whose `NSItemProvider`s load the original file's data or a copy in the app's `tmp` folder, or, from `UIImagePickerController`, a `UIImage` and the file's URL. Picking photos doesn't need photo library permission, as on iOS. The simulator has no camera, as Xcode's hasn't: `UIImagePickerController` reports the camera unavailable, so `image_picker` shows its "Camera not available." alert and returns no photo; with camera access denied it reports `camera_access_denied` first. In `simulate`, the simulated user taps an alert's preferred or Cancel button, or else its first button, and the terminal shows the alert, such as `Alert: “Error” Camera not available. answered OK`; the preview shows the alert with its buttons.

`UIImage`, `UIImageJPEGRepresentation`, `UIImagePNGRepresentation`, `UIGraphicsImageRenderer` scaling, and ImageIO's `CGImageSource` and `CGImageDestination` work on PNG and JPEG images and keep their EXIF orientation, so plugins can resize and re-encode what the user picked. Ycode doesn't decode HEIC, GIF animations, or videos, and doesn't model `PHAsset` and `PHImageManager`, the limited-library picker, or saving to the library.

### Network

Apps reach the network through the host computer, as apps in Xcode's simulator use the Mac's connection. Sockets that a Flutter app opens with `dart:io` (`HttpClient`, `package:http`, `Socket`, `ServerSocket`, and `InternetAddress.lookup`) become host sockets, names resolve with the host's resolver, and HTTPS works with the TLS library inside the Flutter engine. The app's certificate checks use Mozilla's root certificates (from webpki-roots) in place of the iOS trust store, along with any certificates the app trusts itself, such as through a Dart `SecurityContext`. Native code can make requests with `NSURLSession` data tasks (`dataTaskWithURL:completionHandler:` and `dataTaskWithRequest:completionHandler:`), whose completion handler receives the body, an `NSHTTPURLResponse` with the status code and headers, or an `NSURLErrorDomain` error. A server the app starts, such as the Dart VM service in debug builds, listens on the host's loopback interface on a port the host chooses.

While the app waits for the network, its clock follows real time, so request timeouts and animations take as long as on a device. Apps that don't open network connections keep running on simulated time.

To try the app without connectivity, set `YCODE_NETWORK=off`. As on a device in Airplane Mode, connections to addresses other than the loopback address fail with `ENETUNREACH` ("Network is unreachable"), names other than `localhost` don't resolve ("Failed host lookup" in Dart), and `NSURLSession` requests fail with `NSURLErrorNotConnectedToInternet` (-1009). Connections to servers on your computer at `127.0.0.1` or `localhost` still work. `NWPathMonitor`, which `connectivity_plus` uses, reports an unsatisfied path with no interface; with host networking it reports a satisfied path over Wi-Fi.

To give the app values at launch, as `xcrun simctl launch` does, set host environment variables named `SIMCTL_CHILD_<name>`: the app's `getenv("<name>")` returns their values. Ycode doesn't simulate network latency, packet loss, or link conditions yet, and datagram (UDP) sockets and `poll` and `select` don't reach the host.

### Web views

Apps that show web pages with `WKWebView`, such as Flutter apps using [`webview_flutter`](https://pub.dev/packages/webview_flutter), get a real browser engine: Ycode backs each of the app's web views with the host computer's own engine and draws the page into the simulated screen where the app put the view, in the preview window as well as in screenshots, recordings, and headless runs. Taps on the page click it, drags scroll it, and typing goes into the page's focused field once you've tapped the page. The app's navigation delegate decides each navigation, JavaScript channels deliver the page's `postMessage` calls, and the app can run JavaScript and read its results. The app hears about the page's loading progress, address, title, and history (webview_flutter's `onProgress` and `onUrlChange`), and the page's JavaScript `alert`, `confirm`, and `prompt` dialogs go to the app's UI delegate (webview_flutter's `setOnJavaScriptAlertDialog`, `setOnJavaScriptConfirmDialog`, and `setOnJavaScriptTextInputDialog`): the page waits until the app answers, and gets the app's answer back. An app without a dialog handler gets what iOS gives it: the alert closes, `confirm` returns `false`, and `prompt` returns `null`.

| Host | Engine | What you need |
|---|---|---|
| macOS | WebKit (`WKWebView`) | Nothing: WebKit is part of macOS. |
| Windows | Microsoft Edge WebView2 | The WebView2 runtime, which ships with Windows 11 and current Windows 10 (otherwise install the Evergreen runtime from Microsoft), and Microsoft's `WebView2Loader.dll`, which the installer and the executable archive put next to `ycode.exe` (a `ycode.exe` you build yourself needs it next to it or on the search path; [webview2-loader.py](../tools/webview2-loader.py) copies it there). Web views need a desktop session: from a non-interactive one, such as an SSH login, WebView2 fails with `0x80070578`. |
| Linux | WebKitGTK | GTK 3 and WebKitGTK 4.1 or 4.0 (`sudo apt install libwebkit2gtk-4.1-0` on Debian and Ubuntu, `sudo dnf install webkit2gtk4.1` on Fedora) and a display (X11 or Wayland). Not yet tested. |

Apps built on a Mac carry their own `webview_flutter` code. Without a Mac, `ycode flutter run` includes `webview_flutter`'s iOS code from its plugin shells, at the versions listed in [Develop a Flutter App on Windows](#develop-a-flutter-app-on-windows) (`webview_flutter_wkwebview` 3.23.0 with Flutter before 3.38, 3.27.2 with Flutter 3.47 and later).

Ycode loads the engine only when an app first makes a web view, so it starts and runs other apps on a computer without one. Without an engine, or with `YCODE_WEBVIEW=off`, the app's page loads fail with an error that says why, and Ycode prints the reason. With `YCODE_NETWORK=off`, pages at addresses other than your computer's (`localhost`, `127.0.0.1`) fail to load with `NSURLErrorNotConnectedToInternet`, as in Airplane Mode; on macOS the block covers navigations, not yet a page's own requests.

Not yet: the accessibility tree doesn't include the page's content; cookies, website data, downloads, camera and microphone, file uploads, and video don't reach the host engine; and on macOS the page's own hover and drag gestures don't reach it (a drag scrolls). Dialogs, and address changes within a page (such as `location.hash`), have been tried only on macOS so far.

### Appearance, text size, language, and time zone

The settings in the preview window's side panel (☰) and **Features** menu change the running app's appearance and accessibility display options, as the Settings app does on a device: **Dark** turns on Dark Mode, the text size menu chooses a Dynamic Type size, and **Bold text**, **Increase contrast**, and **Reduce motion** turn on those options. The app receives each change right away, with the same notifications iOS sends, and Flutter apps redraw with the new settings. The settings stay the same when you restart the app or change the device.

To start with other settings, set these variables before running `preview` or `simulate`:

| Variable | Values | Default |
| --- | --- | --- |
| `YCODE_APPEARANCE` | `light` or `dark` | `light` |
| `YCODE_CONTENT_SIZE` | `xs`, `s`, `m`, `l`, `xl`, `xxl`, `xxxl`, or the accessibility sizes `ax1` to `ax5` | `l` |
| `YCODE_BOLD_TEXT` | `1` or `0` | `0` |
| `YCODE_INCREASE_CONTRAST` | `1` or `0` | `0` |
| `YCODE_REDUCE_MOTION` | `1` or `0` | `0` |
| `YCODE_LANGUAGES` | preferred languages in order, such as `fr-FR,en-US` | `en-US` |
| `YCODE_REGION` | a region code, such as `FR` | the first language's region, or `US` |
| `YCODE_LOCALE` | a language and region, such as `fr_FR`, which sets the region and, without `YCODE_LANGUAGES`, the preferred language | |
| `YCODE_TIME_ZONE` | an IANA time zone, such as `Europe/Paris`, or a POSIX rule, such as `CET-1CEST,M3.5.0,M10.5.0/3` | `UTC` |

`UITraitCollection`, `UIApplication.preferredContentSizeCategory`, and the `UIAccessibility` functions report the appearance and accessibility settings. `NSLocale`, `CFLocale`, and `Platform.localeName` report the locale, which combines the first preferred language with the region, such as `fr_FR`. The region also decides whether the app sees a 24-hour clock. `NSTimeZone`, `CFTimeZone`, and the C library's `localtime_r` report the time zone, including daylight saving time, so Dart's `DateTime.now().timeZoneName` reads, for example, `CEST`. Ycode knows common IANA time zones; for others, give the zone's POSIX rule. As on a device, Flutter reports Reduce Motion as `reduceMotion` in the platform's accessibility features, not as `MediaQuery.disableAnimations`.

To change settings while a headless `simulate` run is going, set `YCODE_SETTINGS_AFTER_FIRST_FRAME` to `key=value` pairs separated by semicolons, using the variable names above in lowercase without the `YCODE_` prefix and with hyphens, such as `appearance=dark;content-size=xxl;locale=ja_JP;time-zone=Asia/Tokyo`. Ycode applies them after the first frame.

### Status bar

Ycode draws the status bar over the app as Apple's Simulator does: the time, the cellular signal (four faint dots for the simulator's missing SIM), Wi-Fi, and the battery beside the Dynamic Island or notch; on an iPhone SE the signal, carrier, and Wi-Fi on the left, `9:41 AM` in the middle, and the battery on the right; on an iPad the time and date on the left, the multitasking dots in the middle (unless the app sets `UIRequiresFullScreen`), and Wi-Fi and the battery on the right. iPhones hide it in landscape. Ycode draws these itself; it uses none of Apple's images.

The app chooses dark or light content and whether the status bar shows, as on iOS: with `SystemChrome.setSystemUIOverlayStyle` or an `AnnotatedRegion` and `SystemChrome.setEnabledSystemUIMode` in Flutter, `preferredStatusBarStyle` and `prefersStatusBarHidden` in a view controller, or the Info.plist's `UIStatusBarStyle` and `UIStatusBarHidden`. In Dark Mode the default style is light content. Hiding the status bar gives its height back to the safe area on devices without a notch or Dynamic Island (the iPhone SE and every iPad).

To make screenshots that don't change with the time, override what it shows with `xcrun simctl status_bar`'s flag names, in `YCODE_STATUS_BAR` for one run:

```sh
YCODE_STATUS_BAR="time=9:41,dataNetwork=wifi,wifiBars=3,cellularMode=active,cellularBars=4,batteryState=charged,batteryLevel=100" \
  ycode simulate build/ycode/Runner.app --screenshot-with-frame shot.png
ycode device status-bar "Work Phone" override --time 9:41 --batteryLevel 100 --cellularBars 4
ycode device status-bar "Work Phone" list
ycode device status-bar "Work Phone" clear
```

The keys are `time` (any text, or an ISO 8601 date such as `2026-01-09T09:41:00Z`, which also sets an iPad's date), `dataNetwork` (`hide`, `wifi`, `3g`, `4g`, `lte`, `lte-a`, `lte+`, `5g`, `5g+`, `5g-uwb`, `5g-uc`), `wifiMode` (`searching`, `failed`, `active`), `wifiBars` (0–3), `cellularMode` (`notSupported`, `searching`, `failed`, `active`), `cellularBars` (0–4), `operatorName`, `batteryState` (`charging`, `charged`, `discharging`), and `batteryLevel` (0–100). Without overrides the status bar shows the time in the device's time zone and a full battery.

## Manage devices

Like Xcode's Simulator, Ycode can keep named devices, each with its own device model, settings, and installed apps. An app's data (its files, user defaults, keychain, privacy answers, and `identifierForVendor`) stays with the app on that device between runs, as on an iPhone, and other devices don't see it. Without a device, Ycode behaves as before: every run starts with an empty container unless you set `YCODE_APP_CONTAINER`.

```sh
ycode device create "Work Phone" --profile iphone-16-pro
ycode device create Tablet --profile ipad-air-13
ycode device profiles                       # the device models to choose from
ycode device set "Work Phone" appearance=dark locale=fr_FR time-zone=Europe/Paris
ycode device install "Work Phone" build/ycode/Runner.app
ycode device launch "Work Phone" com.example.myApp            # in the preview window
ycode device launch "Work Phone" com.example.myApp --headless --screenshot shot.png
ycode device list
```

The commands are:

| Command | What it does |
| --- | --- |
| `ycode device create <name> [--profile <profile>]` | Creates a device and prints its UUID. The profile is a `YCODE_DEVICE_PROFILE` value, `iphone` by default. Names have up to 64 letters, digits, spaces, and `-_.'()+`, and are unique regardless of case. |
| `ycode device list [--json]` | Lists each device with its profile, state (`Booted` while an app runs on it, else `Shutdown`), UUID, settings, and installed apps. |
| `ycode device profiles` | Lists the device profiles. |
| `ycode device rename <device> <new-name>` | Renames a device. Its data stays where it is. |
| `ycode device clone <device> <new-name>` | Copies a device with its settings, apps, and data. |
| `ycode device erase <device> [--keep-apps]` | Erases all content and settings: apps, their data and keychains, and settings. With `--keep-apps` the apps stay installed with empty data. |
| `ycode device delete <device>` | Deletes the device and everything on it. |
| `ycode device set <device> <key>=<value>...` | Changes settings that apply when an app starts on the device. An empty value (`locale=`) restores the default. |
| `ycode device status-bar <device> override --<key> <value>...`, `clear`, or `list` | Overrides what the status bar shows, as `xcrun simctl status_bar` does (see [Status bar](#status-bar)). An app running on the device shows the change within a second. |
| `ycode device install <device> <app-bundle>` | Copies a simulator `.app` onto the device. Installing a new build of the same bundle identifier updates the app and keeps its data. |
| `ycode device uninstall <device> <bundle-id>` | Removes the app and its data. As on iOS, its keychain items stay on the device and come back if you install it again, until you erase the device. |
| `ycode device apps <device>` | Lists the installed apps: bundle identifier, name, version, bundle path, and whether it's running. |
| `ycode device container <device> <bundle-id>` | Prints the folder that holds the app's data, like `xcrun simctl get_app_container ... data`. |
| `ycode device launch <device> <bundle-id> [--headless] [--screenshot <png>] [-- <arguments>...]` | Starts the app in the preview window, or without a window with `--headless` (as `ycode simulate` does, so the `YCODE_*` variables of `simulate` work too). Arguments after `--` go to the app as launch arguments. |
| `ycode device terminate <device> <bundle-id>` | Stops the app if it's running on the device. |
| `ycode device shutdown <device>` | Stops every app running on the device. |

`<device>` is a device's name (in any case) or UUID. `erase`, `delete`, and `uninstall` refuse while the app, or any app on the device, is running.

The settings are those of [Appearance, text size, language, and time zone](#appearance-text-size-language-and-time-zone), with the same names and values, plus a few others:

| Key | Variable it sets | Example |
| --- | --- | --- |
| `appearance`, `content-size`, `bold-text`, `increase-contrast`, `reduce-motion`, `languages`, `locale`, `region`, `time-zone` | `YCODE_APPEARANCE` and the others in that table | `appearance=dark content-size=xxl locale=ja_JP` |
| `location` | `YCODE_LOCATION` (see [Location](#location)) | `location=48.8584,2.2945` or `location=city-run` |
| `permissions` | `YCODE_PERMISSIONS` (see [Permissions and notifications](#permissions-and-notifications)) | `"permissions=camera=deny;default=allow"` |
| `photos` | `YCODE_PHOTOS` (see [Photos](#photos)) | `photos=C:\Pictures\Samples` or `photos=none` |
| `network` | `YCODE_NETWORK` (see [Network](#network)) | `network=offline` |
| `status-bar` | `YCODE_STATUS_BAR` (see [Status bar](#status-bar)) | `status-bar=time=9:41,batteryLevel=100` |

A variable set in the environment wins over the device's setting for that run. Changes made in the preview window's side panel last for that window only; use `ycode device set` to keep them.

### Run apps on a device

Add `--device <name>` to the other commands, or set `YCODE_DEVICE=<name>`, to run with the device's profile, settings, and data:

```sh
ycode simulate build/ycode/Runner.app --device "Work Phone"
ycode simulate com.example.myApp --device "Work Phone" --screenshot shot.png   # an installed app by bundle identifier
ycode preview com.example.myApp --device "Work Phone"
ycode flutter run --device "Work Phone"
```

An app run this way that isn't installed on the device yet is added to the device's apps, pointing at the bundle it was run from, as `flutter run` installs an app on a phone. A later run of a new build replaces it and keeps its data. `--device-profile` and `YCODE_DEVICE_PROFILE` still override the device's profile for one run. In the preview window, the home screen shows the device's other installed apps after the running app's icon; only the running app opens from there.

`ycode flutter setup-device` adds one Flutter device per Ycode device next to the plain **Ycode** device, with the id `ycode-` and the device name in lowercase with dashes, so `flutter devices` lists them and `flutter run -d ycode-work-phone` runs the app on **Work Phone** with hot reload. Creating, renaming, or deleting a device updates that list once `setup-device` has run.

Devices live in Ycode's data folder: `%LOCALAPPDATA%\Ycode\Devices` on Windows, `~/Library/Application Support/Ycode/Devices` on macOS, and `~/.local/share/ycode/Devices` on Linux, or in `YCODE_DEVICES_DIR`. Each device is a folder named after its UUID with `device.json` (name, profile, settings, and apps), `Bundles` (installed app copies), `Containers/<bundle-id>` (each app's data, with the keychain and privacy answers in its `.ycode` folder), and `Keychains` (keychains of uninstalled apps). Several Ycode commands can change devices at the same time; they take turns through a lock file.

## Open a Flutter Project

Choose the project folder containing `pubspec.yaml`. The desktop window shows the iOS bundle identifier, deployment target, and display name when the project has an `ios` directory. Use **Save display name** to update the project, then **Check toolchain** to diagnose the local device build setup. Follow the [Flutter device build instructions](build-backends.md#toolchain-and-cli) before choosing **Build release IPA**. To distribute an IPA, configure signing and provisioning for the target device or distribution channel.

For Tauri 2 device builds, follow the [Tauri setup](build-backends.md#tauri-2). On Windows, that build workflow runs in WSL. Local .NET MAUI device builds are still pending.

## Develop a Flutter App on Windows

You can edit a Flutter app on Windows or Linux and run it in Ycode without a Mac, Xcode, an Apple ID, or the iOS SDK. Ycode uses the Flutter on PATH or in `FLUTTER_ROOT`, else the one `ycode flutter install` (or the Windows installer) put in Ycode's folder. It needs an internet connection the first time each Flutter version runs.

1. From the project folder, run:
   ```powershell
   ycode flutter run
   ```
   or pass the folder: `ycode flutter run C:\dev\my_app`. Ycode builds the Dart code with `flutter build bundle --debug`, puts it in a ready-made iOS app shell with the iOS simulator Flutter engine for your Flutter version, and opens it in the preview. Pass `--device-profile iphone-se` (or another `YCODE_DEVICE_PROFILE` value from the device table above) to pick the device, and `--screenshot frame.png` to run headless and save the first frame instead.
2. In VS Code, run **Ycode: Run Flutter App** from the Command Palette (see [Use Ycode in Visual Studio Code](#use-ycode-in-visual-studio-code)). To run it with Ctrl+Shift+B instead, add `.vscode/tasks.json` to the project:
   ```json
   {
     "version": "2.0.0",
     "tasks": [{
       "label": "Run in Ycode",
       "type": "shell",
       "command": "ycode flutter run",
       "group": { "kind": "build", "isDefault": true },
       "problemMatcher": []
     }]
   }
   ```

The app is assembled in `build\ycode\Runner.app`. Its name, bundle identifier, and version come from `pubspec.yaml`, the Runner target's bundle identifier in `ios\Runner.xcodeproj` when there is one, and the keys of `ios\Runner\Info.plist` that need no build settings. Ycode picks the app shell by Flutter version: Flutter 3.38 and later get a scene-based shell (an app delegate and a scene delegate, like Flutter's current app template), earlier versions an app-delegate shell. The first run of each Flutter version downloads its engine, about 100 MB, from Google's Flutter artifact storage and keeps it in Ycode's cache (`%LOCALAPPDATA%\Ycode\Cache` on Windows, `~/.cache/ycode` on Linux, `~/Library/Caches/Ycode` on macOS, or `YCODE_CACHE_DIR`). The shells come with Ycode: the Windows installer puts them in `flutter-shells` next to `ycode.exe`, the Debian package in `/usr/share/ycode/flutter-shells`, and the tar.gz next to `ycode`. Set `YCODE_FLUTTER_SHELLS` to a folder with `flutter-shell-classic.zip` and `flutter-shell-scene.zip` to use others.

Ycode's plugin shells carry prebuilt iOS code for these plugins, so apps that use them run without a Mac:

| Plugin | iOS implementation and version in the shells | Tested with |
|---|---|---|
| `path_provider` | `path_provider_foundation` 2.4.2 | `path_provider` 2.1.5 |
| `url_launcher` | `url_launcher_ios` 6.3.4 | `url_launcher` 6.3.2 |
| `shared_preferences` | `shared_preferences_foundation` 2.5.4 | `shared_preferences` 2.5.3 |
| `flutter_secure_storage` | `flutter_secure_storage_darwin` 0.3.2 | `flutter_secure_storage` 10.3.4 |
| `sqflite` | `sqflite_darwin` 2.4.2 | `sqflite` 2.4.2 |
| `device_info_plus` | `device_info_plus` 12.4.0 | the same package |
| `package_info_plus` | `package_info_plus` 9.0.1 | the same package |
| `connectivity_plus` | `connectivity_plus` 7.3.2 | the same package |
| `permission_handler` | `permission_handler_apple` 9.6.5 | `permission_handler` 13.0.2 |
| `geolocator` | `geolocator_apple` 2.4.3 | `geolocator` 14.0.2 |
| `image_picker` | `image_picker_ios` 0.8.13 | `image_picker` 1.2.1 |
| `webview_flutter` | `webview_flutter_wkwebview` 3.23.0 (classic shell, Flutter before 3.38) or 3.27.2 (scene shell, Flutter 3.47 and later) | `webview_flutter` 4.13.1 (Flutter 3.32) or 4.14.1 (Flutter 3.50) |

Ycode reads the versions Flutter resolved (`.flutter-plugins-dependencies`) and uses the iOS implementation only at exactly the version in the table. Pin it in `pubspec.yaml` next to the plugin, for example `flutter pub add sqflite:2.4.2 sqflite_darwin:2.4.2`, and keep `pubspec.lock` with the project so builds resolve the same versions. If the project resolves another version, or a plugin that isn't in the table, `ycode flutter run` stops and names it with the supported versions. Plugins can bring in others: `flutter_secure_storage` uses `path_provider`, whose newest iOS implementation needs native build hooks, so pin `path_provider_foundation` 2.4.2 with it, and `geolocator` uses `package_info_plus`, so pin `package_info_plus` 9.0.1 with it. `webview_flutter_wkwebview` is the version `flutter pub add webview_flutter` resolves with each shell's Flutter, so pin `webview_flutter_wkwebview:3.23.0` with Flutter before 3.38 and `webview_flutter_wkwebview:3.27.2` with Flutter 3.47 and later; with Flutter 3.38 to 3.46, whose newest `webview_flutter_wkwebview` is older than 3.27, web views still need an app built on a Mac. `geolocator` 14.0.2 and `connectivity_plus` 7.3.2 can't be used in one app: their Linux implementations need different `dbus` versions. Only the plugins the app uses are registered and copied into `build\ycode\Runner.app`. For a development build of Ycode, build the shell archives using `tools/build-flutter-shells.sh` on a Mac and copy them next to the executable in a `flutter-shells` folder, or set `YCODE_FLUTTER_SHELLS` to their folder.

Firebase isn't in the shells, but an Xcode build of an app with `firebase_core` (5.2.0, Firebase iOS SDK 13.2.0 through Swift Package Manager) runs in Ycode: `Firebase.initializeApp()` configures apps from the bundle's `GoogleService-Info.plist` or from explicit `FirebaseOptions`, without the network (it works with `YCODE_NETWORK=off`), and Firebase's heartbeat storage persists in the app container between launches. `firebase_remote_config` (7.1.0) runs with in-app defaults: setting defaults and settings, `activate()`, and reading values work, while `fetch()` and real-time updates need Google's servers and aren't covered. The other FlutterFire plugins don't run yet (see [the feature checklist](simulator-features.md#system-services-and-native-plugins)).

Plugins that ask for permission need the usage descriptions iOS requires, such as `NSLocationWhenInUseUsageDescription` for `geolocator`, and `NSPhotoLibraryUsageDescription` and `NSCameraUsageDescription` for `image_picker`. As on iOS, an app that asks without one is stopped. A project without an `ios` folder can put them in `ios\Runner\Info.plist` by itself, which Ycode merges into the app's Info.plist:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>NSLocationWhenInUseUsageDescription</key>
  <string>Shows where you are.</string>
</dict>
</plist>
```

`permission_handler_apple` compiles in only the permissions an app turns on with `PERMISSION_*` macros (in a Mac build, in the Podfile or through the Info.plist keys its Swift package reads). The shells turn on the permissions Ycode simulates: camera, microphone, photos (including add-only), location (when in use and always), contacts, calendars, reminders, and notifications (`PERMISSION_CAMERA`, `PERMISSION_MICROPHONE`, `PERMISSION_PHOTOS`, `PERMISSION_PHOTOS_ADD_ONLY`, `PERMISSION_LOCATION`, `PERMISSION_CONTACTS`, `PERMISSION_EVENTS`, `PERMISSION_EVENTS_FULL_ACCESS`, `PERMISSION_REMINDERS`, and `PERMISSION_NOTIFICATIONS`). The others, such as speech recognition, Bluetooth, sensors, the media library, and app tracking, answer `denied`, or `permanentlyDenied` when requested, as in an app built without them. An app whose own build leaves out one of the turned-on permissions gets a real prompt in Ycode where its iOS build would answer `denied`.

Ycode also reports native build hooks, such as `objective_c` used by `path_provider_foundation` 2.6. For apps with other native plugins, other plugin versions, or build hooks, build a shell on a Mac and use `tools\flutter-ycode.ps1`:

1. On the Mac, build the shell. Current Xcode versions need iOS 15 and an arm64-only build, so use `xcodebuild` instead of `flutter build ios`:
   ```sh
   flutter build ios --simulator --debug --config-only
   xcodebuild -quiet -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 CODE_SIGN_IDENTITY=-
   ```
   Copy `build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app` to the PC, for example to `C:\dev\shells\Runner.app`. Rebuild it when you change the Flutter version, the `ios` folder, or a plugin with native code.
2. On Windows, from the project folder, run:
   ```powershell
   powershell -ExecutionPolicy Bypass -File C:\dev\Ycode\tools\flutter-ycode.ps1 -Shell C:\dev\shells\Runner.app -Ycode C:\dev\Ycode\target\release\ycode.exe
   ```
   The script builds the bundle with `flutter build bundle --debug`, copies the shell to `build\ycode\Runner.app` with the new Dart code and assets, and opens it in the preview. Pass `-Screenshot frame.png` to run headless and save the first frame instead. Set `YCODE_FLUTTER_SHELL` and `YCODE_EXE` to leave out `-Shell` and `-Ycode`.

### Hot reload and debugging

`ycode flutter run` builds and opens the app once. For hot reload, hot restart, breakpoints, `print` output, and DevTools, run the app with Flutter's own tools on the **Ycode** device instead. Ycode adds itself to Flutter as a custom device: the Windows installer and `ycode flutter install` do this for you, and you can do it yourself, or again after moving Ycode, with:

```powershell
ycode flutter setup-device
```

It turns on Flutter's custom devices (`enable-custom-devices` in Flutter's settings, as `flutter config --enable-custom-devices` does) and writes a device with the id `ycode` that runs this `ycode` executable to Flutter's `custom_devices.json` (`%APPDATA%\.flutter_custom_devices.json` on Windows, `~/.config/flutter/custom_devices.json` on macOS and Linux). Other custom devices stay as they are, and running it again replaces only the `ycode` entry. `ycode flutter setup-device --remove` takes the device out; the Windows uninstaller does this.

Then `flutter devices` lists **Ycode (mobile)**, and from the project folder:

```powershell
flutter run -d ycode
```

builds the app, opens it in the simulator window, and connects Flutter's debugger. Press `r` to hot reload: the app shows your edited code and keeps its state, such as the counter's value. Press `R` to hot restart from `main()`, and `q` to quit. `print` output and the app's log appear in the terminal.

In VS Code with the Flutter extension, pick **Ycode** in the device list at the right of the status bar (or run **Flutter: Select Device**), then press F5. Saving a Dart file hot reloads the app, breakpoints and `debugger()` stop it, `print` output appears in the Debug Console, and **Dart: Open DevTools** opens DevTools. **Ycode: Run Flutter App** does the same in one step (see [Use Ycode in Visual Studio Code](#use-ycode-in-visual-studio-code)). Set `YCODE_DEVICE_PROFILE` (in `launch.json`, `"env": { "YCODE_DEVICE_PROFILE": "iphone-se" }`) to pick the device.

How it works: Flutter builds the debug bundle (`build\flutter_assets`) and runs `ycode flutter device install`, which assembles `build\ycode\Runner.app` as `ycode flutter run` does, and then `ycode flutter device run`, which opens the app with Flutter's engine switches and prints its log, including the line `The Dart VM service is listening on http://127.0.0.1:…`. The app's VM service listens on that port of your computer, and Flutter connects to it to send code changes. Flutter's custom device builds a Linux-targeted debug bundle (`linux-x64` or `linux-arm64`). On Ycode, the supported native plugins use their iOS implementations.

The first hot reload can take longer because Dart compiles the code that rebuilds the widget tree. Automatic warm-up runs that code after the first frame and after a hot restart. On x86-64 Windows it is off by default because it can stall touch input for several seconds. Set `YCODE_FLUTTER_WARM_UP=1` to enable it, or `YCODE_FLUTTER_WARM_UP=0` to disable it on any host.

To test preview performance with Dart assertions disabled, set `YCODE_FLUTTER_DISABLE_ASSERTS=1` before launching. In a VS Code Flutter launch configuration, put it in `"env": { "YCODE_FLUTTER_DISABLE_ASSERTS": "1" }`. Only use this for performance comparisons or previews where you can skip assertion checks. Keep assertions enabled for your regular debug sessions.

Reload and restart times, measured on an Apple silicon Mac with a new `flutter create` counter: a hot reload of one edited file took about 1.4 to 2 s on Flutter 3.32.8 and a hot restart about 2.6 s (about 4 to 5 s from VS Code, which also restores breakpoints). Ycode on an x86-64 PC translates the app's ARM64 code, so they take several times longer there: on a 2019 Windows laptop (Core i7-9750H) a hot reload took about 4.5 s and a hot restart about 7.6 s.

### Build for the App Store

Ycode builds the release app the App Store takes, on Windows, without a Mac. It needs Flutter 3.50 or later and an app without plugins that have native iOS code. From the project folder:

```powershell
ycode flutter build ipa
```

Flutter compiles your Dart code and assets, and Ycode compiles the Dart code for iPhones with Flutter's iOS compiler, which it runs in its emulator (a few minutes on a laptop), adds the app icon from `ios\Runner\Assets.xcassets`, and puts the app together in `build\ycode-release\Runner.app`. The first build also downloads Flutter's iPhone engine (about 130 MB) once for your Flutter version.

To submit the app, it must be signed with your Apple Distribution certificate, which needs a paid Apple Developer Program membership. Set signing up once:

1. Run `ycode ios signing-request`. It writes a private key and a certificate signing request (`ycode-distribution.csr`) to Ycode's signing folder, `%LOCALAPPDATA%\Ycode\signing`. Keep the key private.
2. At [developer.apple.com](https://developer.apple.com/account/resources/certificates/add), choose **Apple Distribution**, upload the `.csr` file, and download the certificate (`.cer`) into the signing folder.
3. Register your app's bundle identifier (from `ios\Runner.xcodeproj`, or `com.example.<name>`) under **Identifiers**, then create an **App Store Connect** provisioning profile for it with that certificate under **Profiles**, and download it (`.mobileprovision`) into the signing folder.

From then on, `ycode flutter build ipa` signs the app and writes `build\ycode-release\<name>.ipa`, ready to upload to App Store Connect. It uses the profile for the app's bundle identifier and the certificate with its key, and signs with the profile's entitlements plus the project's `Runner.entitlements`, if it has one. A `.p12` file works instead of the `.cer` and key, with its password in the `YCODE_P12_PASSWORD` environment variable; `YCODE_SIGNING_DIR` picks another signing folder.

### Let an AI agent use the app

`ycode mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server: an AI coding agent such as Claude Code or GitHub Copilot can run your Flutter app in Ycode, look at it, read its accessibility tree, use it, and hot reload its own changes. Add it once, from your project folder:

```powershell
claude mcp add ycode -- ycode mcp
```

or, for VS Code's agent, in `.vscode\mcp.json`:

```json
{ "servers": { "ycode": { "command": "ycode", "args": ["mcp"] } } }
```

The agent then has these tools:

| Tool | What it does |
|---|---|
| `run_app` | Builds and starts the project with `flutter run -d ycode` (optionally another device profile, headless, or extra `flutter run` arguments) and waits for its first frame. The simulator window opens on your screen unless the agent asks for a headless run. |
| `screenshot` | The screen as an image sized in points, so its coordinates are the ones the input tools use. |
| `tap`, `swipe`, `type_text`, `press_keys` | Touches and keyboard input. |
| `get_ui_tree` | The app's accessibility tree, as VoiceOver and UI tests see it: one line per element with a short id, a role (button, text field, toggle, header, text, image, ...), its label, its value or on/off state, the point to tap, and its frame in points. `format: "json"` returns every field. |
| `tap_element` | Taps an element from the tree at its centre, by `label` (exact, ignoring case, else part of the label), by `id` from the latest `get_ui_tree`, or by `identifier`, optionally narrowed by `role` and `index`. An element below or above the screen, or a row of a long list that Flutter hasn't built yet, is scrolled into view first (`scroll: false` turns that off). If no element or more than one matches, it lists the candidates instead of tapping. |
| `perform_action` | Performs an accessibility action on an element as VoiceOver does, then reports what changed in the tree and what the app announced: `activate` (the element's default action, or a tap at its activation point when it has none), `increment` and `decrement` (sliders and steppers), `scroll` with a `direction`, `escape` (dismisses a dialog, menu, or anything with a dismiss action; no element needed), `custom` with the `name` of one of the element's custom actions (listed as `actions=[...]` in the tree), and `set_text` with the new `text` for a text field. |
| `scroll` | Scrolls a page `up`, `down`, `left`, `right`, `next`, or `previous`, as VoiceOver's three-finger swipes do: the named element's scroll view, or the first scrollable content on the screen. `down` shows what is further down. |
| `focus` | Moves VoiceOver's focus to a named element, or with `move: next` or `previous` (VoiceOver's swipe right and left), `first`, or `last` through the elements in reading order, and returns what VoiceOver would say. The app learns about it as it would from VoiceOver, so Flutter scrolls a focused element into view. |
| `get_announcements` | What the app announced to VoiceOver: `SemanticsService.announce`, live regions, and screen changes (`all: true` adds layout and scroll notifications). By default, only those since the last call. |
| `hot_reload`, `hot_restart` | Sends `r` or `R` to `flutter run` and returns its output. |
| `get_logs` | `flutter run`'s output: `print` output, exceptions, build errors. |
| `set_keyboard` | **I/O** > **Keyboard**: connects or disconnects the hardware keyboard or shows the on-screen keyboard, and lists the on-screen keyboard's keys with the points to tap them. |
| `open_url`, `press_home`, `open_app` | Deep links and the home screen. |
| `set_status_bar` | Overrides the status bar's time, network, and battery for clean screenshots, as `xcrun simctl status_bar override` does (`clear: true` removes the overrides first), and reports the overrides. See [Status bar](#status-bar). |
| `start_recording`, `stop_recording` | Records the screen to an MP4 or GIF (a path relative to the project, optionally with the device frame) and, when stopped, returns the file's path, length, frame count, and size. See [Record the screen](#record-the-screen). |
| `stop_app` | Quits the app and `flutter run`. |

For example, `get_ui_tree` on a small Flutter form returns:

```text
Screen 390 x 844 points. Each line: id, role, label, state, the point to tap (@), and the frame [x,y widthxheight].
e1 header "Semantics fixture" @ (195, 75) [109.9,61 170.2x28]
e2 text "Taps: 0" #tap-count @ (195, 136) [16,119 358x34]
e3 button "Add one" @ (195, 189) [16,165 358x48]
e5 text field "Name" @ (195, 313) [16,285 358x56]
e6 toggle "Accept terms" off @ (195, 369) [16,341 358x56]
```

and `tap_element` with `label: "Add one"` taps (195, 189). On a screen with a slider, `perform_action` with `label: "Volume"` and `action: "increment"` returns:

```text
increment on e10 adjustable: sent accessibilityIncrement.
Changes:
- e10 adjustable: value "50%" -> "60%"
- e11 text "Volume is 60": label "Volume is 50" -> "Volume is 60"
```

(the label is on a node around the slider, so the action goes to the slider inside it), and `activate` on a Save button that calls `SemanticsService.announce` adds lines such as `Announced #83 announcement: "Saved your changes"`. The tree comes from the accessibility elements Flutter's engine creates for its semantics tree (`Semantics` widgets and the labels Material widgets add), which iOS simulator builds of the engine always create, so reading it costs the app nothing until an agent asks. `#tap-count` is a `Semantics(identifier: ...)`. Ids number the elements in reading order and change when the screen does; labels are the stable way to name an element. Flutter keeps a few rows just outside a list's viewport in the tree as well; they show as `(off screen)` with an empty frame, and focusing or tapping one scrolls it into view. Apps that draw with UIKit's own views instead of Flutter don't have a tree in Ycode yet.

In VS Code, the Ycode extension does this for you: Copilot's agent mode gets the tools on its own (VS Code 1.101 or later), and **Ycode: Connect Claude Code** adds them to Claude Code. It needs the Ycode device in Flutter (`ycode flutter setup-device`, which the installer runs). The simulator connects back to `ycode mcp` on a local port with a one-time password, so other programs can't drive it.

## Use Ycode in Visual Studio Code

In VS Code 1.85 or later, open the Command Palette and run **Extensions: Install from VSIX…**. Select `ycode.vsix` from the same Ycode release. If the Windows installer already connected VS Code, you can open the Command Palette and run a Ycode command immediately. The extension finds standard installations and offers a file picker for custom locations.

- **Ycode: Run Flutter App** saves your files and debugs the workspace folder with `pubspec.yaml` (it asks when there are several) on the Ycode device with the Flutter extension, as F5 does after picking **Ycode** in the device list: saving a Dart file hot reloads, and breakpoints, the Debug Console, and DevTools work (see [Hot reload and debugging](#hot-reload-and-debugging)). It first runs `ycode flutter setup-device`, so the device always points at this Ycode. Without the Flutter extension it falls back to **Ycode: Run Flutter App in Terminal**. Set **Ycode: Device Profile** in the settings to run on another device, such as `iphone-se`.
- **Ycode: Run Flutter App in Terminal (No Hot Reload)** runs `ycode flutter run` on the project in a terminal named **Ycode**, which shows the build output and errors and opens the preview. Each run replaces the previous run's terminal.
- **Ycode: Add Ycode to Flutter Devices** runs `ycode flutter setup-device`.
- **Ycode: Build for the App Store (IPA)** runs `ycode flutter build ipa` on the project in a terminal (see [Build for the App Store](#build-for-the-app-store)), and **Ycode: Create Apple Signing Request** runs `ycode ios signing-request`.
- **Ycode: Connect Claude Code** registers `ycode mcp` with Claude Code for all your projects (`claude mcp add --scope user`), so Claude can run, see, and use the app (see [Let an AI agent use the app](#let-an-ai-agent-use-the-app)). In VS Code 1.101 or later, the extension also offers `ycode mcp` to Copilot's agent mode on its own: its tools appear in the chat's tool list with nothing to set up. Switch the chat to **Agent** mode and send a message first: VS Code starts MCP servers only once a chat session exists (otherwise **MCP: List Servers** reports "Cannot start an MCP server before the session runtime has been created"). Then ask, for example, "Use Ycode to run the Flutter app in this folder and show me a screenshot."
- **Ycode: Run Simulator Demo** opens the built-in interactive counter and verifies the connection.
- **Ycode: Open Flutter Project** opens the active Flutter workspace folder in Ycode. If the extension cannot identify a project, select a folder with `pubspec.yaml`.
- **Ycode: Preview iOS Simulator App** opens a folder picker for an existing `.app` and launches the simulator.

The commands run Ycode locally. To inspect process output, open the **Ycode** channel in VS Code’s **Output** panel. Use a trusted local workspace.

## Troubleshoot the Simulator

- If the bundle fails to load, check that it contains `Info.plist`, that its executable targets the iOS Simulator, and that it includes an ARM64 slice. Device IPAs use a different target.
- If launching from VS Code fails, use **Locate Executable…** or update **Ycode: Executable Path** in User Settings, then try `ycode preview` with the same bundle from a regular terminal.
- Ycode translates frequently run app code to your computer's native code, which makes apps several times faster on a Mac. If an app behaves differently than expected, run it again with the environment variable `YCODE_JIT=0` to interpret every instruction instead, and mention whether that changes the result when you report the issue.
- To compare translation cache sizes, set `YCODE_JIT_CACHE_MIB` in the launch environment. The default is 64 MiB. `YCODE_JIT_STATS=1` reports how often Ycode discarded translations because the cache filled. Use the same app, device profile, and launch settings when comparing runs.
- If rendering stops with an unsupported opcode or import, save the error text and include your Ycode build, operating system, and Flutter version when reporting the issue.

To run the automated counter check and save the two frames, see the [Flutter counter compatibility test](testing.md#flutter-counter-compatibility-test).
