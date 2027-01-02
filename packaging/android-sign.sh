#!/bin/sh
# Signs HomeSM Server for Android, the app packaging/android-server.sh leaves unsigned:
#   sh packaging/android-sign.sh <unsigned.apk> <signed.apk>
#
# The key comes in two environment variables, as the secrets of the GitHub environment
# `android-signing` give it to the release's one job that signs (.github/workflows/release.yml):
#   ANDROID_KEYSTORE              the keystore file, in base64
#   ANDROID_KEYSTORE_PROPERTIES   keystore.properties, whose storePassword, keyAlias and
#                                 keyPassword open it
# Neither is printed, and the files made of them are removed at the end.
#
# An update installs over the app only when it is signed with the same key, so the signed app must
# carry the certificate whose SHA-256 is in packaging/android-server/certificate.sha256; with
# another one this stops. HOMESM_ANDROID_CERTIFICATE names another file with a sum (tests).
#
# Needs a Java runtime and Android's build tools, in ANDROID_HOME; GitHub's machines have both.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
if [ $# -ne 2 ]; then
    echo "android-sign.sh: say which app to sign and where to put it" >&2
    exit 2
fi
unsigned="$1"
signed="$2"
if [ ! -f "$unsigned" ]; then
    echo "android-sign.sh: $unsigned is not there" >&2
    exit 1
fi
for name in ANDROID_KEYSTORE ANDROID_KEYSTORE_PROPERTIES ANDROID_HOME; do
    if eval "[ -z \"\${$name:-}\" ]"; then
        echo "android-sign.sh: $name is not set" >&2
        exit 1
    fi
done
apksigner="$ANDROID_HOME/build-tools/36.0.0/apksigner"
if [ ! -x "$apksigner" ]; then
    echo "android-sign.sh: no apksigner in ANDROID_HOME (build-tools 36.0.0)" >&2
    exit 1
fi
expected=$(tr -d '\r\n' < "${HOMESM_ANDROID_CERTIFICATE:-$here/packaging/android-server/certificate.sha256}")

umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if ! printf '%s' "$ANDROID_KEYSTORE" | tr -d '\r\n' | base64 -d > "$work/keystore" 2>/dev/null || [ ! -s "$work/keystore" ]; then
    echo "android-sign.sh: ANDROID_KEYSTORE is not a file in base64" >&2
    exit 1
fi
# property <name>: its value in keystore.properties.
property() { printf '%s\n' "$ANDROID_KEYSTORE_PROPERTIES" | tr -d '\r' | sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*//p" | head -n 1; }
alias=$(property keyAlias)
STORE_PASSWORD=$(property storePassword)
KEY_PASSWORD=$(property keyPassword)
export STORE_PASSWORD KEY_PASSWORD
if [ -z "$alias" ] || [ -z "$STORE_PASSWORD" ] || [ -z "$KEY_PASSWORD" ]; then
    echo "android-sign.sh: ANDROID_KEYSTORE_PROPERTIES lacks storePassword, keyAlias or keyPassword" >&2
    exit 1
fi

"$apksigner" sign --ks "$work/keystore" --ks-key-alias "$alias" \
    --ks-pass env:STORE_PASSWORD --key-pass env:KEY_PASSWORD \
    --v4-signing-enabled false --out "$work/signed.apk" "$unsigned"
certificates=$("$apksigner" verify --print-certs "$work/signed.apk")
actual=$(printf '%s\n' "$certificates" | sed -n 's/^Signer #1 certificate SHA-256 digest: //p')
if [ "$actual" != "$expected" ]; then
    echo "android-sign.sh: signed with the certificate $actual, not with HomeSM Server's, $expected: no tablet that has the app would take it" >&2
    exit 1
fi
umask 022
cat "$work/signed.apk" > "$signed"
echo "android-sign.sh: $(basename "$signed"), signed with HomeSM Server's key"
