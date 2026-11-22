# Ycode User Manual

Use Ycode to preview an existing ARM64 iOS Simulator app on x86-64 Windows or Linux, or to configure the iOS side of a Flutter project. Building a signed app for an iPhone uses a separate device build workflow.

## Get Ycode

Open the [Build Ycode runs](https://github.com/vickdini/Ycode/actions/workflows/build.yml), select a successful run, and download the artifact for your computer. Sign in to GitHub with access to the repository.

- On Windows, extract `ycode-windows-x64` and run `ycode.exe`.
- On Linux, extract the downloaded artifact, then run `tar -xzf ycode-linux-x64.tar.gz`. Open a terminal in that directory and run `./ycode`. Use a graphical desktop session to open the app or simulator window.

## Run an iOS Simulator App

1. Start Ycode and choose **Run iOS .app…**.
2. Select the complete simulator bundle, such as `Runner.app`. Keep its frameworks and assets inside the bundle.
3. Wait for the first frame, then click inside the simulator to send a touch. With the stock Flutter counter, click **+** to change the counter from `0` to `1`.

You can also launch the simulator from a terminal:

```powershell
.\ycode.exe preview "C:\path\to\Runner.app"
```

```sh
./ycode preview /path/to/Runner.app
```

The preview is experimental. Results vary by app, Flutter version, and plugin. For a sample, download `flutter-counter.zip` from the [Flutter counter fixture release](https://github.com/vickdini/Ycode/releases/tag/flutter-counter-fixture-3.32.8) and extract it. Preparing a new simulator bundle currently requires a compatible Flutter and Xcode toolchain on a local Mac. The preview itself runs locally on Windows or Linux with the prepared bundle.

## Open a Flutter Project

Choose the project folder containing `pubspec.yaml`. The desktop window shows the iOS bundle identifier, deployment target, and display name when the project has an `ios` directory. Use **Save display name** to update the project, then **Check toolchain** to diagnose the local device build setup. Follow the [Flutter device build instructions](../README.md#toolchain-and-cli) before choosing **Build release IPA**. To distribute an IPA, configure signing and provisioning for the target device or distribution channel.

For Tauri 2 device builds, follow the [Tauri setup](../README.md#tauri-2). On Windows, that build workflow runs in WSL. Local .NET MAUI device builds are still pending.

## Use Ycode in Visual Studio Code

The extension is available in this repository for development testing. Install VS Code 1.85 or later and enable the `code` command. From the Ycode checkout, start a VS Code Extension Development Host:

```powershell
code --extensionDevelopmentPath="$PWD/editors/vscode" "C:\path\to\your_flutter_project"
```

```sh
code --extensionDevelopmentPath="$PWD/editors/vscode" /path/to/your_flutter_project
```

In the new window, open **User Settings** and set **Ycode: Executable Path** to the full path to `ycode.exe` or `ycode`. Leave the setting empty if the executable is already on PATH. Open the Command Palette and run one of these commands:

- **Ycode: Open Flutter Project** opens the active Flutter workspace folder in Ycode. If the extension cannot identify a project, select a folder with `pubspec.yaml`.
- **Ycode: Preview iOS Simulator App** opens a folder picker for an existing `.app` and launches the simulator.

Both commands run Ycode locally and show process output in the VS Code task terminal. Use a trusted local workspace.

## Troubleshoot the Simulator

- If the bundle fails to load, check that it contains `Info.plist`, that its executable targets the iOS Simulator, and that it includes an ARM64 slice. Device IPAs use a different target.
- If launching from VS Code fails, check the executable path in User Settings and try `ycode preview` with the same bundle from a regular terminal.
- If rendering stops with an unsupported opcode or import, save the error text and include your Ycode build, operating system, and Flutter version when reporting the issue.

To run the automated counter check and save the two frames, see the [Flutter counter compatibility test](../README.md#flutter-counter-compatibility-test).
