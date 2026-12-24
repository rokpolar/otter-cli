#!/bin/sh
# 앱에 넣을 libotter_client_jni.so를 ABI별로 빌드해 app/src/main/jniLibs/에 놓는다.
#
# 필요한 것: cargo-ndk 4, Rust 안드로이드 타깃 3종, NDK r28 이상(16 KB 페이지 정렬이 기본).
# NDK는 ANDROID_NDK_HOME이 없으면 ANDROID_HOME(없으면 플랫폼의 기본 SDK 위치)에서 cargo-ndk가 찾는다.
set -eu

android=$(cd "$(dirname "$0")" && pwd)
output=$android/app/src/main/jniLibs
# app/build.gradle.kts의 minSdk와 같아야 한다.
min_sdk=29

command -v cargo >/dev/null || PATH=$HOME/.cargo/bin:$PATH
if ! cargo ndk --version >/dev/null 2>&1; then
    echo "cargo-ndk가 없습니다: cargo install cargo-ndk --locked" >&2
    exit 1
fi

# 지난 빌드의 파일이 남아 APK에 섞이지 않게 한다.
rm -rf "$output"

cd "$android/.."
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -P "$min_sdk" -o "$output" \
    build --release --locked -p otter-client-jni

for abi in arm64-v8a armeabi-v7a x86_64; do
    ls -l "$output/$abi/libotter_client_jni.so"
done
