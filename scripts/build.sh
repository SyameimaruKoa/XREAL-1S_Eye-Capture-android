#!/usr/bin/env bash
set -euo pipefail

show_help() {
    cat <<'EOF'
Usage: scripts/build.sh [-h|--help]

XREAL 1S Eye Capture の APK をビルドする。引数なしでビルドを実行する。

  -h, --help    このヘルプを表示する

必要なもの:
  ANDROID_SDK_ROOT または ANDROID_HOME (build-tools/35.0.0, platforms/android-35)
  JDK 21, .cache/m3-libs (scripts/m3-libs/SELECTED.txt に記載)
  app/src/main/jniLibs/arm64-v8a/libgyroflow_inject.so
EOF
}

case "${1:-}" in
    -h|--help)
        show_help
        exit 0
        ;;
esac

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SDK="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}"
if [[ -z "$SDK" ]]; then
  echo "ANDROID_SDK_ROOT/ANDROID_HOME is not set" >&2
  exit 1
fi
BT="$SDK/build-tools/35.0.0"
if [[ ! -x "$BT/aapt2" ]]; then
  BT="$(find "$SDK/build-tools" -maxdepth 1 -mindepth 1 -type d -name '[0-9]*' | sort -V | tail -1)"
fi
PLATFORM="$SDK/platforms/android-35/android.jar"
if [[ ! -f "$PLATFORM" ]]; then
  PLATFORM="$(find "$SDK/platforms" -maxdepth 2 -name android.jar | sort -V | tail -1)"
fi
BUILD="$ROOT/build"
M3="$ROOT/.cache/m3-libs"

rm -rf "$BUILD"
mkdir -p "$BUILD/classes" "$BUILD/dex" "$BUILD/libs" "$BUILD/gen" \
         "$BUILD/res-compiled" "$BUILD/res-extracted" "$BUILD/apk/lib/arm64-v8a"

# Material Components / AndroidX: classes.jar -> javac, res/ -> aapt2.
LIBJARS=()
RESZIPS=()
EXTRA_PACKAGES=()
while IFS= read -r line; do
  line="${line%$'\r'}"
  [[ -z "$line" ]] && continue
  if [[ "$line" == *.aar ]]; then
    name="${line%.aar}"
    unzip -p "$M3/$line" classes.jar > "$BUILD/libs/$name.jar" 2>/dev/null || true
    if [[ -s "$BUILD/libs/$name.jar" ]]; then
      LIBJARS+=("$BUILD/libs/$name.jar")
    fi
    pkg="$(unzip -p "$M3/$line" AndroidManifest.xml 2>/dev/null \
           | grep -o 'package="[^"]*"' | head -1 | cut -d'"' -f2 || true)"
    if [[ -n "$pkg" ]]; then
      EXTRA_PACKAGES+=("$pkg")
    fi
    mkdir -p "$BUILD/res-extracted/$name"
    unzip -q -o "$M3/$line" 'res/*' -d "$BUILD/res-extracted/$name" 2>/dev/null || true
    resdir="$BUILD/res-extracted/$name/res"
    if [[ -d "$resdir" ]]; then
      # Skip locale-only values-* (build.ps1 does the same); keep values-v31 etc.
      python3 - "$resdir" <<'PY'
import os, re, shutil, sys
root = sys.argv[1]
for name in os.listdir(root):
    if re.match(r'^values-([a-z]{2,3}(-r[A-Z]{2})?|b\+)', name):
        shutil.rmtree(os.path.join(root, name), ignore_errors=True)
PY
      if [[ -n "$(find "$resdir" -type f -print -quit)" ]]; then
        "$BT/aapt2" compile --dir "$resdir" -o "$BUILD/res-compiled/$name.zip"
        RESZIPS+=("$BUILD/res-compiled/$name.zip")
      fi
    fi
  else
    LIBJARS+=("$M3/$line")
  fi
done < "$ROOT/scripts/m3-libs/SELECTED.txt"

APP_RES=("$BUILD/res-compiled/app.zip")
"$BT/aapt2" compile --dir "$ROOT/app/res" -o "${APP_RES[0]}"

LINK_ARGS=(
  -o "$BUILD/base.apk"
  -I "$PLATFORM"
  --manifest "$ROOT/app/AndroidManifest.xml"
  --min-sdk-version 30
  --target-sdk-version 35
  --java "$BUILD/gen"
  --auto-add-overlay
  --override-styles-instead-of-overlaying
)
if [[ ${#EXTRA_PACKAGES[@]} -gt 0 ]]; then
  IFS=:
  LINK_ARGS+=(--extra-packages "${EXTRA_PACKAGES[*]}")
  unset IFS
fi
for zip in "${APP_RES[@]}" "${RESZIPS[@]}"; do
  LINK_ARGS+=(-R "$zip")
done
"$BT/aapt2" link "${LINK_ARGS[@]}"

CP="$PLATFORM"
for jar in "${LIBJARS[@]}"; do
  CP="$CP:$jar"
done
find "$ROOT/app/src" "$BUILD/gen" -name '*.java' -print > "$BUILD/sources.txt"
javac -encoding UTF-8 --release 11 -cp "$CP" -d "$BUILD/classes" @"$BUILD/sources.txt"

find "$BUILD/classes" -name '*.class' -print > "$BUILD/classes.txt"
{
  printf '%s\n' --lib "$PLATFORM" --min-api 30 --output "$BUILD/dex"
  cat "$BUILD/classes.txt"
  printf '%s\n' "${LIBJARS[@]}"
} > "$BUILD/d8-args.txt"
"$BT/d8" @"$BUILD/d8-args.txt"

cp "$ROOT/app/src/main/jniLibs/arm64-v8a/libgyroflow_inject.so" \
   "$BUILD/apk/lib/arm64-v8a/"
jar uf "$BUILD/base.apk" \
  -C "$BUILD/dex" . \
  -C "$BUILD/apk" lib
"$BT/zipalign" -f 4 "$BUILD/base.apk" "$BUILD/aligned.apk"

KEYSTORE="${KEYSTORE:-}"
if [[ -z "$KEYSTORE" ]]; then
  KEYSTORE="$ROOT/.cache/debug.keystore"
  if [[ ! -f "$KEYSTORE" ]]; then
    mkdir -p "$(dirname "$KEYSTORE")"
    keytool -genkeypair -noprompt \
      -keystore "$KEYSTORE" -alias androiddebugkey \
      -storepass android -keypass android \
      -keyalg RSA -keysize 2048 -validity 10000 \
      -dname "CN=Android Debug,O=Android,C=US"
  fi
  KEYSTORE_PASSWORD=android
  KEY_PASSWORD=android
  KEY_ALIAS=androiddebugkey
fi

"$BT/apksigner" sign \
  --ks "$KEYSTORE" \
  --ks-pass "pass:${KEYSTORE_PASSWORD}" \
  --key-pass "pass:${KEY_PASSWORD}" \
  --ks-key-alias "${KEY_ALIAS}" \
  --out "$BUILD/xreal-recorder.apk" \
  "$BUILD/aligned.apk"

echo "APK: $BUILD/xreal-recorder.apk"
