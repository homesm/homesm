HomeSM for macOS (a test build)
===============================

HomeSM is a home automation system. This build lets you try it on a Mac;
it is made for Linux machines and the SMHUB. homesm-<version>-macos-aarch64
is for Macs with Apple silicon (M1 and newer), homesm-<version>-macos-x86_64
for Macs with an Intel processor.

Start it
--------
Double-click homesm. Terminal opens, and your browser opens
http://localhost:8080/ a moment later. Keep the window open while you use
HomeSM; close it (or press Ctrl+C) to stop it.

The program is not signed by an Apple developer, so macOS refuses it the
first time. Let it run, once:
1. Double-click homesm, and close the message.
2. Within an hour, open System Settings > Privacy & Security, scroll to
   Security and press Open Anyway. macOS asks for your password.
3. Double-click homesm again.
Or, in Terminal in this folder:
  xattr -d com.apple.quarantine homesm
  ./homesm

The first time, HomeSM asks for the name of your home and creates your
account. Your home is kept in the "data" folder next to the program.

Add devices
-----------
Open "Add a device" on the home screen: simulated devices, WLED, described
HTTP, MQTT or Modbus devices, and the devices on your network that HomeSM's
own modules know. Zigbee, Z-Wave, Matter, Thread and Tailscale come as
modules of their own, which this build does not carry yet.

Options
-------
In Terminal, in this folder:
./homesm --browser --listen 127.0.0.1:8085   another port, and only this Mac
./homesm --browser --data ~/my-home          keep the home in another folder
./homesm --browser --safe-mode               start with every module and rule off
./homesm core                                start without opening the browser
./homesm help                                everything else

Updates
-------
HomeSM tells you of a new version and installs it when you press Update, under
Settings > Updates. The new version is kept in the data folder.
