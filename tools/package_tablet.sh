#!/bin/sh
# The tablet app as a signed arm64 APK: dist/star-panel-mfd.apk
#
# Needs: rustup target aarch64-linux-android, cargo-apk, a JDK, and the Android SDK with an NDK
# (ANDROID_HOME, ANDROID_NDK_ROOT). The signing key is made on the first run and kept in
# ~/.secrets: keep it, or a later build can't be installed over this one.
set -eu
cd "$(dirname "$0")/.."

key="${MFD_KEYSTORE:-$HOME/.secrets/star-panel-mfd.keystore}"
pass="${key%.keystore}.pass"
if [ ! -f "$key" ]; then
    mkdir -p "$(dirname "$key")"
    (umask 077; od -An -N24 -tx1 /dev/urandom | tr -d ' \n' > "$pass")
    keytool -genkeypair -keystore "$key" -storepass:file "$pass" -keypass:file "$pass" \
        -alias star-panel-mfd -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Star-Panel MFD"
    chmod 600 "$key"
fi

(cd mfd-app && CARGO_APK_RELEASE_KEYSTORE="$key" CARGO_APK_RELEASE_KEYSTORE_PASSWORD="$(cat "$pass")" \
    cargo apk build --release --lib --target aarch64-linux-android)
mkdir -p dist
cp mfd-app/target/release/apk/star-panel-mfd.apk dist/
"$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)/apksigner" verify dist/star-panel-mfd.apk
ls -l dist/star-panel-mfd.apk
