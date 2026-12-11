#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
TOOLCHAINS_ROOT="${AGY_ANDROID_TOOLCHAINS_ROOT:-$(cd "${PROJECT_ROOT}/../Android/Toolchains" && pwd)}"

JDK_HOME="${TOOLCHAINS_ROOT}/jdk/temurin-25.0.5.1+2-linux-x64"
GRADLE_BIN="${TOOLCHAINS_ROOT}/gradle/gradle-9.8.1/bin/gradle"
ANDROID_SDK="${TOOLCHAINS_ROOT}/android-sdk/sdk-linux-x64"
RO_DEP_CACHE="${TOOLCHAINS_ROOT}/caches/gradle/gradle-9.8.1"

if [[ ! -x "${GRADLE_BIN}" ]]; then
  echo "[ERROR] 未找到公共 Gradle 可执行文件：${GRADLE_BIN}" >&2
  exit 1
fi
if [[ ! -d "${JDK_HOME}" ]]; then
  echo "[ERROR] 未找到公共 JDK 目录：${JDK_HOME}" >&2
  exit 1
fi
if [[ ! -d "${ANDROID_SDK}" ]]; then
  echo "[ERROR] 未找到公共 Android SDK 目录：${ANDROID_SDK}" >&2
  exit 1
fi

# 遵守公共工具链隔离规范：项目内独立 Gradle User Home、Android 用户目录与临时目录
export JAVA_HOME="${JDK_HOME}"
export ANDROID_HOME="${ANDROID_SDK}"
export ANDROID_SDK_ROOT="${ANDROID_SDK}"
export GRADLE_USER_HOME="${PROJECT_ROOT}/.cache/gradle"
export GRADLE_RO_DEP_CACHE="${RO_DEP_CACHE}"
export ANDROID_USER_HOME="${PROJECT_ROOT}/.cache/android-user"
export TMPDIR="${PROJECT_ROOT}/.tmp/android-build"
export TMP="${TMPDIR}"
export TEMP="${TMPDIR}"
export JAVA_OPTS="-XX:-UsePerfData -Djava.io.tmpdir=${TMPDIR}"

mkdir -p "${GRADLE_USER_HOME}" "${ANDROID_USER_HOME}" "${TMPDIR}" "${PROJECT_ROOT}/dist"

echo "[INFO] 开始构建 agy-remote Android WebView APK（Gradle 9.8.1 / SDK 36）..."
"${GRADLE_BIN}" -p "${SCRIPT_DIR}" assembleDebug --no-daemon --offline

APK_SRC="${SCRIPT_DIR}/app/build/outputs/apk/debug/app-debug.apk"
APK_DST="${PROJECT_ROOT}/dist/agy-remote-android-debug.apk"
install -Dm644 "${APK_SRC}" "${APK_DST}"
echo "[INFO] 构建完成，APK 已输出至：${APK_DST}"
