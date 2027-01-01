#!/bin/sh
# Inside the home's container of tools/update-run: installs HomeSM from its Linux archive as
# docs/running.md says ("On a Linux machine"), then runs it with the command of its unit
# (packaging/linux/homesm.service), without the phones service: as the user HomeSM, who can
# write the data folder and not the program's, with no new privileges. HomeSM is the
# container's first process, and nothing starts it again.
#   install.sh <version>
set -eu
version="$1"
if [ ! -d /opt/homesm ]; then
    tar -xzf "/archive/homesm-$version-linux-x86_64.tar.gz" -C /opt
    mv "/opt/homesm-$version-linux-x86_64" /opt/homesm
    useradd --system --home /var/lib/homesm --shell /usr/sbin/nologin homesm
    chown homesm:homesm /var/lib/homesm
    chmod 0750 /var/lib/homesm
fi
exec setpriv --reuid homesm --regid homesm --init-groups --no-new-privs \
    /opt/homesm/homesm core --data /var/lib/homesm --ui /opt/homesm/ui --listen 0.0.0.0:8080 \
    --extra-roots /ca.pem
