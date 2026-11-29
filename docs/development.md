# Developing Ycode

Ycode is a Rust program. It builds and runs on Windows, Linux, and macOS. Only building new iOS fixture apps and comparing behavior with Apple's Simulator need a Mac with Xcode.

## Build

1. Install Rust with [rustup](https://rustup.rs). On Windows, use the MSVC toolchain.
2. On Debian or Ubuntu, install the libraries the window needs:
   ```sh
   sudo apt install pkg-config libgl1-mesa-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev
   ```
3. Clone the repository outside OneDrive, iCloud Drive, and other synced folders. Synced folders can evict or rewrite files under Git and the build, and on a Mac their file attributes break code signing.
4. Build and test:
   ```sh
   cargo build --release --locked
   cargo test --release --locked
   cargo clippy --release --locked --all-targets
   ```

## Fixture tests

The fixture tests run prebuilt iOS simulator apps, from [tests/fixtures](../tests/fixtures), in Ycode and check what they render. They need Python 3.9 or later. See [Testing Ycode](testing.md) for what each one checks.

The bundles aren't in Git. Either download them from the `flutter-counter-fixture-3.32.8` release and extract each zip into its own folder, such as `target/fixtures/counter/Runner.app`:

```sh
gh release download flutter-counter-fixture-3.32.8 --repo vickdini/Ycode --dir target/fixtures-zips
```

or, on a Mac with Xcode and Flutter, build them with [build-fixtures.sh](../tests/fixtures/build-fixtures.sh):

```sh
tests/fixtures/build-fixtures.sh counter sqflite
```

[run_fixtures.py](../tests/run_fixtures.py) runs every fixture test with the arguments the CI workflow uses. It finds each bundle as `target/fixtures/<name>/Runner.app`, extracts missing ones from a folder of release zips, and skips fixtures it can't find:

```sh
python3 tests/run_fixtures.py target/release/ycode --zips target/fixtures-zips
python3 tests/run_fixtures.py target/release/ycode --only counter traits
```

Runs go side by side, half the CPU cores at a time (at most 8). Use `--jobs 1` to run one at a time.

## Making a change

1. Work on a branch. Build, run the unit tests and clippy, and run the fixture tests your change touches.
2. Update [simulator-features.md](simulator-features.md) in the same change, following the rules at its top, and record the host and fixture for each verification.
3. A change that needs a new fixture adds its source under `tests/fixtures/`, a step in `build-fixtures.sh`, a test script in `tests/`, and a line in `run_fixtures.py`.
4. Open a pull request. The CI workflows run the unit tests on Windows, Linux, and macOS and the fixture tests on x86-64 Windows and Linux.

## Rules for iOS code

Ycode implements iOS system behavior from Apple's public documentation and from observing apps, never from Apple's SDK or Xcode files. Don't copy or paraphrase Apple headers, `.tbd` stubs, or other SDK contents into the repository. Building fixture apps with Xcode is fine; the apps are test inputs, and their bundles aren't committed.

## Tips for the Mac

- After an Xcode update, accept its license with `sudo xcodebuild -license accept`. Until then Git and the build tools stop working.
- Xcode's DerivedData, simulator runtimes, and fixture build folders grow quickly. Delete them after use.
