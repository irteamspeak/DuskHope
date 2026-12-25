#!/usr/bin/env bash
# Builds and signs target/android/DuskHope.apk. docs/development.md says what it needs.
set -euo pipefail
cd "$(dirname "$0")/../../.."
: "${ANDROID_HOME:?the Android SDK}" "${ANDROID_NDK_ROOT:?the Android NDK}"
: "${ANDROID_KEYSTORE:?a .jks file}" "${ANDROID_KEYSTORE_PASSWORD:?its password}"
export ANDROID_KEYSTORE_PASSWORD ANDROID_NDK_ROOT ANDROID_NDK="$ANDROID_NDK_ROOT" ANDROID_NDK_HOME="$ANDROID_NDK_ROOT"

app=crates/client-app/android
target=${CARGO_TARGET_DIR:-target}
out=$target/android
tools=$(printf '%s\n' "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
jar=$(printf '%s\n' "$ANDROID_HOME"/platforms/android-*/android.jar | sort -V | tail -1)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
IFS=. read -r major minor patch <<< "${version%%-*}"
# Has to grow with every version. The first ones were built by cargo-apk, which counts like this.
code=$(((1 << 24) + (major << 16) + (minor << 8) + patch))

bin=$(echo "$ANDROID_NDK_ROOT"/toolchains/llvm/prebuilt/*/bin)
export CC_aarch64_linux_android=$bin/aarch64-linux-android26-clang
export CXX_aarch64_linux_android=$CC_aarch64_linux_android++
export AR_aarch64_linux_android=$bin/llvm-ar
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$CC_aarch64_linux_android
cargo rustc --locked --release -p duskhope-client-app --lib --crate-type cdylib --target aarch64-linux-android

rm -rf "$out"
mkdir -p "$out"/{gen,classes,apk/lib/arm64-v8a}
"$tools/aapt2" compile --dir $app/res -o "$out/res.zip"
"$tools/aapt2" link -I "$jar" --manifest $app/AndroidManifest.xml --version-code "$code" --version-name "$version" \
    --java "$out/gen" -o "$out/unsigned.apk" "$out/res.zip"
javac -nowarn --release 11 -cp "$jar" -d "$out/classes" $app/java/*.java "$out"/gen/app/duskhope/client/R.java
find "$out/classes" -name '*.class' -print0 | xargs -0 "$tools/d8" --release --min-api 26 --lib "$jar" --output "$out/apk"
"$bin/llvm-strip" -o "$out/apk/lib/arm64-v8a/libduskhope_app.so" "$target/aarch64-linux-android/release/libduskhope_app.so"
(cd "$out/apk" && zip -qr ../unsigned.apk classes.dex lib)
"$tools/zipalign" -f 4 "$out/unsigned.apk" "$out/DuskHope.apk"
"$tools/apksigner" sign --ks "$ANDROID_KEYSTORE" --ks-pass env:ANDROID_KEYSTORE_PASSWORD "$out/DuskHope.apk"
rm -rf "$out"/{gen,classes,apk,res.zip,unsigned.apk,DuskHope.apk.idsig}
ls -l "$out/DuskHope.apk"
