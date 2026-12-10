#!/bin/zsh
# Builds Ycode's Flutter regression fixtures into target/fixtures. Needs macOS
# with Xcode and Flutter. Pass fixture names to build only those, for example
# `tests/fixtures/build-fixtures.sh traits location`; with no names it builds
# them all. Keep the repository outside iCloud Drive and other synced folders:
# their file attributes break code signing.
set -e
REPO=${0:A:h:h:h}
WORK=$REPO/target/fixture-src
OUT=${YCODE_FIXTURES_OUT:-$REPO/target/fixtures}
mkdir -p $WORK $OUT
build() {
  local name=$1; shift
  cd $WORK && rm -rf $name && flutter create --platforms=ios --project-name ycode_${name//-/_}_fixture $name >/dev/null
  cd $WORK/$name
  "$@"
  # Xcode 26 and later reject Flutter's default iOS 12 target, so generate the
  # Xcode project and build it for iOS 15. Ad-hoc signing embeds the
  # application identifier that the keychain needs.
  flutter build ios --simulator --debug --config-only >/dev/null
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGN_IDENTITY=- >$WORK/$name.xcodebuild.log 2>&1 \
    || { tail -20 $WORK/$name.xcodebuild.log >&2; return 1; }
  rm -rf $OUT/$name && mkdir -p $OUT/$name
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $OUT/$name/
  rm -f $OUT/$name/Runner.app/Frameworks/libswift*.dylib(N)
  (cd $OUT/$name && ditto -c -k --keepParent Runner.app flutter-$name.zip)
  echo "built $name"
}
counter() { :; }
path_provider() { cp $REPO/tests/fixtures/flutter_path_provider.dart lib/main.dart; flutter pub add path_provider:2.1.5 path_provider_foundation:2.4.1 >/dev/null; }
lifetimes() { cp $REPO/tests/fixtures/flutter_swift_lifetimes.dart lib/main.dart; cp $REPO/tests/fixtures/flutter_swift_lifetimes.swift ios/Runner/AppDelegate.swift; }
url_launcher() { cp $REPO/tests/fixtures/flutter_url_launcher.dart lib/main.dart; flutter pub add url_launcher:6.3.2 url_launcher_ios:6.3.4 >/dev/null; /usr/libexec/PlistBuddy -c "Add :LSApplicationQueriesSchemes array" -c "Add :LSApplicationQueriesSchemes:0 string https" -c "Add :LSApplicationQueriesSchemes:1 string tel" ios/Runner/Info.plist; }
prefs() { cp $REPO/tests/fixtures/flutter_shared_preferences.dart lib/main.dart; flutter pub add shared_preferences:2.5.3 shared_preferences_foundation:2.5.4 >/dev/null; }
sqflite() { cp $REPO/tests/fixtures/flutter_sqflite.dart lib/main.dart; flutter pub add sqflite:2.4.2 sqflite_darwin:2.4.2 path:1.9.1 >/dev/null; }
device_info() { cp $REPO/tests/fixtures/flutter_device_info.dart lib/main.dart; flutter pub add device_info_plus:12.4.0 >/dev/null; }
package_info() { cp $REPO/tests/fixtures/flutter_package_info.dart lib/main.dart; sed -i '' 's/^version: .*/version: 1.2.3+45/' pubspec.yaml; flutter pub add package_info_plus:9.0.1 >/dev/null; }
connectivity() { cp $REPO/tests/fixtures/flutter_connectivity.dart lib/main.dart; flutter pub add connectivity_plus:7.3.2 >/dev/null; }
# permission_handler_apple compiles in only the permissions the Podfile enables.
permission_handler() {
  cp $REPO/tests/fixtures/flutter_permission_handler.dart lib/main.dart
  flutter pub add permission_handler:13.0.2 permission_handler_apple:9.6.5 >/dev/null
  /usr/libexec/PlistBuddy \
    -c "Add :NSCameraUsageDescription string 'Ycode checks camera access.'" \
    -c "Add :NSMicrophoneUsageDescription string 'Ycode checks microphone access.'" \
    -c "Add :NSPhotoLibraryUsageDescription string 'Ycode checks photo library access.'" \
    -c "Add :NSLocationWhenInUseUsageDescription string 'Ycode checks location access.'" \
    -c "Add :NSContactsUsageDescription string 'Ycode checks contacts access.'" \
    -c "Add :NSCalendarsUsageDescription string 'Ycode checks calendar access.'" \
    -c "Add :NSCalendarsFullAccessUsageDescription string 'Ycode checks calendar access.'" \
    ios/Runner/Info.plist
  flutter build ios --simulator --debug --config-only >/dev/null
  perl -0pi -e "s/flutter_additional_ios_build_settings\(target\)/flutter_additional_ios_build_settings(target)\n    target.build_configurations.each do |config|\n      config.build_settings['GCC_PREPROCESSOR_DEFINITIONS'] ||= ['\\\$(inherited)', 'PERMISSION_CAMERA=1', 'PERMISSION_MICROPHONE=1', 'PERMISSION_PHOTOS=1', 'PERMISSION_LOCATION=1', 'PERMISSION_CONTACTS=1', 'PERMISSION_EVENTS_FULL_ACCESS=1', 'PERMISSION_NOTIFICATIONS=1']\n    end/" ios/Podfile
}
secure_storage() { cp $REPO/tests/fixtures/flutter_secure_storage.dart lib/main.dart; flutter pub add flutter_secure_storage:10.3.4 flutter_secure_storage_darwin:0.3.2 >/dev/null; }

# The settings fixture keeps a custom plugin registrant, so it builds with
# xcodebuild, outside ~/Desktop, whose iCloud attributes break code signing.
# Xcode 26 and later require iOS 15, so keep classic dyld info and a single
# executable that Ycode loads.
build_traits() {
  local work=$(mktemp -d /private/tmp/ycode-traits.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_traits_fixture traits >/dev/null
  cd $work/traits
  cp $REPO/tests/fixtures/flutter_traits.dart lib/main.dart
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_traits.m ios/Runner/GeneratedPluginRegistrant.m
  echo 'OTHER_LDFLAGS = $(inherited) -Wl,-no_fixup_chains' >> ios/Flutter/Debug.xcconfig
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO \
    IPHONEOS_DEPLOYMENT_TARGET=15.0 ENABLE_DEBUG_DYLIB=NO >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-traits.zip
  rm -rf $OUT/traits && mkdir -p $OUT/traits
  cp -R Runner.app flutter-traits.zip $OUT/traits/
  echo "built traits"
}

# The deep links fixture registers a URL scheme and an associated domain, and
# keeps a custom plugin registrant, so it also builds with xcodebuild outside
# ~/Desktop.
build_deep_links() {
  local work=$(mktemp -d /private/tmp/ycode-deep-links.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_deep_links_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_deep_links.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_deep_links.swift ios/Runner/AppDelegate.swift
  /usr/libexec/PlistBuddy -c "Add :CFBundleURLTypes array" \
    -c "Add :CFBundleURLTypes:0 dict" \
    -c "Add :CFBundleURLTypes:0:CFBundleURLName string com.example.ycodeDeepLinks" \
    -c "Add :CFBundleURLTypes:0:CFBundleURLSchemes array" \
    -c "Add :CFBundleURLTypes:0:CFBundleURLSchemes:0 string ycode-deep-links" \
    -c "Add :LSApplicationQueriesSchemes array" \
    -c "Add :LSApplicationQueriesSchemes:0 string ycode-deep-links" ios/Runner/Info.plist
  cat > ios/Runner/Runner.entitlements <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>com.apple.developer.associated-domains</key>
	<array>
		<string>applinks:links.ycode.example</string>
	</array>
</dict>
</plist>
XML
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_deep_links.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    'OTHER_LDFLAGS=$(inherited) -Wl,-no_fixup_chains' \
    CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=- >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-deep-links.zip
  rm -rf $OUT/deep-links && mkdir -p $OUT/deep-links
  cp -R Runner.app flutter-deep-links.zip $OUT/deep-links/
  echo "built deep-links"
}

# The permissions fixture describes every permission it asks for except
# reminders, claims aps-environment, and keeps a custom plugin registrant, so it
# also builds with xcodebuild outside ~/Desktop.
build_permissions() {
  local work=$(mktemp -d /private/tmp/ycode-permissions.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_permissions_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_permissions.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_permissions.swift ios/Runner/AppDelegate.swift
  /usr/libexec/PlistBuddy \
    -c "Add :NSCameraUsageDescription string 'Ycode checks camera access.'" \
    -c "Add :NSMicrophoneUsageDescription string 'Ycode checks microphone access.'" \
    -c "Add :NSPhotoLibraryUsageDescription string 'Ycode checks photo library access.'" \
    -c "Add :NSLocationWhenInUseUsageDescription string 'Ycode checks location access.'" \
    -c "Add :NSContactsUsageDescription string 'Ycode checks contacts access.'" \
    -c "Add :NSCalendarsUsageDescription string 'Ycode checks calendar access.'" \
    -c "Add :NSCalendarsFullAccessUsageDescription string 'Ycode checks calendar access.'" \
    ios/Runner/Info.plist
  cat > ios/Runner/Runner.entitlements <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>aps-environment</key>
	<string>development</string>
</dict>
</plist>
XML
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_permissions.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    'OTHER_LDFLAGS=$(inherited) -Wl,-no_fixup_chains' \
    CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=- >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-permissions.zip
  rm -rf $OUT/permissions && mkdir -p $OUT/permissions
  cp -R Runner.app flutter-permissions.zip $OUT/permissions/
  echo "built permissions"
}

# The location fixture uses geolocator with a native Core Location probe as
# its plugin registrant, so it builds with xcodebuild.
build_location() {
  local work=$(mktemp -d /private/tmp/ycode-location.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_location_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_location.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_location.swift ios/Runner/AppDelegate.swift
  flutter pub add geolocator:14.0.2 geolocator_apple:2.4.3 >/dev/null
  /usr/libexec/PlistBuddy -c "Add :NSLocationWhenInUseUsageDescription string 'Shows where you are.'" ios/Runner/Info.plist
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_location.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 CODE_SIGNING_ALLOWED=NO \
    IPHONEOS_DEPLOYMENT_TARGET=15.0 >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-location.zip
  rm -rf $OUT/location && mkdir -p $OUT/location
  cp -R Runner.app flutter-location.zip $OUT/location/
  echo "built location"
}

# The lifecycle fixture records the app delegate callbacks and lifecycle
# notifications with an Objective-C app delegate and plugin registrant, so it
# replaces the registrant after Flutter generates the Xcode project. It builds
# normally with Xcode 27.2 (chained fixups, constant literals) outside
# ~/Desktop.
build_lifecycle() {
  local work=$(mktemp -d /private/tmp/ycode-lifecycle.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_lifecycle_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_lifecycle.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_lifecycle.swift ios/Runner/AppDelegate.swift
  /usr/libexec/PlistBuddy -c "Set :CFBundleDisplayName Lifecycle" ios/Runner/Info.plist
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_lifecycle.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGNING_ALLOWED=NO >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-lifecycle.zip
  rm -rf $OUT/lifecycle && mkdir -p $OUT/lifecycle
  cp -R Runner.app flutter-lifecycle.zip $OUT/lifecycle/
  rm -rf $work
  echo "built lifecycle"
}

# The network fixture uses package:http and a native NSURLSession probe as its
# plugin registrant, so it builds with xcodebuild outside ~/Desktop. It is
# built as Xcode 27.2 builds apps normally, with chained fixups and ad-hoc
# signing.
build_network() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-network.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_network_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_network.dart lib/main.dart
  flutter pub add http:1.4.0 >/dev/null
  /usr/libexec/PlistBuddy -c "Add :NSAppTransportSecurity dict" \
    -c "Add :NSAppTransportSecurity:NSAllowsLocalNetworking bool true" ios/Runner/Info.plist
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_network.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-network.zip
  rm -rf $OUT/network && mkdir -p $OUT/network
  cp -R Runner.app flutter-network.zip $OUT/network/
  cd / && rm -rf $work
  echo "built network"
}

# The keyboard fixture has no plugins; it builds for iOS 15 outside synced
# folders like the others.
build_keyboard() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-keyboard.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_keyboard_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_keyboard.dart lib/main.dart
  flutter build ios --simulator --debug --config-only >/dev/null
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-keyboard.zip
  rm -rf $OUT/keyboard && mkdir -p $OUT/keyboard
  cp -R Runner.app flutter-keyboard.zip $OUT/keyboard/
  cd / && rm -rf $work
  echo "built keyboard"
}

# The semantics fixture has no plugins; agents read its accessibility tree
# (tests/flutter_semantics.py). It builds like the keyboard fixture.
build_semantics() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-semantics.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_semantics_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_semantics.dart lib/main.dart
  flutter build ios --simulator --debug --config-only >/dev/null
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-semantics.zip
  rm -rf $OUT/semantics && mkdir -p $OUT/semantics
  cp -R Runner.app flutter-semantics.zip $OUT/semantics/
  cd / && rm -rf $work
  echo "built semantics"
}

# The photos fixture picks images with image_picker, which presents
# PHPickerViewController for the gallery and UIImagePickerController for the
# camera. It builds normally with Xcode 27.2 outside ~/Desktop.
build_photos() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-photos.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_photos_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_photos.dart lib/main.dart
  flutter pub add image_picker:1.2.1 image_picker_ios:0.8.13 >/dev/null
  /usr/libexec/PlistBuddy \
    -c "Add :NSPhotoLibraryUsageDescription string 'Shows the photos you pick.'" \
    -c "Add :NSCameraUsageDescription string 'Takes photos to show.'" ios/Runner/Info.plist
  flutter build ios --simulator --debug --config-only >/dev/null
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 IPHONEOS_DEPLOYMENT_TARGET=15.0 \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-photos.zip
  rm -rf $OUT/photos && mkdir -p $OUT/photos
  cp -R Runner.app flutter-photos.zip $OUT/photos/
  cd / && rm -rf $work
  echo "built photos"
}

# Flutter 3.50.1 fixtures: the counter, shared_preferences (a Swift Package
# Manager plugin), bitmaps, and semantics, each built by Xcode as above into <name>-350
# and by xcross into <name>-350-xcross. Set YCODE_FLUTTER_350 to the Flutter
# 3.50.1 bin directory and YCODE_XCROSS to xcross, which needs LLVM and lld from
# Homebrew. The default `flutter` stays the 3.32.8 the other fixtures use.
FLUTTER_350=${YCODE_FLUTTER_350:-$HOME/Developer/flutter-3.50/flutter/bin}
XCROSS=${YCODE_XCROSS:-$HOME/Developer/xcross/bin/xcross}
bitmaps() { cp $REPO/tests/fixtures/flutter_bitmaps.dart lib/main.dart; }
semantics() { cp $REPO/tests/fixtures/flutter_semantics.dart lib/main.dart; }
# A static Material screen that tests/compare_simulator.py compares with Apple's
# Simulator.
gallery_compare() { cp $REPO/tests/fixtures/flutter_gallery_compare.dart lib/main.dart; cp $REPO/tests/fixtures/flutter_gallery_compare.swift ios/Runner/AppDelegate.swift; }
build_350() {
  local name=$1-350 setup=$2
  export PATH=$FLUTTER_350:/opt/homebrew/opt/llvm/bin:/opt/homebrew/opt/lld/bin:$PATH
  build $name $setup
  cd $WORK/$name
  $XCROSS flutter build --target-platform simulator >$WORK/$name.xcross.log 2>&1 \
    || { tail -20 $WORK/$name.xcross.log >&2; return 1; }
  rm -rf $OUT/$name-xcross && mkdir -p $OUT/$name-xcross
  cp -R build/xcross-ios-simulator/*.app(N[1]) $OUT/$name-xcross/Runner.app
  (cd $OUT/$name-xcross && ditto -c -k --keepParent Runner.app flutter-$name-xcross.zip)
  echo "built $name-xcross"
}

build_fixture() {
  case $1 in
    network) build_network ;;
    keyboard) build_keyboard ;;
    semantics) build_semantics ;;
    counter) build counter counter ;;
    gallery-compare) build gallery-compare gallery_compare ;;
    path-provider) build path-provider path_provider ;;
    swift-lifetimes) build swift-lifetimes lifetimes ;;
    url-launcher) build url-launcher url_launcher ;;
    shared-preferences) build shared-preferences prefs ;;
    secure-storage) build secure-storage secure_storage ;;
    sqflite) build sqflite sqflite ;;
    device-info) build device-info device_info ;;
    package-info) build package-info package_info ;;
    connectivity) build connectivity connectivity ;;
    permission-handler) build permission-handler permission_handler ;;
    traits) build_traits ;;
    deep-links) build_deep_links ;;
    permissions) build_permissions ;;
    location) build_location ;;
    lifecycle) build_lifecycle ;;
    photos) build_photos ;;
    counter-350) build_350 counter counter ;;
    shared-preferences-350) build_350 shared-preferences prefs ;;
    bitmaps-350) build_350 bitmaps bitmaps ;;
    semantics-350) build_350 semantics semantics ;;
    *) echo "Unknown fixture: $1" >&2; return 2 ;;
  esac
}

all=(counter gallery-compare path-provider swift-lifetimes url-launcher shared-preferences secure-storage sqflite device-info package-info connectivity permission-handler traits deep-links permissions location lifecycle network keyboard semantics photos counter-350 shared-preferences-350 bitmaps-350 semantics-350)
for fixture in ${@:-$all}; do
  (build_fixture $fixture)
done
