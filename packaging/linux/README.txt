HomeSM for Linux
================

HomeSM is a home automation system. It runs on the computer you have, and on
a server or a small board that is always on. homesm-<version>-linux-x86_64 is
for PCs, -aarch64 for 64-bit ARM (Raspberry Pi 3, 4 and 5 and most boards),
-armv7 for 32-bit ARM and -riscv64 for RISC-V.

Start it
--------
Double-click homesm. A terminal window opens, and your browser opens
http://localhost:8080/ a moment later. Keep the window open while you use
HomeSM; close it (or press Ctrl+C) to stop it.

Some file managers (KDE's Dolphin, PCManFM-Qt) ask first: press Execute. If
yours does not start programs, open a terminal in this folder and type:
  ./homesm

The first time, HomeSM asks for the name of your home and creates your
account. Your home is kept in the "data" folder next to the program. Other
devices on your network open HomeSM at http://<this computer's address>:8080/.

Keep it running
---------------
On a machine that is always on, HomeSM runs as a service, which starts with
the machine and needs no window. The steps, with the .service files in this
folder:
  https://github.com/homesm/homesm/blob/main/docs/running.md#on-a-linux-machine

Add devices
-----------
Open "Add a device" on the home screen. Zigbee, Z-Wave and Thread devices need
a USB dongle with that radio. Linux lets only some users use a dongle; if
HomeSM cannot open yours, let your user do it and sign in again:
  sudo usermod -aG dialout $USER       (on Arch Linux the group is uucp)

Options
-------
In a terminal, in this folder:
./homesm --browser --listen 0.0.0.0:8085   another port
./homesm --browser --data ~/my-home        keep the home in another folder
./homesm --browser --safe-mode             start with every module and rule off
./homesm core                              start without opening the browser
./homesm help                              everything else

Updates
-------
HomeSM tells you of a new version and installs it when you press Update, under
Settings > Updates. It starts again by itself; the window stays open. The new
version is kept in the data folder, and homesm here goes on starting it.
