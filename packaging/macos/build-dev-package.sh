#!/bin/bash

set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: $0 <arm64-slice> <x86_64-slice> <zscript> <output-dir>" >&2
  exit 2
fi

arm64_slice=$1
x86_64_slice=$2
zscript=$3
output_dir=$4
script_dir=$(cd "$(dirname "$0")" && pwd -P)
info_plist="$script_dir/Info.plist"

for input in "$arm64_slice" "$x86_64_slice" "$zscript" "$info_plist"; do
  if [[ ! -f "$input" ]]; then
    echo "required input is missing: $input" >&2
    exit 1
  fi
done

if [[ "$(lipo -archs "$arm64_slice")" != "arm64" ]]; then
  echo "arm64 input does not contain exactly one arm64 slice" >&2
  exit 1
fi

if [[ "$(lipo -archs "$x86_64_slice")" != "x86_64" ]]; then
  echo "x86_64 input does not contain exactly one x86_64 slice" >&2
  exit 1
fi

mkdir -p "$output_dir"
output_dir=$(cd "$output_dir" && pwd -P)

package_root="$output_dir/package"
sidecar_app="$package_root/RodinBridgeData/bin/RodinBridgeSidecar.app"
sidecar="$sidecar_app/Contents/MacOS/rodin-bridge"
archive="$output_dir/RodinBridge-macOS-dev.zip"

rm -rf "$package_root"
mkdir -p "$sidecar_app/Contents/MacOS"

lipo -create "$arm64_slice" "$x86_64_slice" -output "$sidecar"
lipo "$sidecar" -verify_arch arm64 x86_64
chmod 755 "$sidecar"
cp "$info_plist" "$sidecar_app/Contents/Info.plist"
cp "$zscript" "$package_root/RodinBridge.zsc"

if [[ ! -x "$sidecar" ]]; then
  echo "sidecar is not executable" >&2
  exit 1
fi

file "$sidecar"
lipo -archs "$sidecar"
codesign --force --sign - --timestamp=none "$sidecar"
codesign --force --sign - --timestamp=none "$sidecar_app"
codesign --verify --deep --strict --verbose=2 "$sidecar_app"
/usr/bin/plutil -lint "$sidecar_app/Contents/Info.plist"

rm -f "$archive"
(
  cd "$package_root"
  /usr/bin/zip -qry "$archive" RodinBridge.zsc RodinBridgeData
)

verification_root=$(mktemp -d)
trap 'rm -rf "$verification_root"' EXIT
/usr/bin/unzip -q "$archive" -d "$verification_root"
extracted_app="$verification_root/RodinBridgeData/bin/RodinBridgeSidecar.app"
extracted_sidecar="$extracted_app/Contents/MacOS/rodin-bridge"
if [[ ! -x "$extracted_sidecar" ]]; then
  echo "archive did not preserve the sidecar executable bit" >&2
  exit 1
fi
lipo "$extracted_sidecar" -verify_arch arm64 x86_64
codesign --verify --deep --strict --verbose=2 "$extracted_app"
/usr/bin/plutil -lint "$extracted_app/Contents/Info.plist"

(
  cd "$output_dir"
  shasum -a 256 "$(basename "$archive")" > SHA256SUMS.txt
)

{
  echo "artifact=RodinBridge-macOS-dev.zip"
  echo "commit=${GITHUB_SHA:-local}"
  echo "architectures=$(lipo -archs "$sidecar")"
  echo "layout=RodinBridgeData/bin/RodinBridgeSidecar.app"
  echo "bundle_id=com.rodin.zbrush.bridge.sidecar"
  echo "launch=open -n -b com.rodin.zbrush.bridge.sidecar --args"
  echo "signature=ad-hoc development signature"
  echo "release_ready=false"
} > "$output_dir/build-info.txt"
