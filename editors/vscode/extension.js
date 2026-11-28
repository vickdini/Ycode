const fs = require("node:fs/promises");
const { X_OK } = require("node:fs").constants;
const { spawn } = require("node:child_process");
const path = require("node:path");
const vscode = require("vscode");
const releases = "https://github.com/vickdini/Ycode/releases";

async function pickFolder(label, defaultUri, canSelectFiles = false) {
  const folders = await vscode.window.showOpenDialog({
    canSelectFiles,
    canSelectFolders: true,
    canSelectMany: false,
    defaultUri,
    openLabel: label,
  });
  return folders?.[0];
}

async function hasFile(folder, name) {
  try {
    const stat = await vscode.workspace.fs.stat(vscode.Uri.joinPath(folder, name));
    return (stat.type & vscode.FileType.File) !== 0;
  } catch (error) {
    if (error.code === "FileNotFound") return false;
    throw error;
  }
}

async function isExecutable(filename) {
  try {
    if (!(await fs.stat(filename)).isFile()) return false;
    await fs.access(filename, X_OK);
    return true;
  } catch {
    return false;
  }
}

async function resolveExecutable() {
  const config = vscode.workspace.getConfiguration("ycode");
  const configuredPath = config.get("executablePath");
  if (configuredPath && path.isAbsolute(configuredPath) && await isExecutable(configuredPath)) {
    return configuredPath;
  }
  if (!configuredPath) {
    const windows = process.platform === "win32";
    const filename = windows ? "ycode.exe" : "ycode";
    const directories = (process.env.PATH || "").split(path.delimiter);
    if (windows && process.env.LOCALAPPDATA) {
      directories.unshift(path.join(process.env.LOCALAPPDATA, "Programs", "Ycode"));
    } else if (process.platform === "linux") {
      directories.unshift("/usr/bin", "/usr/local/bin");
    }
    for (const directory of directories) {
      if (!path.isAbsolute(directory)) continue;
      const candidate = path.join(directory, filename);
      if (await isExecutable(candidate)) return candidate;
    }
  }

  const choice = await vscode.window.showWarningMessage(
    configuredPath
      ? "The configured Ycode executable could not be run."
      : "Install Ycode to open the simulator.",
    "Download Ycode",
    "Locate Executable…",
  );
  if (choice === "Download Ycode") {
    await vscode.env.openExternal(vscode.Uri.parse(releases));
  } else if (choice === "Locate Executable…") {
    const picked = await vscode.window.showOpenDialog({
      canSelectFiles: true,
      canSelectFolders: false,
      canSelectMany: false,
      openLabel: "Select Ycode Executable",
    });
    const executable = picked?.[0]?.fsPath;
    if (!executable) return;
    if (picked[0].scheme !== "file" || !await isExecutable(executable)) {
      throw new Error("Select a local, executable Ycode binary.");
    }
    await config.update("executablePath", executable, vscode.ConfigurationTarget.Global);
    return executable;
  }
}

async function launch(action, folder, output) {
  if (folder) {
    if (folder.scheme !== "file") {
      throw new Error("Choose a folder on this computer.");
    }
    const marker = action === "open" ? "pubspec.yaml" : "Info.plist";
    if (!(await hasFile(folder, marker))) {
      throw new Error(`Choose a folder that contains ${marker}.`);
    }
  }
  const executable = await resolveExecutable();
  if (!executable) return;
  const args = folder ? [action, folder.fsPath] : [action];
  const child = spawn(executable, args, { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  child.stdout.setEncoding("utf8").on("data", text => output.append(text));
  child.stderr.setEncoding("utf8").on("data", text => output.append(text));
  child.on("exit", code => {
    if (code) {
      output.appendLine(`Ycode exited with code ${code}.`);
      output.show(true);
    }
  });
  return new Promise((resolve, reject) => {
    child.once("spawn", () => resolve(child.pid));
    child.once("error", reject);
  });
}

// The workspace folder with pubspec.yaml: the active file's, the only one,
// or the one the user picks.
async function flutterFolder() {
  const active = activeFolder();
  if (active?.scheme === "file" && await hasFile(active, "pubspec.yaml")) return active;
  const candidates = [];
  for (const folder of vscode.workspace.workspaceFolders ?? []) {
    if (folder.uri.scheme === "file" && await hasFile(folder.uri, "pubspec.yaml")) candidates.push(folder);
  }
  if (candidates.length === 1) return candidates[0].uri;
  if (candidates.length > 1) {
    const picked = await vscode.window.showQuickPick(
      candidates.map(folder => ({ label: folder.name, description: folder.uri.fsPath, folder })),
      { placeHolder: "Choose the Flutter app to run in Ycode" },
    );
    return picked?.folder.uri;
  }
  return pickFolder("Run Flutter App", active);
}

let flutterTerminal;

// Runs `ycode flutter run` in a terminal, so the build output and errors
// stay visible. Each run replaces the previous run's terminal. This path has
// no hot reload or debugger; runFlutterApp uses it when the Dart extension
// is missing.
async function runFlutterAppInTerminal(folder) {
  folder ??= await flutterFolder();
  if (!folder) return;
  if (folder.scheme !== "file" || !(await hasFile(folder, "pubspec.yaml"))) {
    throw new Error("Choose a folder that contains pubspec.yaml.");
  }
  await vscode.workspace.saveAll(false);
  const executable = await resolveExecutable();
  if (!executable) return;
  const args = ["flutter", "run", folder.fsPath];
  const profile = vscode.workspace.getConfiguration("ycode").get("deviceProfile");
  if (profile) args.push("--device-profile", profile);
  flutterTerminal?.dispose();
  flutterTerminal = vscode.window.createTerminal({
    name: "Ycode",
    shellPath: executable,
    shellArgs: args,
    cwd: folder,
  });
  flutterTerminal.show(true);
}

// Runs `ycode flutter setup-device`, which adds Ycode to Flutter's custom
// devices (`flutter run -d ycode`) with this Ycode's path. It is quick and
// safe to repeat. Resolves to whether it succeeded.
async function setUpFlutterDevice(executable, output) {
  const child = spawn(executable, ["flutter", "setup-device"], { windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
  child.stdout.setEncoding("utf8").on("data", text => output.append(text));
  child.stderr.setEncoding("utf8").on("data", text => output.append(text));
  return new Promise(resolve => {
    child.once("error", error => {
      output.appendLine(`Could not run ${executable}: ${error.message}`);
      resolve(false);
    });
    child.once("exit", code => resolve(code === 0));
  });
}

// Debugs the app on the "ycode" Flutter device with the Dart extension, as
// F5 does after picking Ycode in the device list: saving a Dart file hot
// reloads, and breakpoints, the Debug Console, and DevTools work.
async function runFlutterApp(output) {
  const folder = await flutterFolder();
  if (!folder) return;
  if (folder.scheme !== "file" || !(await hasFile(folder, "pubspec.yaml"))) {
    throw new Error("Choose a folder that contains pubspec.yaml.");
  }
  if (!vscode.extensions.getExtension("Dart-Code.dart-code")) {
    vscode.window.showInformationMessage(
      "Install the Flutter extension (Dart-Code.flutter) for hot reload and debugging in Ycode. Running without them for now.",
    );
    return runFlutterAppInTerminal(folder);
  }
  const executable = await resolveExecutable();
  if (!executable) return;
  if (!(await setUpFlutterDevice(executable, output))) {
    output.show(true);
    throw new Error("Could not add Ycode to Flutter's devices; see the Ycode output.");
  }
  await vscode.workspace.saveAll(false);
  const profile = vscode.workspace.getConfiguration("ycode").get("deviceProfile");
  const workspaceFolder = vscode.workspace.getWorkspaceFolder(folder);
  const started = await vscode.debug.startDebugging(workspaceFolder, {
    type: "dart",
    name: "Flutter (Ycode)",
    request: "launch",
    cwd: folder.fsPath,
    program: path.join(folder.fsPath, "lib", "main.dart"),
    deviceId: "ycode",
    ...(profile ? { env: { YCODE_DEVICE_PROFILE: profile } } : {}),
  });
  if (!started) throw new Error("The Flutter debug session did not start.");
}

function activeFolder() {
  const activeFile = vscode.window.activeTextEditor?.document.uri;
  if (activeFile) {
    return vscode.workspace.getWorkspaceFolder(activeFile)?.uri;
  }
  const folders = vscode.workspace.workspaceFolders;
  return folders?.length === 1 ? folders[0].uri : undefined;
}

function activate(context) {
  const output = vscode.window.createOutputChannel("Ycode");
  context.subscriptions.push(output);
  const register = (command, handler) =>
    context.subscriptions.push(vscode.commands.registerCommand(command, async () => {
      try {
        return await handler();
      } catch (error) {
        vscode.window.showErrorMessage(`Ycode: ${error.message}`);
      }
    }));

  register("ycode.runFlutterApp", () => runFlutterApp(output));
  register("ycode.runFlutterAppInTerminal", () => runFlutterAppInTerminal());
  register("ycode.setUpFlutterDevice", async () => {
    const executable = await resolveExecutable();
    if (!executable) return;
    if (await setUpFlutterDevice(executable, output)) {
      vscode.window.showInformationMessage("Ycode is now a Flutter device. Pick Ycode in the device list in the status bar, then press F5.");
    } else {
      output.show(true);
      throw new Error("Could not add Ycode to Flutter's devices; see the Ycode output.");
    }
  });
  context.subscriptions.push(vscode.window.onDidCloseTerminal(terminal => {
    if (terminal === flutterTerminal) flutterTerminal = undefined;
  }));
  register("ycode.openFlutterProject", async () => {
    const active = activeFolder();
    const folder = active?.scheme === "file" && await hasFile(active, "pubspec.yaml")
      ? active
      : await pickFolder("Open Flutter Project", active);
    if (folder) await launch("open", folder, output);
  });
  register("ycode.previewIosApp", async () => {
    const folder = await pickFolder("Select Simulator App", activeFolder(), process.platform === "darwin");
    if (folder) await launch("preview", folder, output);
  });
  register("ycode.runSimulatorDemo", () => launch("preview", undefined, output));
}

module.exports = { activate };
