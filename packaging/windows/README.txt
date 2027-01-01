HomeSM for Windows (a test build)
=================================

HomeSM is a home automation system. This build lets you try it on a
Windows PC; it is made for Linux machines and the SMHUB.

Start it
--------
Double-click homesm.exe. HomeSM has no window of its own: its icon, a white
house on green, appears next to the clock (Windows may keep it behind the
arrow there), and your browser opens http://localhost:8080/ a moment later.

The first time, HomeSM asks whether it is to start with Windows. Say Yes if
your home is to be there again after this PC restarts. Then it asks in the
browser for the name of your home and creates your account. Your home is kept
in the "data" folder next to homesm.exe.

Click the icon for its menu:
- Open HomeSM: your browser opens.
- Start with Windows: HomeSM starts each time you sign in to Windows. Moved
  HomeSM's folder? Then turn this on once more.
- Close HomeSM: HomeSM saves your home and stops.

HomeSM runs while you are signed in to Windows and the PC is awake.

Add devices
-----------
Open "Add a device" on the home screen:
- Simulated devices: a ready demo home, or single devices of any kind, to
  try everything without hardware.
- WLED: lights running WLED on your network.
- Described devices: simple HTTP, MQTT or Modbus devices.
- Zigbee: when zeesm.exe is in this folder.
- Z-Wave: when zwsm.exe is in this folder.
- Matter: when mtsm.exe is in this folder.
- Thread: when thsm.exe is in this folder (without a Thread interface on Windows).
- Tailscale: when tssm.exe is in this folder (Settings > Advanced: it puts
  this PC's HomeSM on a tailnet).

Updates
-------
HomeSM tells you of a new version and installs it when you press Update, under
Settings > Updates. It starts again by itself; the icon stays. The new
version is kept in the data folder, and homesm.exe here goes on starting it.
Windows may ask once more whether HomeSM may use the network, because the new
version is another file.

Something went wrong?
---------------------
When HomeSM cannot start, or ends by itself, a message says why and offers to
try again. What HomeSM has to say is in homesm.log next to homesm.exe.

Options
-------
Options are given in a terminal in this folder (right-click the folder, "Open
in Terminal"). Port 8080 taken by another program? This starts HomeSM on
another port, with its icon and the browser:
  .\homesm.exe --tray --browser --listen 127.0.0.1:8085
"Start with Windows", turned on then, keeps these options. Close HomeSM
before you start it with other options.

.\homesm.exe --tray --listen 0.0.0.0:8080   answer other devices on your network too
.\homesm.exe --tray --data D:\my-home       keep the home in another folder
.\homesm.exe --tray --safe-mode             start with every module and rule off
.\homesm.exe help                           everything else

Without --tray HomeSM runs in the terminal: close its window, or press Ctrl+C
in it, to stop HomeSM.
