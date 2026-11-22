const path = require("node:path");
const vscode = require("vscode");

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

async function launch(action, folder, name) {
  if (!folder) return;
  if (folder.scheme !== "file") {
    throw new Error("Choose a folder on this computer.");
  }
  const marker = action === "open" ? "pubspec.yaml" : "Info.plist";
  if (!(await hasFile(folder, marker))) {
    throw new Error(`Choose a folder that contains ${marker}.`);
  }
  const configuredPath = vscode.workspace.getConfiguration("ycode").get("executablePath");
  if (configuredPath && !path.isAbsolute(configuredPath)) {
    throw new Error("Set Ycode: Executable Path to an absolute path in User Settings.");
  }
  const executable = configuredPath || (process.platform === "win32" ? "ycode.exe" : "ycode");
  await vscode.tasks.executeTask(
    new vscode.Task(
      { type: "ycode", action },
      vscode.TaskScope.Global,
      name,
      "Ycode",
      new vscode.ProcessExecution(executable, [action, folder.fsPath]),
      [],
    ),
  );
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
  const register = (command, handler) =>
    context.subscriptions.push(vscode.commands.registerCommand(command, async () => {
      try {
        await handler();
      } catch (error) {
        vscode.window.showErrorMessage(`Ycode: ${error.message}`);
      }
    }));

  register("ycode.openFlutterProject", async () => {
    const active = activeFolder();
    const folder = active?.scheme === "file" && await hasFile(active, "pubspec.yaml")
      ? active
      : await pickFolder("Open Flutter Project", active);
    await launch("open", folder, "Open Flutter Project");
  });
  register("ycode.previewIosApp", async () => {
    const folder = await pickFolder("Select Simulator App", activeFolder(), process.platform === "darwin");
    await launch("preview", folder, "Preview iOS Simulator App");
  });
}

module.exports = { activate };
