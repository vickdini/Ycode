# Build backends

Before its own release pipeline (`ycode flutter build ipa`, see the [user manual](user-manual.md#build-for-the-app-store)), Ycode built iOS release packages through third-party cross-compilers. These backends still work and are documented here.

## Flutter

From the Ycode source directory, launch the setup window with `cargo run --locked`.
Choose the folder that contains `pubspec.yaml` or open it directly:

```sh
cargo run --locked -- open "/path/to/flutter/project"
```

The window shows the Runner project, bundle identifiers and deployment targets declared in its build settings, and the display name from `ios/Runner/Info.plist`. **Save display name** applies that edit to the project. **Check toolchain** and **Build release IPA** stream the backend output in the window. If the project has no `ios/` folder, add the Flutter iOS platform before building.

The desktop version needs a graphical session. On Debian or Ubuntu, install `pkg-config libgl1-mesa-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev` to build and run from source. The folder picker uses the desktop file chooser, and the path field can also open a project directly.

### Toolchain and CLI

1. Install Flutter and follow the [xcross installation instructions](https://github.com/arxdeus/xcross#installation) for your OS and architecture.
2. Follow the [xcross setup instructions](https://github.com/arxdeus/xcross#quick-start) to configure its local Swift/LLVM toolchain and import the iOS SDK from an Apple Xcode archive. The SDK is extracted locally. You do not need to run the Xcode application.
3. Build Ycode with `cargo build --release --locked`. Run the resulting `target/release/ycode` executable (`target/release/ycode.exe` on Windows), or run the following from the Ycode source directory:

   ```sh
   cargo run --locked -- doctor "/path/to/flutter/project"
   cargo run --locked -- build "/path/to/flutter/project"
   ```

   The path must contain `pubspec.yaml`. If needed, set `YCODE_XCROSS` to the path of your xcross executable.

The build command requests an ARM64 iOS device release IPA. Packaging and distribution signing are separate. The backend's build IPA uses ad-hoc signing and may need to be re-signed with appropriate Apple credentials and provisioning before device installation or App Store submission. Project and plugin compatibility depends on the backend. See the [xcross documentation](https://github.com/arxdeus/xcross#flutter).

## Tauri 2

The Tauri backend runs on Linux. On Windows, run Ycode and its dependencies inside a local WSL2 Linux distribution. Use a Tauri 2 project with `src-tauri/Cargo.toml`, a mobile library target, and `src-tauri/tauri.conf.json`.

1. Install Swift, Clang, `llvm-ar`, Bash, and Rust. Run `rustup target add aarch64-apple-ios` in the project's toolchain. Install the frontend dependencies with the project's package manager.
2. Install [xtool](https://github.com/xtool-org/xtool) and its Darwin Swift SDK from your Apple SDK archive. Put `xtool` on PATH and set `YCODE_IOS_SDK_BUNDLE` to the absolute path of the installed `darwin.artifactbundle` containing `Developer/Platforms/iPhoneOS.platform`.
3. Put the [tauri-xtool helper](https://gitlab.com/to-be-continuous/tauri/-/tree/main/tools/tauri-xtool) on PATH. From the helper checkout, you can package it as a Python zipapp:

   ```sh
   mkdir -p "$HOME/.local/bin"
   python3 -m zipapp tools/tauri-xtool -m tauri_xtool.cli:main \
     -p '/usr/bin/env python3' -o "$HOME/.local/bin/tauri-xtool"
   export PATH="$HOME/.local/bin:$PATH"
   ```

4. From the Ycode source directory, run:

   ```sh
   cargo run --locked -- doctor "/path/to/tauri/project"
   cargo run --locked -- build "/path/to/tauri/project"
   ```

Ycode runs the frontend build hook, compiles the Rust static library for ARM64 iOS, generates a SwiftPM app, and prints the IPA path under `src-tauri/gen/ycode-ios/`. The output requires signing and provisioning for distribution. Plugin and resource compatibility follow the [upstream Tauri cross-build pipeline](https://to-be-continuous.gitlab.io/doc/ref/tauri/#ios-without-a-mac-ios-builder-xtool).

## .NET MAUI

A local MAUI iOS backend is still missing. Passing a MAUI app's `.csproj` reports the limitation instead of starting a remote build. Microsoft's supported iOS workload requires Apple's build tools on macOS. Supporting MAUI locally would require a substitute for its iOS build tasks and validation against representative apps and devices. [Microsoft's iOS build requirements](https://learn.microsoft.com/en-us/dotnet/maui/ios/pair-to-mac)

## Verification

The Rust launcher can be tested independently of the iOS toolchain. Real IPA builds require a compatible iOS SDK, a configured backend, and a compatible input project.
