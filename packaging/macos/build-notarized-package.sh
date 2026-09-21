#!/bin/bash

set -euo pipefail

if [[ $# -ne 6 ]]; then
  echo "usage: $0 <arm64-slice> <x86_64-slice> <zscript> <output-dir> <version> <build-number>" >&2
  exit 2
fi

: "${SIGNING_IDENTITY:?SIGNING_IDENTITY is required}"
: "${SIGNING_KEYCHAIN:?SIGNING_KEYCHAIN is required}"
: "${NOTARY_KEYCHAIN_PROFILE:?NOTARY_KEYCHAIN_PROFILE is required}"
: "${NOTARY_KEYCHAIN_PATH:?NOTARY_KEYCHAIN_PATH is required}"

arm64_slice=$1
x86_64_slice=$2
zscript=$3
output_dir=$4
version=$5
build_number=$6
script_dir=$(cd "$(dirname "$0")" && pwd -P)
info_plist="$script_dir/Info.plist"

if [[ ! "$version" =~ ^[0-9]+(\.[0-9]+){1,2}$ ]]; then
  echo "version must contain two or three numeric components" >&2
  exit 2
fi
if [[ ! "$build_number" =~ ^[1-9][0-9]*$ ]]; then
  echo "build number must be a positive integer" >&2
  exit 2
fi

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
notary_archive="$output_dir/RodinBridgeSidecar-notary-upload.zip"
notary_result="$output_dir/notary-result.json"
notary_log="$output_dir/notary-log.json"
archive="$output_dir/RodinBridge-macOS-notarized-rc.zip"

rm -rf "$package_root"
mkdir -p "$sidecar_app/Contents/MacOS"

lipo -create "$arm64_slice" "$x86_64_slice" -output "$sidecar"
lipo "$sidecar" -verify_arch arm64 x86_64
chmod 755 "$sidecar"
cp "$info_plist" "$sidecar_app/Contents/Info.plist"
cp "$zscript" "$package_root/RodinBridge.zsc"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$sidecar_app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build_number" "$sidecar_app/Contents/Info.plist"
/usr/bin/plutil -lint "$sidecar_app/Contents/Info.plist"

codesign --force --sign "$SIGNING_IDENTITY" --keychain "$SIGNING_KEYCHAIN" \
  --options runtime --timestamp "$sidecar"
codesign --force --sign "$SIGNING_IDENTITY" --keychain "$SIGNING_KEYCHAIN" \
  --options runtime --timestamp "$sidecar_app"
codesign --verify --deep --strict --verbose=2 "$sidecar_app"

signature_details=$(codesign --display --verbose=4 "$sidecar_app" 2>&1)
if ! grep -q "Authority=Developer ID Application:" <<<"$signature_details"; then
  echo "bundle is not signed with Developer ID Application" >&2
  exit 1
fi
if ! grep -Eq "flags=.*runtime" <<<"$signature_details"; then
  echo "bundle signature does not enable hardened runtime" >&2
  exit 1
fi
if ! grep -q "Timestamp=" <<<"$signature_details"; then
  echo "bundle signature does not contain a secure timestamp" >&2
  exit 1
fi

rm -f "$notary_archive" "$notary_result" "$notary_log"
/usr/bin/ditto -c -k --keepParent "$sidecar_app" "$notary_archive"

if ! xcrun notarytool submit "$notary_archive" \
  --keychain-profile "$NOTARY_KEYCHAIN_PROFILE" \
  --keychain "$NOTARY_KEYCHAIN_PATH" \
  --wait --output-format json >"$notary_result"; then
  echo "notarization submission failed" >&2
  exit 1
fi

notary_status=$(/usr/bin/plutil -extract status raw -o - "$notary_result")
notary_id=$(/usr/bin/plutil -extract id raw -o - "$notary_result")
xcrun notarytool log "$notary_id" \
  --keychain-profile "$NOTARY_KEYCHAIN_PROFILE" \
  --keychain "$NOTARY_KEYCHAIN_PATH" >"$notary_log"
if [[ "$notary_status" != "Accepted" ]]; then
  echo "notarization was not accepted: $notary_status" >&2
  exit 1
fi

xcrun stapler staple "$sidecar_app"
xcrun stapler validate "$sidecar_app"
spctl --assess --type execute --verbose=4 "$sidecar_app"
codesign --verify --deep --strict --verbose=2 "$sidecar_app"

rm -f "$archive"
/usr/bin/ditto -c -k --sequesterRsrc "$package_root" "$archive"

verification_root=$(mktemp -d)
trap 'rm -rf "$verification_root"' EXIT
/usr/bin/ditto -x -k "$archive" "$verification_root"
extracted_app="$verification_root/RodinBridgeData/bin/RodinBridgeSidecar.app"
extracted_sidecar="$extracted_app/Contents/MacOS/rodin-bridge"
if [[ ! -x "$extracted_sidecar" ]]; then
  echo "archive did not preserve the sidecar executable bit" >&2
  exit 1
fi
if [[ ! -f "$verification_root/RodinBridge.zsc" ]]; then
  echo "archive root does not match the ZPlugs64 layout" >&2
  exit 1
fi
lipo "$extracted_sidecar" -verify_arch arm64 x86_64
codesign --verify --deep --strict --verbose=2 "$extracted_app"
xcrun stapler validate "$extracted_app"
spctl --assess --type execute --verbose=4 "$extracted_app"
/usr/bin/plutil -lint "$extracted_app/Contents/Info.plist"

(
  cd "$output_dir"
  shasum -a 256 "$(basename "$archive")" >SHA256SUMS.txt
)

{
  echo "artifact=$(basename "$archive")"
  echo "commit=${GITHUB_SHA:-local}"
  echo "version=$version"
  echo "build_number=$build_number"
  echo "architectures=$(lipo -archs "$sidecar")"
  echo "layout=RodinBridgeData/bin/RodinBridgeSidecar.app"
  echo "bundle_id=com.rodin.zbrush.bridge.sidecar"
  echo "launch=open -n -b com.rodin.zbrush.bridge.sidecar --args"
  echo "signature=Developer ID Application"
  echo "hardened_runtime=true"
  echo "notarization=accepted"
  echo "stapled=true"
  echo "installer=pending"
  echo "release_ready=false"
} >"$output_dir/build-info.txt"

rm -f "$notary_archive"
