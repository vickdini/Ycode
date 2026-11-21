set -eu

for tool in tauri-xtool xtool swift rustc cargo clang clang++ llvm-ar; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'ycode: %s is missing from PATH\n' "$tool" >&2
        exit 1
    fi
done

: "${YCODE_IOS_SDK_BUNDLE:?Set YCODE_IOS_SDK_BUNDLE to the installed Darwin Swift SDK artifact bundle}"
sdk="$(cd -- "$YCODE_IOS_SDK_BUNDLE" && pwd -P)"
sdks="$sdk/Developer/Platforms/iPhoneOS.platform/Developer/SDKs"
if ! compgen -G "$sdks/iPhoneOS*.sdk" >/dev/null; then
    printf 'ycode: no iPhoneOS SDK found in %s\n' "$sdk" >&2
    exit 1
fi

target_libdir="$(rustc --print target-libdir --target aarch64-apple-ios)"
if [[ ! -d "$target_libdir" ]]; then
    printf 'ycode: install the Rust aarch64-apple-ios target for this project\n' >&2
    exit 1
fi

if [[ "$1" == doctor ]]; then
    swift sdk list
    printf 'Tauri iOS tools and Rust target found. SDK bundle: %s\n' "$sdk"
    exit 0
fi

build_root="$PWD/src-tauri/gen/ycode-ios"
mkdir -p -- "$build_root"
out="$(mktemp -d "$build_root/build.XXXXXXXX")"
rust_env="$out/rust.env"
package_env="$out/package.env"
trap 'rm -f -- "$rust_env" "$package_env"' EXIT

tauri-xtool frontend
tauri-xtool rust --sdk-bundle "$sdk" --target-dir "$build_root/target" --output-env "$rust_env"
# tauri-xtool writes shell-quoted assignments to these per-build files.
unset TAU_XTOOL_STATICLIB TAU_XTOOL_NATIVE_LIBS TAU_XTOOL_PRODUCT
source "$rust_env"
tauri-xtool generate --out "$out" --lib "${TAU_XTOOL_STATICLIB:?Missing static library path}" \
    --native-libs "${TAU_XTOOL_NATIVE_LIBS:-}" --cache "$out/cache" --output-env "$package_env"
source "$package_env"
(cd -- "$out" && xtool dev build -c release --ipa)

ipa="$out/xtool/${TAU_XTOOL_PRODUCT:?Missing IPA product name}.ipa"
if [[ ! -s "$ipa" ]]; then
    printf 'ycode: xtool did not produce the expected IPA at %s\n' "$ipa" >&2
    exit 1
fi
printf 'IPA (distribution signing required): %s\n' "$ipa"
