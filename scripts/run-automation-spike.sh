#!/usr/bin/env sh
# Phase 0 throwaway: builds the automation spike, runs it on a phone and compares with uiautomator dump/screencap.
# Usage: scripts/run-automation-spike.sh [serial]
# Needs a JDK and the Android SDK (ANDROID_HOME) with a platform and build-tools installed.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
SDK=${ANDROID_HOME:-${ANDROID_SDK_ROOT:?set ANDROID_HOME to the Android SDK}}
PLATFORM=$(ls -d "$SDK"/platforms/android-* | sort -V | tail -n 1)
BUILD_TOOLS=$(ls -d "$SDK"/build-tools/* | sort -V | tail -n 1)
D8="$BUILD_TOOLS/d8"
[ -f "$D8" ] || D8="$BUILD_TOOLS/d8.bat"

# MSYS_NO_PATHCONV stops Git Bash on Windows from rewriting device paths like /data/local/tmp.
ADB="env MSYS_NO_PATHCONV=1 adb"
[ $# -ge 1 ] && ADB="$ADB -s $1"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

javac --release 8 -nowarn -cp "$PLATFORM/android.jar" -d "$WORK/classes" \
    "$ROOT"/android/automation-spike/src/com/zesp/spike/*.java
"$D8" --min-api 24 --lib "$PLATFORM/android.jar" --output "$WORK" "$WORK"/classes/com/zesp/spike/*.class
(cd "$WORK" && jar cfM spike.jar classes.dex)

REMOTE=/data/local/tmp/zesp-spike.jar
(cd "$WORK" && $ADB push spike.jar "$REMOTE" >/dev/null)

echo "== spike =="
$ADB shell "CLASSPATH=$REMOTE app_process / com.zesp.spike.Spike"

echo "== baseline =="
for i in 1 2 3; do
    $ADB shell 'a=$(date +%s%N); uiautomator dump /data/local/tmp/zesp-dump.xml >/dev/null 2>&1; r=$?; b=$(date +%s%N); echo "uiautomator dump: $(( (b-a)/1000000 )) ms (exit $r)"'
done
for i in 1 2 3; do
    $ADB shell 'a=$(date +%s%N); screencap -p >/dev/null; b=$(date +%s%N); echo "screencap: $(( (b-a)/1000000 )) ms"'
done
$ADB shell rm -f "$REMOTE" /data/local/tmp/zesp-dump.xml
