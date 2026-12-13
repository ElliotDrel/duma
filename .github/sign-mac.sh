#!/bin/bash
set -euo pipefail

# Only on disposable GitHub runners. Never install this trust setting on a user's Mac.
kc="$RUNNER_TEMP/duma.keychain-db"
pw=$(openssl rand -hex 32)
security create-keychain -p "$pw" "$kc"
security set-keychain-settings -lut 21600 "$kc"
security unlock-keychain -p "$pw" "$kc"
security list-keychains -d user -s "$kc" "$(security default-keychain -d user | tr -d '" ')"
p12="$RUNNER_TEMP/duma.p12"
trap 'rm -f "$p12"' EXIT
printf '%s' "$DUMA_MAC_P12" | base64 -D > "$p12"
security import "$p12" -k "$kc" -P "$DUMA_MAC_P12_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$pw" "$kc"
cert="$RUNNER_TEMP/duma.pem"
security find-certificate -c 'Duma Mac Signing' -p "$kc" > "$cert"
hash=$(openssl x509 -in "$cert" -outform der | shasum -a 256 | cut -d' ' -f1)
test "$hash" = ad143d014d41199a7d7c412412cf0ebe0fea05831f63ecacdbd56c7f27cffd67
sudo security add-trusted-cert -d -r trustRoot -p codeSign -k /Library/Keychains/System.keychain "$cert"
echo "APPLE_SIGNING_IDENTITY=Duma Mac Signing" >> "$GITHUB_ENV"
