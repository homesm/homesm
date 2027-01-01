#!/bin/sh
# Installs HomeSM on an SMHUB, or updates it:
#
#   curl -fsSL https://github.com/homesm/homesm/releases/latest/download/install.sh | sudo sh
#
# That is the newest stable release. Another release, by its tag, with that release's script:
#
#   curl -fsSL https://github.com/homesm/homesm/releases/download/v1.0.0/install.sh | sudo sh -s -- v1.0.0
#
# 1. downloads the package from the release on GitHub, and checks it against the SHA512SUMS
#    published with it;
# 2. stops zeesm and Zigbee2MQTT and turns their start at boot off, as Apps does
#    (Stop: rc-service stop; Start at boot: rc-update and the marker in /opt/share/services),
#    since they hold the Zigbee radio HomeSM uses; nothing is removed;
# 3. installs the package;
# 4. prints the address to open HomeSM at.
set -e

# The package of the release this script belongs to: packaging/dist.sh writes its name here.
PACKAGE="homesm_1.0.0-1_riscv64.ipk"

# A function, called on the last line: a script cut short on its way does nothing.
main() {
    releases="${HOMESM_RELEASES:-https://github.com/homesm/homesm/releases}"
    if [ -n "${1:-}" ]; then
        release="$releases/download/$1"
    else
        release="$releases/latest/download"
    fi

    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cd "$work"
    echo "Downloading HomeSM"
    if ! wget -q "$release/$PACKAGE" || ! wget -q "$release/SHA512SUMS"; then
        echo "HomeSM could not be downloaded from $release. Nothing was changed on this hub." >&2
        exit 1
    fi
    if ! grep "  $PACKAGE\$" SHA512SUMS | sha512sum -c - >/dev/null 2>&1; then
        echo "The download is damaged. Nothing was changed on this hub; start it again." >&2
        exit 1
    fi

    for app in zeesm zigbee2mqtt; do
        [ -e "/etc/init.d/$app" ] || continue
        rc-service "$app" stop >/dev/null 2>&1 || true
        rc-update del "$app" default >/dev/null 2>&1 || true
        rm -f "/opt/share/services/$app.autostart"
        echo "$app: stopped, start at boot off"
    done

    echo "Installing HomeSM"
    opkg install --force-reinstall "$work/$PACKAGE"

    address=$(ip -4 -o addr show scope global | awk '$2 != "tailscale0" { split($4, a, "/"); print a[1]; exit }')
    echo "HomeSM is installed: http://$address:8090"
}
main "$@"
