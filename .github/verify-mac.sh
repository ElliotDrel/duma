#!/bin/bash
set -euo pipefail
app=$1
codesign --verify --strict "$app"
codesign -d --entitlements - --xml "$app" > "$RUNNER_TEMP/entitlements.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$RUNNER_TEMP/entitlements.plist")" = true
if [ -n "${APPLE_SIGNING_IDENTITY:-}" ]; then
  codesign -d --extract-certificates="$RUNNER_TEMP/leaf" "$app"
  openssl x509 -in "$RUNNER_TEMP/duma.pem" -outform der | cmp - "$RUNNER_TEMP/leaf0"
  codesign -d -r- "$app"
fi
