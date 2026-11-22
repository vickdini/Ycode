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
