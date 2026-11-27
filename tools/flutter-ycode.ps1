<#
.SYNOPSIS
Run a Flutter project's Dart code in Ycode on Windows, without a Mac at hand.

.DESCRIPTION
A debug iOS simulator app keeps the Dart code in
App.framework/flutter_assets/kernel_blob.bin, which doesn't depend on the host
that built it. This script builds the project's Flutter bundle with
`flutter build bundle --debug`, copies it into a copy of an app shell (a
Runner.app built once on a Mac with the same Flutter version), and opens the
copy in Ycode.

Rebuild the shell on a Mac when the Flutter version, the iOS project, or the
project's plugins with native code change. Dart and asset changes need only
this script.

.EXAMPLE
tools\flutter-ycode.ps1 -Project C:\dev\my_app -Shell C:\dev\shells\Runner.app
.EXAMPLE
tools\flutter-ycode.ps1 -Screenshot frame.png   # headless run that saves the first frame
#>
param(
    # The Flutter project folder, which holds pubspec.yaml.
    [string]$Project = ".",
    # A Runner.app built on a Mac; defaults to $env:YCODE_FLUTTER_SHELL, then <project>\ios-shell\Runner.app.
    [string]$Shell = $env:YCODE_FLUTTER_SHELL,
    # The Ycode executable; defaults to $env:YCODE_EXE, then ycode on PATH.
    [string]$Ycode = $(if ($env:YCODE_EXE) { $env:YCODE_EXE } else { "ycode" }),
    # Run headless and save the first frame here instead of opening the preview.
    [string]$Screenshot
)

$ErrorActionPreference = "Stop"
$Project = (Resolve-Path $Project).Path
if (-not (Test-Path (Join-Path $Project "pubspec.yaml"))) { throw "No pubspec.yaml in $Project." }
if (-not $Shell) { $Shell = Join-Path $Project "ios-shell\Runner.app" }
if (-not (Test-Path (Join-Path $Shell "Frameworks\App.framework\flutter_assets"))) {
    throw "No debug iOS simulator app shell at $Shell. Build Runner.app on a Mac and pass -Shell or set YCODE_FLUTTER_SHELL."
}

Push-Location $Project
try {
    flutter build bundle --debug
    if ($LASTEXITCODE) { throw "flutter build bundle failed." }

    $app = Join-Path $Project "build\ycode\Runner.app"
    $assets = Join-Path $app "Frameworks\App.framework\flutter_assets"
    # Mirror the shell, then lay the new Dart kernel and assets over its own,
    # keeping the shell's VM snapshots, which belong to its engine build.
    robocopy $Shell $app /MIR /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Copying the app shell failed." }
    robocopy (Join-Path $Project "build\flutter_assets") $assets /E /XF isolate_snapshot_data vm_snapshot_data .last_build_id /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Copying the Flutter bundle failed." }
    $global:LASTEXITCODE = 0

    if ($Screenshot) {
        & $Ycode simulate $app --screenshot $Screenshot
    } else {
        & $Ycode preview $app
    }
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
