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
OUT=${1:-$REPO/target/flutter-shells}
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

build_plugin() {
  local app=$1 slice=$2 name=$3 version=$4 platform=$5
  local package=${PUB_CACHE:-$HOME/.pub-cache}/hosted/pub.dev/$name-$version
  local sources=$package/$platform/$name/Sources/$name
  local framework=$app/Frameworks/$name.framework
  [[ -d $sources ]] || "$CLASSIC/dart" pub cache add "$name" --version "$version"
  mkdir -p "$framework" "$app/PluginLicenses"
  SDKROOT=$SDK xcrun swiftc -emit-library -emit-objc-header-path "$WORK/$name-Swift.h" \
    -module-cache-path "$WORK/module-cache" -target "$TARGET" -sdk "$SDK" -F "$slice" \
    -module-name "$name" -Xlinker -install_name -Xlinker "@rpath/$name.framework/$name" \
    -o "$framework/$name" "$sources"/*.swift
  plist "$framework/Info.plist" CFBundleExecutable "$name" \
    CFBundleIdentifier "dev.flutter.$name" CFBundlePackageType FMWK \
    CFBundleShortVersionString "$version" CFBundleVersion "$version"
  cp "$package/LICENSE" "$app/PluginLicenses/$name.txt"
  codesign --force --sign - "$framework" >/dev/null 2>&1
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
  local -a plugin_flags=()
  if [[ $variant == *-plugins ]]; then
    build_plugin "$app" "$slice" path_provider_foundation 2.4.2 darwin
    build_plugin "$app" "$slice" url_launcher_ios 6.3.4 ios
    plugin_flags=(-DYCODE_NATIVE_PLUGINS -I "$WORK" -F "$app/Frameworks"
      -framework path_provider_foundation -framework url_launcher_ios)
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
  print "{\"kind\": \"$variant\", \"builtWithFlutter\": \"$version\"}" > $app/YcodeFlutterShell.json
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
