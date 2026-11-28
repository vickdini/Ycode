# Ycode for Visual Studio Code

Run Flutter apps in Ycode's local iOS simulator on x86-64 Windows or Linux, open existing Flutter projects in Ycode, and run ARM64 iOS Simulator bundles in Ycode's preview window.

Install Ycode from the [GitHub releases](https://github.com/vickdini/Ycode/releases); the Windows installer also installs this extension. Open the Command Palette and choose:

- **Ycode: Run Flutter App** to build the Flutter app in the workspace and run it in Ycode. It saves your files, finds the folder with `pubspec.yaml` (and asks if the workspace has several), and runs `ycode flutter run` in a terminal named **Ycode**, where the build output and any errors stay visible. Set **Ycode: Device Profile** (`ycode.deviceProfile`) to run on another device, such as `iphone-se` or `ipad-pro-11`. No Mac is needed for apps without native iOS plugins.
- **Ycode: Run Simulator Demo** to check the installation.
- **Ycode: Open Flutter Project** to configure a project, or **Ycode: Preview iOS Simulator App** to open an existing bundle.

If Ycode is installed in a custom location, select its executable when prompted.
