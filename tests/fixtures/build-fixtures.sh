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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$WORK/$name.xcodebuild.log 2>&1 \
    || { tail -20 $WORK/$name.xcodebuild.log >&2; return 1; }
  local out=$name$SUFFIX
  rm -rf $OUT/$out && mkdir -p $OUT/$out
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $OUT/$out/
  rm -f $OUT/$out/Runner.app/Frameworks/libswift*.dylib(N)
  (cd $OUT/$out && ditto -c -k --keepParent Runner.app flutter-$out.zip)
  echo "built $out"
}
counter() { :; }
webview() { cp $REPO/tests/fixtures/flutter_webview.dart lib/main.dart; flutter pub add webview_flutter:4.13.1 webview_flutter_wkwebview:3.23.0 webview_flutter_platform_interface:2.14.0 >/dev/null; }
webview_more() { cp $REPO/tests/fixtures/flutter_webview_more.dart lib/main.dart; flutter pub add webview_flutter:4.13.1 webview_flutter_wkwebview:3.23.0 webview_flutter_platform_interface:2.14.0 >/dev/null; }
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" CODE_SIGNING_ALLOWED=NO \
    IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET ENABLE_DEBUG_DYLIB=NO >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-traits$SUFFIX.zip
  rm -rf $OUT/traits$SUFFIX && mkdir -p $OUT/traits$SUFFIX
  cp -R Runner.app flutter-traits$SUFFIX.zip $OUT/traits$SUFFIX/
  echo "built traits$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    'OTHER_LDFLAGS=$(inherited) -Wl,-no_fixup_chains' \
    CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=- >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-deep-links$SUFFIX.zip
  rm -rf $OUT/deep-links$SUFFIX && mkdir -p $OUT/deep-links$SUFFIX
  cp -R Runner.app flutter-deep-links$SUFFIX.zip $OUT/deep-links$SUFFIX/
  echo "built deep-links$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    'OTHER_LDFLAGS=$(inherited) -Wl,-no_fixup_chains' \
    CODE_SIGN_ENTITLEMENTS=Runner/Runner.entitlements CODE_SIGN_IDENTITY=- >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-permissions$SUFFIX.zip
  rm -rf $OUT/permissions$SUFFIX && mkdir -p $OUT/permissions$SUFFIX
  cp -R Runner.app flutter-permissions$SUFFIX.zip $OUT/permissions$SUFFIX/
  echo "built permissions$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" CODE_SIGNING_ALLOWED=NO \
    IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-location$SUFFIX.zip
  rm -rf $OUT/location$SUFFIX && mkdir -p $OUT/location$SUFFIX
  cp -R Runner.app flutter-location$SUFFIX.zip $OUT/location$SUFFIX/
  echo "built location$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGNING_ALLOWED=NO >/dev/null 2>&1
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-lifecycle$SUFFIX.zip
  rm -rf $OUT/lifecycle$SUFFIX && mkdir -p $OUT/lifecycle$SUFFIX
  cp -R Runner.app flutter-lifecycle$SUFFIX.zip $OUT/lifecycle$SUFFIX/
  rm -rf $work
  echo "built lifecycle$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-network$SUFFIX.zip
  rm -rf $OUT/network$SUFFIX && mkdir -p $OUT/network$SUFFIX
  cp -R Runner.app flutter-network$SUFFIX.zip $OUT/network$SUFFIX/
  cd / && rm -rf $work
  echo "built network$SUFFIX"
}

# The platform view fixture registers a native view factory from its
# Objective-C plugin registrant, which replaces the generated one after
# Flutter writes the Xcode project.
build_platform_views() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-platform-views.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_platform_views_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_platform_views.dart lib/main.dart
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_platform_views.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-platform-views$SUFFIX.zip
  rm -rf $OUT/platform-views$SUFFIX && mkdir -p $OUT/platform-views$SUFFIX
  cp -R Runner.app flutter-platform-views$SUFFIX.zip $OUT/platform-views$SUFFIX/
  cd / && rm -rf $work
  echo "built platform-views$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-keyboard$SUFFIX.zip
  rm -rf $OUT/keyboard$SUFFIX && mkdir -p $OUT/keyboard$SUFFIX
  cp -R Runner.app flutter-keyboard$SUFFIX.zip $OUT/keyboard$SUFFIX/
  cd / && rm -rf $work
  echo "built keyboard$SUFFIX"
}

# The on-screen keyboard fixture keeps a custom plugin registrant
# (flutter_soft_keyboard.m) that forwards UIKit's keyboard notifications, so it
# builds like the keyboard fixture with the registrant copied in after the
# project is generated. soft-keyboard-v2 adds the block observers and the
# eighth row (the soft-keyboard bundle predates them); soft-keyboard-350 is
# the same app built with Flutter 3.50.1, whose keyboard inset code is Swift.
build_soft_keyboard() {
  local name=${1:-soft-keyboard}
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-soft-keyboard.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_soft_keyboard_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_soft_keyboard.dart lib/main.dart
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_soft_keyboard.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-$name$SUFFIX.zip
  rm -rf $OUT/$name$SUFFIX && mkdir -p $OUT/$name$SUFFIX
  cp -R Runner.app flutter-$name$SUFFIX.zip $OUT/$name$SUFFIX/
  cd / && rm -rf $work
  echo "built $name$SUFFIX"
}

# The app notifications fixture posts and observes the app's own notifications
# from an Objective-C plugin registrant (flutter_app_notifications.m) and a
# Swift app delegate (flutter_app_notifications.swift), so it replaces the
# registrant after Flutter generates the Xcode project, as the soft keyboard
# fixture does.
build_app_notifications() {
  local work=$(mktemp -d ${TMPDIR:-/private/tmp}/ycode-app-notifications.XXXXXX)
  cd $work && flutter create --platforms=ios --project-name ycode_app_notifications_fixture app >/dev/null
  cd $work/app
  cp $REPO/tests/fixtures/flutter_app_notifications.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_app_notifications.swift ios/Runner/AppDelegate.swift
  flutter build ios --simulator --debug --config-only >/dev/null
  cp $REPO/tests/fixtures/flutter_app_notifications.m ios/Runner/GeneratedPluginRegistrant.m
  xcodebuild -workspace ios/Runner.xcworkspace -scheme Runner -configuration Debug \
    -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-app-notifications$SUFFIX.zip
  rm -rf $OUT/app-notifications$SUFFIX && mkdir -p $OUT/app-notifications$SUFFIX
  cp -R Runner.app flutter-app-notifications$SUFFIX.zip $OUT/app-notifications$SUFFIX/
  cd / && rm -rf $work
  echo "built app-notifications$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-semantics$SUFFIX.zip
  rm -rf $OUT/semantics$SUFFIX && mkdir -p $OUT/semantics$SUFFIX
  cp -R Runner.app flutter-semantics$SUFFIX.zip $OUT/semantics$SUFFIX/
  cd / && rm -rf $work
  echo "built semantics$SUFFIX"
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
    -derivedDataPath build/DerivedData ARCHS=arm64 "${XCODE_SETTINGS[@]}" IPHONEOS_DEPLOYMENT_TARGET=$DEPLOYMENT_TARGET \
    CODE_SIGN_IDENTITY=- >$work/xcodebuild.log 2>&1 \
    || { tail -20 $work/xcodebuild.log >&2; return 1; }
  cp -R build/DerivedData/Build/Products/Debug-iphonesimulator/Runner.app $work/
  rm -f $work/Runner.app/Frameworks/libswift*.dylib(N)
  cd $work && ditto -c -k --keepParent Runner.app flutter-photos$SUFFIX.zip
  rm -rf $OUT/photos$SUFFIX && mkdir -p $OUT/photos$SUFFIX
  cp -R Runner.app flutter-photos$SUFFIX.zip $OUT/photos$SUFFIX/
  cd / && rm -rf $work
  echo "built photos$SUFFIX"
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
text_compare() { cp $REPO/tests/fixtures/flutter_text_compare.dart lib/main.dart; cp $REPO/tests/fixtures/flutter_gallery_compare.swift ios/Runner/AppDelegate.swift; }
# The status bar, orientation, and safe area probe, and animated images; both
# take GALLERY_SCENE through the gallery's app delegate.
# UIRequiresFullScreen lets an iPad app turn to the orientation it asks for.
system_ui() {
  cp $REPO/tests/fixtures/flutter_system_ui.dart lib/main.dart
  cp $REPO/tests/fixtures/flutter_gallery_compare.swift ios/Runner/AppDelegate.swift
  /usr/libexec/PlistBuddy -c "Add :UIRequiresFullScreen bool true" ios/Runner/Info.plist
}
animated_images() { cp $REPO/tests/fixtures/flutter_animated_images.dart lib/main.dart; cp $REPO/tests/fixtures/flutter_gallery_compare.swift ios/Runner/AppDelegate.swift; }
# Firebase (FlutterFire 5.2, Firebase iOS SDK 13.2 through Swift Package
# Manager) needs Flutter 3.44 or later, so these fixtures build with Flutter
# 3.50.1. The default app reads tests/fixtures/firebase/GoogleService-Info.plist,
# a made-up project that reaches no Google server, which add_google_service_info
# adds to the Runner target's resources.
add_google_service_info() {
  cp $REPO/tests/fixtures/firebase/GoogleService-Info.plist ios/Runner/
  ruby -e 'require "xcodeproj"
    project = Xcodeproj::Project.open("ios/Runner.xcodeproj")
    target = project.targets.find { |t| t.name == "Runner" }
    group = project.main_group.find_subpath("Runner")
    target.add_resources([group.new_file("GoogleService-Info.plist")])
    project.save'
}
firebase_core() {
  cp $REPO/tests/fixtures/flutter_firebase_core.dart lib/main.dart
  flutter pub add firebase_core:5.2.0 >/dev/null
  add_google_service_info
}
# Remote Config with in-app defaults only: the fixture never fetches.
firebase_remote_config() {
  firebase_core
  cp $REPO/tests/fixtures/flutter_firebase_remote_config.dart lib/main.dart
  flutter pub add firebase_remote_config:7.1.0 >/dev/null
}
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

# <fixture>-os builds a fixture with its Objective-C, C, and Swift code
# optimized as in a Release build (clang -Os, swiftc -O), the app's and the
# plugins' alike, into <fixture>-os. Flutter builds simulator apps only in
# debug mode, so this keeps the Debug configuration and its debug engine and
# overrides only the optimization levels. <fixture>-os17 does the same for an
# iOS 17 deployment target, for which clang calls the runtime's newer entry
# points (objc_retain_x19, objc_release_x8, objc_claimAutoreleasedReturnValue).
XCODE_SETTINGS=()
SUFFIX=
DEPLOYMENT_TARGET=15.0
build_fixture() {
  if [[ $1 == *-os || $1 == *-os17 ]]; then
    XCODE_SETTINGS=(GCC_OPTIMIZATION_LEVEL=s SWIFT_OPTIMIZATION_LEVEL=-O)
    SUFFIX=-${1##*-}
    [[ $1 == *-os17 ]] && DEPLOYMENT_TARGET=17.0
    build_fixture ${1%-os*}
    return
  fi
  case $1 in
    network) build_network ;;
    keyboard) build_keyboard ;;
    soft-keyboard) build_soft_keyboard ;;
    soft-keyboard-v2) build_soft_keyboard soft-keyboard-v2 ;;
    soft-keyboard-350)
      export PATH=$FLUTTER_350:$PATH
      build_soft_keyboard soft-keyboard-350 ;;
    semantics) build_semantics ;;
    counter) build counter counter ;;
    gallery-compare) build gallery-compare gallery_compare ;;
    text-compare) build text-compare text_compare ;;
    system-ui) build system-ui system_ui ;;
    animated-images) build animated-images animated_images ;;
    platform-views) build_platform_views ;;
    webview) build webview webview ;;
    webview-more) build webview-more webview_more ;;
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
    app-notifications) build_app_notifications ;;
    photos) build_photos ;;
    counter-350) build_350 counter counter ;;
    shared-preferences-350) build_350 shared-preferences prefs ;;
    bitmaps-350) build_350 bitmaps bitmaps ;;
    semantics-350) build_350 semantics semantics ;;
    webview-350) build_350 webview webview ;;
    webview-more-350) build_350 webview-more webview_more ;;
    firebase-core)
      export PATH=$FLUTTER_350:$PATH
      build firebase-core firebase_core ;;
    firebase-remote-config)
      export PATH=$FLUTTER_350:$PATH
      build firebase-remote-config firebase_remote_config ;;
    *) echo "Unknown fixture: $1" >&2; return 2 ;;
  esac
}

all=(counter gallery-compare system-ui animated-images path-provider swift-lifetimes url-launcher shared-preferences secure-storage sqflite device-info package-info connectivity permission-handler traits deep-links permissions location lifecycle app-notifications network keyboard soft-keyboard-v2 semantics photos platform-views webview webview-more counter-350 shared-preferences-350 bitmaps-350 semantics-350 soft-keyboard-350 webview-350 webview-more-350 firebase-core firebase-remote-config)
for fixture in ${@:-$all}; do
  (build_fixture $fixture)
done
