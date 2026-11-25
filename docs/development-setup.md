# Development setup: Windows PC and Mac

Ycode is developed on two machines. The Windows 11 PC is the main development and test machine. The Mac builds iOS fixtures and checks behavior against Apple's simulator, which only run on macOS.

## Roles

| Task | Windows PC | Mac |
|---|---|---|
| Write and build Ycode, unit tests, clippy | ✓ | ✓ |
| Run fixture tests on x86-64 Windows | ✓ | |
| Run fixture tests on x86-64 Linux (WSL 2) | ✓ | |
| Open and check the preview window | ✓ | ✓ |
| Build iOS fixture bundles (`flutter build ios`, Xcode) | | ✓ |
| Run probes on Apple's iOS simulator to confirm real behavior | | ✓ |
| Sign bundles with entitlements | | ✓ |

Producing simulator bundles directly on Windows and Linux is an open checklist item. Once it lands, the Mac is needed only for checks against Apple's simulator.

## Set up the Windows PC

1. Git for Windows is already installed. Install the GitHub CLI, then sign in to GitHub so the private repository and its release assets are reachable:
   ```powershell
   winget install --id GitHub.cli
   gh auth login
   ```
2. Clone the repository outside OneDrive and other synced folders. A synced folder can evict or rewrite files under Git and the build:
   ```powershell
   mkdir C:\dev
   cd C:\dev
   gh repo clone vickdini/Ycode
   ```
3. Check the toolchains. The Rust MSVC toolchain and Python 3.13 are already installed:
   ```powershell
   rustup show active-toolchain
   C:\Python313\python.exe --version
   ```
4. In WSL (Ubuntu 20.04), Rust is in `~/.cargo/bin` and Python 3.9 is installed as `python3.9`. The fixture tests need Python 3.9 or later. Clone the repository inside the Linux file system, such as `~/dev/Ycode`, not under `/mnt/c`, so builds stay fast.
5. Install Claude Code on the PC, open it in `C:\dev\Ycode`, and turn on Remote Control with `/remote-control`. Do the same in the Mac session, so the two sessions can message each other.
6. Build and run the unit tests:
   ```powershell
   cargo build --release --locked
   cargo test --release
   ```

## Get fixture bundles

Fixture bundles are prebuilt iOS simulator apps. They aren't in Git. The Mac builds them and uploads them as assets of the `flutter-counter-fixture-3.32.8` release. Download and extract them on the PC:

```powershell
mkdir target\fixtures-zips
gh release download flutter-counter-fixture-3.32.8 --dir target\fixtures-zips
```

Extract each zip into its own folder, such as `target\fixtures\counter\Runner.app`. The test scripts take the bundle path as an argument:

```powershell
python tests\flutter_counter.py target\release\ycode.exe target\fixtures\counter\Runner.app frames
python tests\flutter_counter.py target\release\ycode.exe target\fixtures\counter\Runner.app frames --device-profile iphone-se
```

`tests/run_fixtures.py` runs every fixture test that `.github/workflows/flutter-simulator.yml` runs, with the same arguments. It finds each bundle as `target/fixtures/<name>/Runner.app`, extracts missing ones from a folder of release zips, and skips fixtures it can't find:

```powershell
python tests\run_fixtures.py target\release\ycode.exe --zips target\fixtures-zips
python tests\run_fixtures.py target\release\ycode.exe --only counter traits
```

Runs go side by side, half the CPU cores at a time (at most 8), which cuts a full run from hours to under an hour. Use `--jobs 1` to run one at a time.

## Day-to-day workflow

1. Work on a branch on the PC. Build, run the unit tests and clippy, and run the affected fixture tests on Windows and in WSL.
2. Push the branch and open a pull request. When GitHub Actions is available, run the Flutter simulator workflow with the fixtures the change touches.
3. When a change needs a new or rebuilt fixture, ask the Mac session for it with a Remote Control message or a GitHub issue. Name the fixture source in `tests/fixtures/` and the expected result.
4. The Mac session builds the fixture with `tests/fixtures/build-fixtures.sh <name>` or the steps in the README. It checks the fixture on macOS and uploads the zip to the fixture release with `gh release upload … --clobber`. A fixture that changes the expected output of an existing test needs the test change merged at the same time.
5. Update `docs/simulator-features.md` in the same change, following its header rules, and record the host and fixture for each verification.

## Keep the Mac working

- Keep the repository in `~/Developer/Ycode`, outside iCloud Drive. iCloud evicted Git pack files when the repository was on the Desktop, and its file attributes break code signing for builds there.
- Build fixtures in a temporary folder outside synced folders, as `build-fixtures.sh` does.
- After an Xcode update, accept the license with `sudo xcodebuild -license accept`. Until then Git and the build tools stop working.
- Watch the disk. Xcode's DerivedData, simulator runtimes, and fixture build folders grow quickly. Delete finished agent worktrees and temporary fixture builds after merging.

## Move the remaining Mac-only pieces

1. Restore GitHub Actions billing, or make the repository public, so every pull request runs the Windows and Linux fixture tests automatically.
2. Track the checklist item for producing simulator bundles on Windows and Linux. Until it lands, new fixtures come from the Mac.
