HomeSM for Android, in Termux (a test build)
============================================

HomeSM, the server itself, built for Android 8.0 and newer: the program
`homesm`, its five modules and the web UI. With it a tablet (or a phone) is
the home's hub, as an SMHUB or a PC is. homesm-<version>-android-aarch64 is
for 64-bit tablets and phones, nearly every one made since 2017;
homesm-<version>-android-armv7 for older 32-bit ones.

The easier way is the app HomeSM Server, homesm-server-<version>-android.apk
of the same release: installed and opened, it runs all of this by itself,
also after the tablet starts again. This archive is for running it by hand.

Android starts no program by itself, so here HomeSM runs in Termux, a free
terminal app. Install Termux from F-Droid (https://f-droid.org/packages/com.termux/);
the copy on Google Play is old.

Install
-------
In Termux:
  termux-setup-storage                 (once: lets Termux read Downloads)
  cd ~
  tar -xzf storage/downloads/homesm-<version>-android-aarch64.tar.gz
  mv homesm-<version>-android-aarch64 homesm

Start it
--------
  termux-wake-lock
  SSL_CERT_DIR=/system/etc/security/cacerts ~/homesm/homesm core --data ~/homesm-data

- termux-wake-lock keeps the tablet from putting HomeSM to sleep while the
  screen is off; Termux shows a notification while it holds the lock.
- SSL_CERT_DIR names Android's own root certificates, which HomeSM needs for
  the online services and the marketplace.
- The home is kept in ~/homesm-data.

Open http://localhost:8080/ on the tablet, or http://<the tablet's address>:8080/
from any phone or computer in the home (Android's Wi-Fi details show the
tablet's address). The first time, HomeSM asks for
the name of your home and creates your account. Ctrl+C in Termux stops it.

Keep it running
---------------
- Keep the tablet plugged in.
- Android settings > Apps > Termux > Battery: Unrestricted (the words differ
  by maker). Some makers stop apps on their own as well; their settings
  name it "auto-start" or "protected apps".
- To start HomeSM when the tablet starts, add Termux:Boot (F-Droid as well),
  open it once, and put this in ~/.termux/boot/homesm (chmod +x it):
    #!/data/data/com.termux/files/usr/bin/sh
    termux-wake-lock
    SSL_CERT_DIR=/system/etc/security/cacerts ~/homesm/homesm core --data ~/homesm-data

What works
----------
Everything HomeSM does over the network: the web UI on every phone in the
home, rules, scenes, history, backups, Wi-Fi and network devices (WLED,
Shelly, Hue, ESPHome, Tasmota, MQTT, cameras, TVs and the others) and
online services, and the five modules in this archive, with their radios on
the network:
- Zigbee (zeesm): a Zigbee coordinator on the network, such as an SLZB.
- Z-Wave (zwsm): a Z-Wave controller on the network (tcp://host:port).
- Thread (thsm): a Thread radio on the network (its RCP over TCP). The
  tablet itself gets no Thread interface, as on Windows.
- Matter (mtsm): devices on Wi-Fi and Ethernet.
- Tailscale and WireGuard (tssm), in their own network stack: the tablet's
  HomeSM on the tailnet without a VPN of Android's.

Not on Android: USB sticks and Bluetooth; phones joining the Wi-Fi and the
processor's load are shown as unknown.

Updates
-------
HomeSM tells you of a new version and installs it when you press Update, under
Settings > Updates. The new version is kept in the data folder.

Options
-------
~/homesm/homesm core --listen 127.0.0.1:8085   another port, and only this tablet
~/homesm/homesm core --safe-mode               start with every module and rule off
~/homesm/homesm help                           everything else
