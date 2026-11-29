# Ycode for Visual Studio Code

Run Flutter apps in Ycode's local iOS simulator on x86-64 Windows or Linux, open existing Flutter projects in Ycode, and run ARM64 iOS Simulator bundles in Ycode's preview window.

Install Ycode from the [GitHub releases](https://github.com/vickdini/Ycode/releases); the Windows installer also installs this extension. Open the Command Palette and choose:

- **Ycode: Run Flutter App** to debug the Flutter app in the workspace in Ycode with hot reload. It saves your files, finds the folder with `pubspec.yaml` (and asks if the workspace has several), makes sure Ycode is one of Flutter's devices (`ycode flutter setup-device`), and starts a Flutter debug session on the **Ycode** device with the Flutter extension (Dart-Code.flutter). Saving a Dart file then hot reloads the app with its state kept; breakpoints, `debugger()`, the Debug Console (`print` output), hot restart, and DevTools work as on any Flutter device. You can also pick **Ycode** in the Flutter extension's device list in the status bar and press F5. Set **Ycode: Device Profile** (`ycode.deviceProfile`) to run on another device, such as `iphone-se` or `ipad-pro-11`. No Mac is needed for apps without native iOS plugins.
- **Ycode: Run Flutter App in Terminal (No Hot Reload)** to run `ycode flutter run` in a terminal named **Ycode**, where the build output and any errors stay visible. **Ycode: Run Flutter App** uses this when the Flutter extension isn't installed.
- **Ycode: Add Ycode to Flutter Devices** to run `ycode flutter setup-device` again, for example after moving Ycode.
- **Ycode: Build for the App Store (IPA)** to build, and with your Apple certificate and profile in Ycode's signing folder sign, the release app App Store Connect takes, without a Mac; **Ycode: Create Apple Signing Request** starts the certificate setup.
- **Ycode: Connect Claude Code** to give Claude Code tools to run, see, tap, type in, and hot reload your app (`ycode mcp`). In VS Code 1.101 or later, Copilot's agent mode gets the same tools from this extension automatically.
- **Ycode: Run Simulator Demo** to check the installation.
- **Ycode: Open Flutter Project** to configure a project, or **Ycode: Preview iOS Simulator App** to open an existing bundle.

If Ycode is installed in a custom location, select its executable when prompted.
