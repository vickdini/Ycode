#!/bin/zsh
# Builds the launcher shells that `ycode flutter run` combines with a Flutter
# engine and a project's flutter_assets, as release assets:
#
#   flutter-shell-classic.zip  Flutter before 3.38 (application delegate)
#   flutter-shell-scene.zip    Flutter 3.38 and later (UIKit scenes)
#   flutter-shell-{classic,scene}-plugins.zip
#                              corresponding shells with native plugins
#   flutter-shell-scene-release.zip
#                              the scene shell for iPhones and iPads, which
#                              `ycode flutter build ipa` makes App Store builds
#                              from (release Flutter 3.50 and later)
#
# Each simulator shell holds Runner.app with a generic Runner executable,
# the debug App.framework placeholder, and a default Info.plist.
# Flutter.framework is left out: Ycode downloads the one for each engine
# revision. Needs macOS with Xcode's iOS simulator SDK. The shells link against
# Flutter.framework's Objective-C classes only, so a shell built against one
# Flutter version serves every engine of its generation.
#
# Usage: tools/build-flutter-shells.sh [output-dir]
#   YCODE_FLUTTER_CLASSIC  bin directory of a Flutter before 3.38 (default: flutter on PATH)
#   YCODE_FLUTTER_SCENE    bin directory of a Flutter 3.38 or later
#                          (default: ~/Developer/flutter-3.50/flutter/bin)
set -e
REPO=${0:A:h:h}
SRC=$REPO/tools/flutter-shell
OUT=${${1:-$REPO/target/flutter-shells}:A}
CLASSIC=${YCODE_FLUTTER_CLASSIC:-${$(command -v flutter):h}}
SCENE=${YCODE_FLUTTER_SCENE:-$HOME/Developer/flutter-3.50/flutter/bin}
SDK=$(xcrun --sdk iphonesimulator --show-sdk-path)
TARGET=arm64-apple-ios15.0-simulator
mkdir -p $OUT
WORK=$(mktemp -d /private/tmp/ycode-flutter-shells.XXXXXX)
trap 'rm -rf $WORK' EXIT

plist() {
  # name, then key and string value pairs
  local file=$1; shift
  {
    print '<?xml version="1.0" encoding="UTF-8"?>'
    print '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    print '<plist version="1.0">\n<dict>'
    while (( $# )); do print "\t<key>$1</key>\n\t<string>$2</string>"; shift 2; done
    print '</dict>\n</plist>'
  } > $file
}

# The native plugins in the plugins shells: package, version, the folder of its
# iOS code (ios or darwin), and its plugin class. These are the versions of
# Ycode's Xcode-built fixtures (tests/fixtures/build-fixtures.sh). Ycode reads
# them from each shell's YcodeFlutterShell.json and registers only the plugins
# a project resolves at exactly these versions. A version written
# <classic>/<scene> differs between the shells: webview_flutter_wkwebview is
# what `flutter pub add webview_flutter` resolves with each shell's Flutter
# (webview_flutter 4.13.1 with Flutter 3.32, 4.14.1 with Flutter 3.50).
PLUGINS=(
  "connectivity_plus 7.3.2 ios ConnectivityPlusPlugin"
  "device_info_plus 12.4.0 ios FPPDeviceInfoPlusPlugin"
  "flutter_secure_storage_darwin 0.3.2 darwin FlutterSecureStorageDarwinPlugin"
  "geolocator_apple 2.4.3 darwin GeolocatorPlugin"
  "image_picker_ios 0.8.13 ios FLTImagePickerPlugin"
  "package_info_plus 9.0.1 ios FPPPackageInfoPlusPlugin"
  "path_provider_foundation 2.4.2 darwin PathProviderPlugin"
  "permission_handler_apple 9.6.5 ios PermissionHandlerPlugin"
  "shared_preferences_foundation 2.5.4 darwin SharedPreferencesPlugin"
  "sqflite_darwin 2.4.2 darwin SqflitePlugin"
  "url_launcher_ios 6.3.4 ios URLLauncherPlugin"
  "webview_flutter_wkwebview 3.23.0/3.27.2 darwin WebViewFlutterPlugin"
)
# permission_handler_apple compiles in only the permissions an app enables with
# PERMISSION_* macros. The shells enable the ones Ycode models (see
# docs/user-manual.md); the others answer denied, as in an app that leaves
# them out.
PERMISSION_HANDLER_FLAGS=(-DPERMISSION_CAMERA=1 -DPERMISSION_MICROPHONE=1
  -DPERMISSION_PHOTOS=1 -DPERMISSION_PHOTOS_ADD_ONLY=1 -DPERMISSION_LOCATION=1
  -DPERMISSION_CONTACTS=1 -DPERMISSION_EVENTS=1 -DPERMISSION_EVENTS_FULL_ACCESS=1
  -DPERMISSION_REMINDERS=1 -DPERMISSION_NOTIFICATIONS=1)

# Builds one plugin as Frameworks/<package>.framework from its Swift Package
# Manager sources, and sets ENTRY to its YcodeFlutterShell.json entry.
build_plugin() {
  local app=$1 slice=$2 name=$3 version=$4 platform=$5 class=$6
  local package=${PUB_CACHE:-$HOME/.pub-cache}/hosted/pub.dev/$name-$version
  local sources=$package/$platform/$name/Sources/$name
  local framework=$app/Frameworks/$name.framework
  [[ -d $sources ]] || "$CLASSIC/dart" pub cache add "$name" --version "$version"
  mkdir -p "$framework" "$app/PluginLicenses"
  local runtime_class=$class
  local -a swift=("$sources"/**/*.swift(N)) objc=("$sources"/**/*.m(N))
  if (( ${#swift} )); then
    SDKROOT=$SDK xcrun swiftc -emit-library -emit-objc-header-path "$WORK/$name-Swift.h" \
      -module-cache-path "$WORK/module-cache" -target "$TARGET" -sdk "$SDK" -F "$slice" \
      -module-name "$name" -Xlinker -install_name -Xlinker "@rpath/$name.framework/$name" \
      -o "$framework/$name" "${swift[@]}"
    # A Swift class's Objective-C runtime name is its mangled name.
    runtime_class=$(grep -B1 "^@interface $class " "$WORK/$name-Swift.h" | sed -n 's/^SWIFT_CLASS("\(.*\)")$/\1/p')
    [[ -n $runtime_class ]] || { print -u2 "No Objective-C class $class in $name"; return 1; }
  else
    # CocoaPods' prefix header imports UIKit, which some plugin headers need.
    local -a flags=(-include UIKit/UIKit.h -I "$sources") headers=("$sources"/**/*.h(N:h))
    for dir in ${(u)headers}; do flags+=(-I "$dir"); done
    [[ $name == permission_handler_apple ]] && flags+=($PERMISSION_HANDLER_FLAGS)
    [[ $name == sqflite_darwin ]] && flags+=(-lsqlite3)
    # -O0 as in a Debug build, which the debug apps these shells make are.
    # Optimized builds run too: tests/run_fixtures.py runs the <fixture>-os
    # builds from tests/fixtures/build-fixtures.sh.
    xcrun clang -target $TARGET -isysroot $SDK -fobjc-arc -fmodules \
      -fmodules-cache-path="$WORK/module-cache" -O0 -w -dynamiclib -F "$slice" \
      -framework Flutter -framework Foundation -framework UIKit "${flags[@]}" \
      -install_name "@rpath/$name.framework/$name" -o "$framework/$name" "${objc[@]}"
  fi
  plist "$framework/Info.plist" CFBundleExecutable "$name" \
    CFBundleIdentifier "dev.flutter.$name" CFBundlePackageType FMWK \
    CFBundleShortVersionString "$version" CFBundleVersion "$version"
  cp "$package/LICENSE" "$app/PluginLicenses/$name.txt"
  [[ -f $package/$platform/FMDB_LICENSE.txt ]] && cp "$package/$platform/FMDB_LICENSE.txt" "$app/PluginLicenses/$name-FMDB.txt"
  codesign --force --sign - "$framework" >/dev/null 2>&1
  ENTRY="\"$name\": {\"version\": \"$version\", \"class\": \"$runtime_class\", \"registrar\": \"$class\"}"
}

build_shell() {
  local kind=$1 bin=$2 variant=${3:-$1}
  "$bin/flutter" precache --ios >/dev/null
  local root=${bin:h}
  local slice=$root/bin/cache/artifacts/engine/ios/Flutter.xcframework/ios-arm64_x86_64-simulator
  [[ -d $slice/Flutter.framework ]] || { print -u2 "No Flutter.framework in $slice"; return 1; }
  local version=$("$bin/flutter" --version --machine | python3 -c 'import json,sys; print(json.load(sys.stdin)["frameworkVersion"])')
  local app=$WORK/$variant/Runner.app
  mkdir -p $app/Frameworks/App.framework
  # The Runner links each plugin weakly, so Ycode can leave out the ones an
  # app doesn't use, and registers the ones Info.plist lists.
  local -a plugin_flags=() entries=()
  if [[ $variant == *-plugins ]]; then
    plugin_flags=(-F "$app/Frameworks")
    for line in $PLUGINS; do
      local fields=(${=line})
      local versions=(${(s:/:)fields[2]})
      fields[2]=${versions[$([[ $kind == scene ]] && print ${#versions} || print 1)]}
      build_plugin "$app" "$slice" $fields
      entries+=("$ENTRY")
      plugin_flags+=(-weak_framework $fields[1])
    done
  fi
  xcrun clang -target $TARGET -isysroot $SDK -fobjc-arc -O2 -F $slice \
    -framework Flutter -framework UIKit -framework Foundation \
    "${plugin_flags[@]}" \
    -Wl,-rpath,@executable_path/Frameworks -o $app/Runner $SRC/$kind.m
  xcrun clang -target $TARGET -isysroot $SDK -dynamiclib \
    -install_name @rpath/App.framework/App -o $app/Frameworks/App.framework/App $SRC/app_stub.c
  plist $app/Frameworks/App.framework/Info.plist \
    CFBundleDevelopmentRegion en CFBundleExecutable App CFBundleIdentifier io.flutter.flutter.app \
    CFBundleInfoDictionaryVersion 6.0 CFBundleName App CFBundlePackageType FMWK \
    CFBundleShortVersionString 1.0 CFBundleSignature '????' CFBundleVersion 1.0 MinimumOSVersion 15.0
  plist $app/Info.plist \
    CFBundleDevelopmentRegion en CFBundleExecutable Runner CFBundleIdentifier com.example.ycodeShell \
    CFBundleInfoDictionaryVersion 6.0 CFBundleName Runner CFBundleDisplayName Runner \
    CFBundlePackageType APPL CFBundleShortVersionString 1.0.0 CFBundleVersion 1 MinimumOSVersion 15.0
  if [[ $kind == scene ]]; then
    plutil -insert UIApplicationSceneManifest -json '{"UIApplicationSupportsMultipleScenes":false,"UISceneConfigurations":{"UIWindowSceneSessionRoleApplication":[{"UISceneClassName":"UIWindowScene","UISceneConfigurationName":"flutter","UISceneDelegateClassName":"SceneDelegate"}]}}' $app/Info.plist
  fi
  print "{\"kind\": \"$variant\", \"builtWithFlutter\": \"$version\", \"plugins\": {${(j:, :)entries}}}" > $app/YcodeFlutterShell.json
  codesign --force --sign - $app/Frameworks/App.framework >/dev/null 2>&1
  codesign --force --sign - $app >/dev/null 2>&1
  rm -f $OUT/flutter-shell-$variant.zip
  (cd $WORK/$variant && ditto -c -k --norsrc --noextattr --noqtn --keepParent Runner.app $OUT/flutter-shell-$variant.zip)
  print "built $OUT/flutter-shell-$variant.zip with Flutter $version"
}

# The device shell: the same launcher linked against the ios-release engine,
# Flutter's template launch screen compiled, and the keys Xcode adds to a
# device build's Info.plist (the App Store checks the SDK and Xcode versions).
# It is unsigned: Ycode signs the finished app.
build_release_shell() {
  local bin=$1 root=${1:h}
  "$bin/flutter" precache --ios >/dev/null
  local slice=$root/bin/cache/artifacts/engine/ios-release/Flutter.xcframework/ios-arm64
  [[ -d $slice/Flutter.framework ]] || { print -u2 "No Flutter.framework in $slice"; return 1; }
  local version=$("$bin/flutter" --version --machine | python3 -c 'import json,sys; print(json.load(sys.stdin)["frameworkVersion"])')
  local device_sdk=$(xcrun --sdk iphoneos --show-sdk-path)
  local sdk_version=$(xcrun --sdk iphoneos --show-sdk-version)
  local sdk_build=$(xcrun --sdk iphoneos --show-sdk-build-version)
  local xcode=(${(f)"$(xcodebuild -version)"})
  local xcode_version=${xcode[1]#Xcode } xcode_build=${xcode[2]#Build version }
  local parts=(${(s:.:)xcode_version} 0 0)
  local dtxcode=$(printf '%d%d%d' $parts[1] $parts[2] $parts[3])
  (( ${#dtxcode} < 4 )) && dtxcode=0$dtxcode
  local app=$WORK/scene-release/Runner.app
  mkdir -p $app/Base.lproj
  xcrun clang -target arm64-apple-ios15.0 -isysroot $device_sdk -fobjc-arc -O2 -F $slice \
    -framework Flutter -framework UIKit -framework Foundation \
    -Wl,-rpath,@executable_path/Frameworks -o $app/Runner $SRC/scene.m
  xcrun ibtool --compile $app/Base.lproj/LaunchScreen.storyboardc \
    --minimum-deployment-target 15.0 --target-device iphone --target-device ipad \
    $root/packages/flutter_tools/templates/app/ios.tmpl/Runner/Base.lproj/LaunchScreen.storyboard
  plist $app/Info.plist \
    CFBundleDevelopmentRegion en CFBundleExecutable Runner CFBundleIdentifier com.example.ycodeShell \
    CFBundleInfoDictionaryVersion 6.0 CFBundleName Runner CFBundleDisplayName Runner \
    CFBundlePackageType APPL CFBundleShortVersionString 1.0.0 CFBundleVersion 1 MinimumOSVersion 15.0 \
    CFBundleSignature '????' UILaunchStoryboardName LaunchScreen \
    BuildMachineOSBuild "$(sw_vers -buildVersion)" DTCompiler com.apple.compilers.llvm.clang.1_0 \
    DTPlatformBuild $sdk_build DTPlatformName iphoneos DTPlatformVersion $sdk_version \
    DTSDKBuild $sdk_build DTSDKName iphoneos$sdk_version DTXcode $dtxcode DTXcodeBuild $xcode_build
  plutil -insert CFBundleSupportedPlatforms -json '["iPhoneOS"]' $app/Info.plist
  plutil -insert LSRequiresIPhoneOS -bool YES $app/Info.plist
  plutil -insert UIDeviceFamily -json '[1,2]' $app/Info.plist
  plutil -insert UIRequiredDeviceCapabilities -json '["arm64"]' $app/Info.plist
  plutil -insert UIApplicationSceneManifest -json '{"UIApplicationSupportsMultipleScenes":false,"UISceneConfigurations":{"UIWindowSceneSessionRoleApplication":[{"UISceneClassName":"UIWindowScene","UISceneConfigurationName":"flutter","UISceneDelegateClassName":"SceneDelegate"}]}}' $app/Info.plist
  print -n 'APPL????' > $app/PkgInfo
  print "{\"kind\": \"scene-release\", \"builtWithFlutter\": \"$version\", \"xcode\": \"$xcode_version\", \"sdk\": \"iphoneos$sdk_version\"}" > $app/YcodeFlutterShell.json
  rm -f $OUT/flutter-shell-scene-release.zip
  (cd $WORK/scene-release && ditto -c -k --norsrc --noextattr --noqtn --keepParent Runner.app $OUT/flutter-shell-scene-release.zip)
  print "built $OUT/flutter-shell-scene-release.zip with Flutter $version, Xcode $xcode_version, iphoneos$sdk_version"
}

build_shell classic $CLASSIC
build_shell scene $SCENE
build_shell classic $CLASSIC classic-plugins
build_shell scene $SCENE scene-plugins
build_release_shell $SCENE
