# Ycode

Develop Flutter apps for iOS on Windows, Linux, or macOS, without Xcode or a Mac.

Ycode runs iOS simulator builds of apps on your computer. It executes the app's ARM64 code, provides the iOS system frameworks the app calls (UIKit, Foundation, Core Foundation, Grand Central Dispatch, the keychain, Core Location, and more), and draws its frames. For Flutter it adds what a development loop needs:

- **Run** your app with `flutter run -d ycode` or from VS Code, in a phone-sized window or headless.
- **Hot reload, hot restart, and breakpoints**, through Flutter's own tooling and the Dart debugger.
- **Device profiles**: iPhone SE to iPhone 16 Pro Max and iPads, with their screen sizes, safe areas, rotation, dark mode, text size, language, and time zone.
- **System features**: permission prompts, notifications and push payloads, simulated location and GPX routes, a photo library, deep and universal links, networking, the keychain, and the home screen and app lifecycle.
- **AI agents**: `ycode mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server, so Claude Code, GitHub Copilot, and other agents can run your app, see it, tap, type, and hot reload their changes.
- **App Store builds**: `ycode flutter build ipa` compiles the release app, its asset catalog, and its icon, and signs the IPA with your Apple distribution certificate, all without macOS.

> [!IMPORTANT]
> Ycode is an **early preview**. Many Flutter apps run, but not all: see [What works](#what-works). It isn't affiliated with or endorsed by Apple.

## Get started

Download the package for your system from [Releases](https://github.com/vickdini/Ycode/releases):

| System | Package |
|---|---|
| Windows 11 (x64) | `Ycode-Setup-x64.exe`: installs Ycode, its VS Code extension, and, if needed, Git and Flutter |
| Ubuntu and Debian (x64) | `ycode-linux-x64.deb` |
| Other Linux (x64) | `ycode-linux-x64.tar.gz` |
| macOS on Apple silicon | `ycode-macos.tar.gz` (also runs on Intel Macs, untested) |

Then, in a Flutter project:

```sh
ycode flutter setup-device   # once; the Windows installer does it for you
flutter run -d ycode
```

or pick **Ycode** in the device list of VS Code's Flutter extension and press F5. The [user manual](docs/user-manual.md) covers installation, the simulator window, device settings, debugging, App Store builds, and AI agents.

## What works

Flutter apps written in Dart run, along with these plugins, each checked by an automated test app:

| Plugin | Notes |
|---|---|
| `path_provider` | App container folders |
| `shared_preferences` | Kept across launches |
| `flutter_secure_storage` | Per-app keychain, kept across launches |
| `sqflite` | Real SQLite 3.54, kept across launches |
| `device_info_plus` | The simulated device's name, model, and identifier |
| `package_info_plus` | Name, identifier, version, and build number |
| `connectivity_plus` | Wi-Fi with host networking, none with `YCODE_NETWORK=off` |
| `permission_handler` | Camera, microphone, photos, location, contacts, calendar, and notifications |
| `url_launcher` | Including in-app Safari views |
| `geolocator` | Simulated positions, routes, and GPX files |
| `image_picker` | Simulated photo library |

Plugins with other native iOS code, such as camera, maps, Firebase, or web views, don't run yet. Ycode reports which plugins it can't load. [simulator-features.md](docs/simulator-features.md) is the detailed list of what works and what's missing, with how each item was verified.

All of these plugins also run when you launch a Flutter project from source with `ycode flutter run` or `flutter run -d ycode`, without a Mac: Ycode's simulator shells include their iOS code at the versions its tests use, such as `sqflite_darwin` 2.4.2 and `geolocator_apple` 2.4.3, and Ycode checks the versions Flutter resolved. See the [user manual](docs/user-manual.md#develop-a-flutter-app-on-windows) for the launcher and plugin requirements.

Speed depends on the computer. On an Apple silicon Mac, the Flutter counter app starts in about 11 seconds and hot reloads in under 2. On an x86-64 laptop (Intel Core i7-9750H) it starts in about 45 seconds and hot reloads in 6 to 12, because ARM64 code has to be translated; making that faster is ongoing work.

## How it works

Ycode loads the app's Mach-O executable and frameworks like iOS's dynamic loader, then runs the ARM64 code with an interpreter and a just-in-time translator to the host's own instructions. Calls into iOS system libraries land in Ycode's own implementations, written in Rust from Apple's public documentation and from observing apps, without copying Apple's code. A few system libraries that apps call heavily, such as SQLite, run as guest code built from their public sources. Flutter's engine renders through Ycode's software rasterizer.

`ycode flutter run` builds your Dart code with Flutter and places it in a prebuilt iOS app shell that ships with Ycode, with the Flutter engine for your Flutter version, which it downloads from Google's servers the first time.

## Build from source

```sh
cargo build --release --locked
```

See [Developing Ycode](docs/development.md) for prerequisites, tests, and how to contribute, and [Testing Ycode](docs/testing.md) for the fixture apps. Older build backends that drive third-party iOS cross-compilers are described in [Build backends](docs/build-backends.md).

## Support Ycode

If Ycode helps you, you can support its development through [GitHub Sponsors](https://github.com/sponsors/vickdini).

## License

Ycode is free software: you can redistribute it and modify it under the terms of the [GNU General Public License, version 3](LICENSE) or (at your option) any later version. It comes with no warranty. The code it adapts or ships from others is listed in [third-party notices](docs/third-party-notices.md).

Apple, iPhone, iPad, iOS, Xcode, and App Store are trademarks of Apple Inc. Flutter is a trademark of Google LLC. Ycode is an independent project and is not affiliated with, sponsored by, or endorsed by Apple or Google.
