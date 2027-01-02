# Running HomeSM

How to install, start and look after HomeSM on each kind of machine. What
it is and how it is built are in [vision.md](vision.md) and
[architecture.md](architecture.md).

How far each part of HomeSM is: [Where it stands](README.md#where-it-stands).

## What is installed

One program, `homesm`, and the web UI's files beside it in a folder `ui`. The
packages that can show a public demo hold its story as well, in a folder
`demo` ([a public demo](#a-public-demo)). HomeSM's licence, the subsystems'
too, is in `LICENSE` and `NOTICE`, and the licence texts of the libraries built
into the programs are in `THIRD-PARTY-LICENCES.txt`.
The program runs as the core and starts the modules itself, as further
processes of the same program: one per module that is turned on. The Zigbee
module is a program of its own, `zeesm`, and the Z-Wave, Matter, Thread and
Tailscale modules too, `zwsm`, `mtsm`, `thsm` and `tssm`, each found next to
`homesm` when it is installed; `tssm` is also the WireGuard VPN module.

| Machine | Package | Address | Data folder |
|---|---|---|---|
| Linux PC, server or board: x86-64, ARM 64-bit (Raspberry Pi 3, 4 and 5 and most boards), ARM 32-bit (`armv7`, hard float: older Raspberry Pis and 32-bit Raspberry Pi OS), RISC-V | `homesm-<version>-linux-<arch>.tar.gz`, `<arch>` `x86_64`, `aarch64`, `armv7` or `riscv64` | `http://<machine>:8080/` | `/var/lib/homesm` with the systemd unit, `data` next to `homesm` started by hand |
| Docker, x86-64 and ARM 64-bit | the image `ghcr.io/homesm/homesm` | `http://<machine>:8080/` | the volume `/data` |
| Windows PC | `homesm-<version>-windows-x86_64.zip` | `http://localhost:8080/` | `data` next to `homesm.exe` |
| Mac, Apple silicon or Intel (a test build) | `homesm-<version>-macos-<arch>.tar.gz`, `<arch>` `aarch64` or `x86_64` (the archive's [`README.txt`](../packaging/macos/README.txt)) | `http://localhost:8080/` | `data` next to `homesm` |
| Android 8.0 and newer, 64-bit and 32-bit ARM: a tablet or phone as the hub | `homesm-server-<version>-android.apk`, the app HomeSM Server ([below](#on-an-android-tablet)); or `homesm-<version>-android-<arch>.tar.gz`, `<arch>` `aarch64` or `armv7`, run in the terminal app Termux (the archive's [`README.txt`](../packaging/android/README.txt)) | `http://<tablet>:8080/` | the app's own storage; with Termux the folder `--data` names |
| SMHUB | `homesm_<version>-2_riscv64.ipk` | `http://<hub>:8090/` | `/opt/homesm/data` |

GitHub builds all of these packages after every merge and publishes them as
the files of a release, at `https://github.com/homesm/homesm/releases`, with
their checksums in `SHA512SUMS` and a record of where they were published
from. How to check a download against both:
[a release](development/ci.md#a-release).

The five subsystem programs, `zeesm`, `zwsm`, `mtsm`, `thsm` and `tssm`, are
in all of them but the macOS archives, which carry the core alone.

**On a developer's machine**, `sh packaging/run.sh sh packaging/dist.sh`
builds the packages into `out/dist/`
([`packaging/dist.sh`](../packaging/dist.sh)) but the macOS archives, whose
programs only a Mac can link: `sh packaging/macos.sh` builds them there into
`out/macos/` ([`packaging/macos.sh`](../packaging/macos.sh)), and `dist.sh`
packs what it finds there. The image is made from the Linux archives
([in Docker](#in-docker)). The subsystem programs come from the subsystems'
own releases on GitHub: `node tools/subsystems.mjs fetch` puts the versions
`subsystems.lock` names into `out/<name>/`, and a package takes no others
([the lock file of the subsystems](development/ci.md#the-lock-file-of-the-subsystems)).
A developer builds one
[from its checkout](development/ci.md#trying-a-subsystem-before-its-release).

## On a Linux machine

**To try it on the computer you sit at**, unpack the archive and double-click
`homesm` in its folder. A terminal window opens with HomeSM in it, and the
browser opens `http://localhost:8080/`. Closing the window, or Ctrl+C in it,
stops HomeSM; a double-click while it runs opens the browser again. The home
is kept in the `data` folder beside the program. GNOME's Files, Nemo, Caja
and Thunar start the program at once; Dolphin and PCManFM-Qt ask first, and
**Execute** starts it. Where a file manager starts no programs, `./homesm` in
a terminal in that folder does the same.

This is `homesm` with no arguments, and it is meant for a person at the
machine: there it does what `homesm core --browser` does. Over ssh, and
without a desktop (no `DISPLAY` and no `WAYLAND_DISPLAY`), `homesm` alone
prints its help, so that no server starts on a machine because someone asked
what the program does. Where the desktop has no terminal program, HomeSM runs
without a window, and `pkill homesm` stops it.

**To keep it running**, on a server or a board, install it as a service:

```bash
tar -xzf homesm-1.0.0-linux-x86_64.tar.gz -C /opt && mv /opt/homesm-1.0.0-linux-x86_64 /opt/homesm
```

```bash
useradd --system --home /var/lib/homesm --shell /usr/sbin/nologin --groups dialout homesm
```

```bash
cp /opt/homesm/homesm.service /opt/homesm/homesm-phones.service /etc/systemd/system/
systemctl enable --now homesm-phones homesm
```

The unit runs HomeSM as `homesm`, keeps the data in `/var/lib/homesm`, and
answers on port 8080. The second unit, `homesm-phones`, runs the phones module
on its own with `CAP_NET_RAW`, which the core must not hold; the core connects
to it ([the phones module](modules/phones.md)). Enable both together. Without
that unit, drop `--service-module phones` from `homesm.service` and the core
runs phones itself in its reduced mode (no arrivals within a second). Without
systemd, run `/opt/homesm/homesm core --data <folder>` from any service
manager.

**For Thread**, a third unit, `homesm-thread`, runs the Thread module with
the network rights its border routing needs (`CAP_NET_ADMIN`, `CAP_NET_RAW`).
Copy it as well, add `--service-module thread` to the end of `ExecStart` in
`/etc/systemd/system/homesm.service`, and start both:

```bash
cp /opt/homesm/homesm-thread.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now homesm-thread && systemctl restart homesm
```

Without it the core runs the Thread module itself, which then makes no Thread
interface on the machine ([the Thread module](modules/thread.md)).

When HomeSM is told to stop (`SIGTERM`, Ctrl+C, the window of its terminal
closed, or a restart it makes itself), it takes no new connection, closes the pages' event connections
(a page connects again by itself when HomeSM is back), answers the requests
on their way for at most 5 seconds and cuts off what is still open then,
on its own address and through the Tailscale and WireGuard VPN modules
alike; then it stops its modules and saves the home.

## On a Mac

Unpack the archive and double-click `homesm` in its folder. Terminal opens
with HomeSM in it, and the browser opens `http://localhost:8080/`. Closing
the window, or Ctrl+C in it, stops HomeSM; a double-click while it runs opens
the browser again. The home is kept in the `data` folder beside the program.

The program is not signed by an Apple developer, so macOS refuses the first
double-click. Within the hour after it, open **System Settings › Privacy &
Security**, scroll to **Security**, press **Open Anyway** and give the Mac's
password; from then on a double-click starts HomeSM. In Terminal, in that
folder, `xattr -d com.apple.quarantine homesm` lets it run as well. Over ssh,
`homesm` alone prints its help, as on Linux, and `homesm core` starts it.
This build is for trying HomeSM: it carries none of the five subsystem
programs.

## On a Windows PC

Unpack the zip and double-click `homesm.exe`. HomeSM has no window of its own:
its icon appears next to the clock (Windows may keep it behind the arrow
there), and the browser opens `http://localhost:8080/`. At the first start
HomeSM asks whether it is to start with Windows, so that the home is there
again after the PC restarts. A double-click while it runs opens the browser
again. The home is kept in the `data` folder beside the program.

A click on the icon opens its menu:

- **Open HomeSM** opens the browser.
- **Start with Windows** has HomeSM start, without the browser, each time you
  sign in to Windows. Windows lists it too, as HomeSM, in its settings and in
  the Task Manager under the startup apps. It names the folder HomeSM is in:
  after you move that folder, turn it on once more.
- **Close HomeSM** stops it: the modules stop, and the home is saved.

HomeSM runs only while you are signed in: a PC that restarts by itself at
night has no HomeSM until someone signs in, and signing out closes it. While
the PC sleeps, HomeSM sleeps too.

What HomeSM has to say goes into `homesm.log` beside the program, which grows
to 5 MB and then becomes `homesm.log.1`. When it cannot start, or ends by
itself, a message says why and offers to try again.

In a terminal, in HomeSM's folder, its options can be given:

```powershell
.\homesm.exe --tray --browser --listen 127.0.0.1:8085
```

starts it as a double-click does, on another port (`--tray` is the icon);
"Start with Windows", turned on then, keeps the options. Without `--tray`
HomeSM runs in the terminal, and closing its window or pressing Ctrl+C stops
it. For a shortcut with options of its own, use `--tray`: on Windows 11 a
program that a shortcut starts gets no window to show its log in.

At first HomeSM answers only on this PC. For phones and tablets at home to
open it too, at this PC's address, close HomeSM and start it with
`.\homesm.exe --tray --listen 0.0.0.0:8080`. Close it before every start with
other options: while HomeSM runs, a second start on the same port only finds
the one that runs.

This build is for trying HomeSM and for development; modules run without
memory caps on Windows, and Settings › Advanced shows no memory or CPU figures
there. The machine's own device shows only since when HomeSM runs; its other
values are unavailable on Windows.

## On an Android tablet

The app HomeSM Server, `homesm-server-<version>-android.apk`, makes a tablet
or a phone the home's hub: it carries HomeSM and its five modules for 64-bit
and 32-bit ARM ([`packaging/android-server/`](../packaging/android-server/)).
Android installs it once the person allows apps from where the file came
from (the browser or the file manager). Opened, it starts HomeSM and shows
its page; the household's other phones and computers open the address its
notification gives, `http://<tablet>:8080/`.

- **It keeps running.** HomeSM runs in a foreground service with a
  notification that stays while it runs, holds the tablet awake and its
  Wi-Fi on, and is started again when it ends and when the tablet starts.
  The first time, the app asks to be left out of battery saving. Stop, in the
  notification, ends it until the app is opened again. A tablet that stays
  plugged in serves best.
- **The modules** reach their radios over the network: a Zigbee coordinator
  such as an SLZB, a Z-Wave controller at `tcp://host:port`, a Thread radio
  over TCP (the tablet gets no Thread interface itself, as on Windows).
  Matter reaches devices on Wi-Fi and Ethernet; Tailscale and WireGuard run in
  tssm's own network stack. USB sticks and Bluetooth are not reached.
- **The home** lives in the app's own storage, which Android removes with the
  app: a backup made in HomeSM, saved where the person chooses, is what
  outlives it. Android's own backup of the app is off.
- **Updates:** the button in Settings → Updates downloads the newer APK.
  Android asks before it installs it over the app, and the home stays, because
  every release is signed with the same key.
- **What Android does not show** HomeSM: the processor's load and which phones
  joined the Wi-Fi are unknown there.

`HOMESM_ANDROID_SIGNING=debug sh packaging/android-server.sh` builds a test
app from the Android archives in `out/dist/`; a release's app is built and
signed on GitHub
([releases](development/release.md#one-build)).

## In Docker

The image is `ghcr.io/homesm/homesm`, for x86-64 and ARM 64-bit (a Raspberry
Pi 4 or 5 on a 64-bit system, an ARM NAS). It holds the `homesm` program, the
web UI and the subsystem programs.

```bash
docker run -d --name homesm --restart unless-stopped -p 8080:8080 -v homesm-data:/data ghcr.io/homesm/homesm:stable
```

HomeSM answers at `http://<machine>:8080/`. The home is kept in the volume
`homesm-data`, which outlives the container. To move to a newer image, replace
the container and keep the volume:

```bash
docker rm -f homesm && docker run -d --pull always --name homesm --restart unless-stopped -p 8080:8080 -v homesm-data:/data ghcr.io/homesm/homesm:stable
```

- **Which image.** `:stable`, `:beta` and `:dev` are the newest image of each
  channel, and `:v<number>` is one release, such as `:v1.0.0` or
  `:v1.0.0-beta.1`. GitHub makes
  the image from that release's Linux archives
  ([`packaging/Dockerfile.release`](../packaging/Dockerfile.release)).
- **A developer's own image.** `sh packaging/image.sh` builds the same image
  for x86-64 on the machine it runs on, as `homesm-local/homesm:<commit>`
  ([making a release](development/release.md#one-build)); that name then
  stands in the commands in place of `ghcr.io/homesm/homesm:stable`.
- **What runs.** HomeSM as the user 10001, never as root, and its modules as
  further processes of the same user. `docker logs homesm` shows what HomeSM
  writes.
- **What the image holds.** HomeSM with its web UI, the programs of the Zigbee,
  Z-Wave, Matter, Thread, Tailscale and WireGuard VPN modules, the root
  certificates, and one more program, `/bin/homesm-health`, which asks HomeSM
  for `/api/v1/health` and can do nothing else. There is no shell and no other
  tool, so `docker exec` has nothing to start but these.
- **Health.** Docker runs `/bin/homesm-health` every 30 seconds; `docker ps`
  shows the container as healthy.
- **The restart policy** (`--restart unless-stopped`) starts HomeSM after the
  machine was started, and after a crash. HomeSM does not need it to start
  again itself, after a restore or an update: it does so inside the container.
- **Updates.** An administrator presses **Update**, as on any other machine.
  The new version lies in the volume, beside the home, and the program of the
  image starts it. A container made from a newer image runs that image's
  version ([Updates of HomeSM](#updates-of-homesm)).
- **Options.** The [options of the core](#options-of-the-core) go after the
  image's name (`… ghcr.io/homesm/homesm:stable --safe-mode`), or as
  environment variables (`-e HOMESM_LOG=debug`). The data folder, the web UI
  and the port inside the container are set by the image.
- **A folder of the machine as the data folder** (`-v /srv/homesm:/data`)
  must be writable by the user 10001.
- **The home network.** Behind a published port the container is on Docker's
  own network: the modules reach devices by their addresses, but do not hear
  what devices announce on the home network (mDNS, SSDP, broadcasts). On a
  Linux machine, `--network host` in place of `-p 8080:8080` puts HomeSM on
  the machine's own network.

## On an SMHUB

In one step, on the hub, from the newest stable release on GitHub:

```bash
curl -fsSL https://github.com/homesm/homesm/releases/latest/download/install.sh | sudo sh
```

It downloads the package and checks it against the sums published with it,
stops zeesm and Zigbee2MQTT and turns their start at boot off as Apps does
(they hold the Zigbee radio HomeSM uses; nothing is removed, and Apps turns
either on again), installs the package and prints the address to open HomeSM
at. By hand, the same package installs with:

```bash
opkg install homesm_1.0.0-2_riscv64.ipk
```

This command stops no other app: turn zeesm and Zigbee2MQTT off in Apps
first when HomeSM is to use the hub's Zigbee radio.

Another release, such as one on `beta`, by its tag in both places:

```bash
curl -fsSL https://github.com/homesm/homesm/releases/download/v1.0.0-beta.1/install.sh | sudo sh -s -- v1.0.0-beta.1
```

The package adds the user `homesm` (in the `dialout` group, for the radios),
an OpenRC service `homesm` started at boot under `supervise-daemon`, and the
data folder `/opt/homesm/data`. HomeSM then answers on port 8090, beside the
hub's own pages, which it does not touch. Removing the package leaves the data
folder, so a home is never removed with the program.

The package brings the first install. After it, HomeSM installs its own
updates on the hub, as from the Linux archive, each checked by the checksum
its channel file names ([updates](#updates-of-homesm)). A first
install is as trustworthy as the server the package came from.

It also adds a second service, `homesm-phones`, which runs the phones module
on its own with the capability `CAP_NET_RAW` that it needs to hear a phone
arrive; the core connects to it and never holds that capability itself
([the phones module](modules/phones.md)). The service runs even while the home
has not turned phones on, idle until it does. A third service,
`homesm-thread`, runs the Thread module the same way, with `CAP_NET_ADMIN` and
`CAP_NET_RAW` ([the Thread module](modules/thread.md)).

`supervise-daemon` starts each service again 5 seconds after a crash, the
core at most five times in ten minutes. Their log is `/var/log/homesm.log`.

## The first visit

The first page asks for the home's name, its time zone and, for sunrise and
sunset, its location, found by its address or tapped on a map that opens
on the time zone's area ([maps](maps.md)), and creates the first person, an
administrator. With a location the home starts with the weather for it, from
MET Norway, unless "Show the weather here" is turned off. From
then on everyone signs in with a user name and a password; a browser stays
signed in for 30 days of use.

## Add a device

**Add a device** (on the home screen, and under **Devices**) first asks
**How does it connect?**:

- **Zigbee** (bulbs, plugs, switches, sensors). The first time, **Set up
  your Zigbee network**: choose the radio, and the network is made (or a network the radio holds is taken over). Then a
  pairing window opens with a countdown: put the device in pairing mode
  (usually: hold its button for 5 seconds, or switch a bulb off and on 5
  times), and each device appears as it joins. A home with more than one
  Zigbee network (a radio each) is first asked **Which Zigbee network?**.
- **Z-Wave** (door locks, thermostats). The first time,
  **Add a Z-Wave network**: HomeSM looks for Z-Wave controllers (sticks on
  USB ports, SLZB devices and SMHUB hubs on the network, an SMHUB's own
  radio) and offers what it finds: choosing one sets the network up.
  **Another controller** takes its address (an SLZB device, a ZWA-2 or other
  network controller) or its serial port, and the radio region. Then a pairing window opens: put the device in its inclusion mode
  (usually three presses of its button). A lock or another device that
  asks for S2 security joins with it when it is added with its QR code or
  DSK (**Add a device with its QR code or DSK** on its network's card). A
  home with more than one Z-Wave network (a controller each, one per
  building for example) is first asked which.
- **Matter** (devices with the Matter logo). Give the device's setup code:
  the QR code or the 11-digit number on the device, its box or its manual, or
  the code another app shows when it shares a device. A new Wi-Fi or Thread
  device is found over Bluetooth on a machine that has it; one on the network
  already is found there.
- **Bluetooth** (thermometers, tags). If nothing listens yet, choose what
  listens: this machine's own Bluetooth, the SMHUB's Bluetooth proxy, or
  another ESPHome Bluetooth proxy ([below](#bluetooth-sensors-near-the-machine-and-far-from-it)).
  Then **What is heard nearby** lists the devices close by.
- **Wi-Fi or cable** (TVs, speakers, cameras, lights, printers). The home
  network is searched, and what answers is listed by brand; **Not listed? Choose the brand** finds a brand by name and asks
  for the device's address.
- **Infrared remote**, on a machine with infrared: HomeSM learns a
  remote's buttons.
- **An account or a service**: Tuya (Smart Life), SmartThings, Home
  Connect, LG ThinQ, Ring, Roborock, Echo devices with Alexa, Spotify, the
  weather, a solar forecast, the grid's carbon intensity, electricity
  prices, radio stations, a calendar (Google, Outlook, iCloud, a CalDAV
  server or a shared link), a value from a web address, an AI model
  (Claude or Gemini), Telegram and the other message channels.
- **Something of the home's own**: helpers (a switch, a timer, a schedule,
  values worked out from others) and lists.

Each new device is then named, put in a room, and **Show it on the home
screen?** answered right there. Its card shows the product, and in small
print its address in the network and the model code; identical devices
start as "TRETAKT smart plug", "TRETAKT smart plug 2" and so on, and
**Identify** makes one blink or beep for a few seconds, so you see which
it is. A device already paired that leaves and joins again while you look
is listed as **Joined again**, with its room. "No" to the home screen
keeps it off the home screen (for everyone when an administrator adds it,
otherwise for the person), and it is still under **Devices** and in
rules. A device that left its network says so on its page, with **Pair it
again** and **Remove it**. Choosing a way turns on what it
needs for an administrator; anyone else who may set up the home is told
that someone who manages it can turn it on.

**Networks** has a card for each network the devices are on ("Zigbee ·
SMHUB radio 1 · Working · 23 devices · channel 20"): its devices, adding a
device to it, its settings (the radio, the channel) and a backup. **Set up
another Zigbee network** makes a second one on another radio. Two
networks with the same name are told apart by their radios. Each device's
page says which network it is on. An administrator stops a network on its
page to free its radio for a while (to update the radio's firmware, to try
another program on it) and starts it again, or restarts one that does not
work: **Stop** asks first, as its devices stop working until it is started
again; a stopped network stays stopped when HomeSM or the machine starts
again. The machine's own connections are there
too: a card for its cable port ("Cable (Ethernet) · Connected ·
192.168.1.72") and one for its Wi-Fi ("Connected · Home · Signal good", or
"Not connected"), each with its addresses, its hardware address and the
devices reached over the home's network. HomeSM only shows them: a PC's
network is set up in its operating system, an SMHUB's on the hub's own web
page.

What connects each kind of device is a module of its own. The modules, with
their memory, processor time and last messages, are under **Settings ›
Advanced**, where they are also turned on and off:

| Module | Set-up | Devices |
|---|---|---|
| Simulated devices (`sim`) | a demo home; single devices of any kind; faults; many sensors for measurements | every kind the catalogue has, without hardware ([simulated module](development/simulated-module.md)) |
| WLED (`wled`) | find lights on the network, or enter an address | WLED lights and strips ([WLED](modules/wled.md)) |
| Shelly (`shelly`) | find devices on the network, or enter an address; a device on batteries is added while awake | Shelly devices of every generation: Plus, Pro, Gen3 and Gen4, and the first generation (Shelly 1, 2.5, Plug S, Dimmer, RGBW2, H&T, Door/Window, Flood, EM and others) ([Shelly](modules/shelly.md)) |
| ESPHome (`esphome`) | find devices on the network, or enter an address and the device's encryption key | ESPHome devices over their native API ([ESPHome](modules/esphome.md)) |
| Described devices (`described`) | pick a device description, fill in its settings; set the MQTT broker; add an MQTT topic to listen and publish to | simple HTTP, MQTT and Modbus devices, and MQTT topics ([described devices](modules/described.md)) |
| Hub hardware (`hub`, on a machine with infrared) | learn a remote's buttons by pressing them or from a Pronto code; check the receiver; forget a button; turn on the light ring, the buzzer, the buttons and text messages; add a phone number for text messages | the TV, air conditioner or other things the hub controls by infrared, one button per part; the hub's light ring, buzzer and buttons; its LTE modem and a channel for messages per phone number ([hub hardware](modules/hub.md)) |
| SMLIGHT devices (`smlight`) | find SLZB devices and SMHUBs on the network, or enter an address; a device with a web password or a hub that asks for sign-in asks for it once; reconnect a device that moved or whose sign-in changed | SLZB coordinators (the SLZB-06 family, the MR and U models, the Ultima) on SLZB-OS with API v3, and SMHUBs with the SMHUB API 2.0: their state, their radios and what runs on them, restarting them, the LEDs of an SLZB, and their firmware and their radios' through the firmware updates; an SLZB-OS without API v3 is shown with the firmware it needs ([SMLIGHT devices](modules/smlight.md)) |
| Philips Hue (`hue`) | find Hue Bridges on the network, or enter an address, then press the bridge's link button; forget a bridge | Hue lights, sensors and switches, and Hue's rooms, zones and scenes, through the Hue Bridge ([Philips Hue](modules/hue.md)) |
| Zigbee (`zigbee`, when `zeesm` is installed) | choose the radio, create or take over a network, pair devices | Zigbee devices ([Zigbee](modules/zigbee.md)) |
| Z-Wave (`zwave`, when `zwsm` is installed) | add a network on a controller (by address or serial port), change or remove it, add a device with its QR code or DSK, pair devices | Z-Wave devices, on several networks with a controller each ([Z-Wave](modules/zwave.md)) |
| Thread (`thread`, when `thsm` is installed) | add a Thread network on a radio with OpenThread RCP firmware (form a new one or restore one from its dataset), move it to another channel, show its credentials, change its radio, remove it, let a device join with its joiner code | the Thread networks Matter devices on Thread use, a border router each, on several radios ([Thread](modules/thread.md)) |
| Matter (`matter`, when `mtsm` is installed) | add a device with its setup code, add and rename networks (a fabric each), set the Wi-Fi and Thread credentials new devices get, share a device with another app | Matter devices on Wi-Fi, Ethernet and Thread, on several networks ([Matter](modules/matter.md)) |
| Sonos, media players and routers (`upnp`) | find devices on the network, or enter an address | Sonos speakers, UPnP and DLNA media players, Denon and Marantz receivers with their power, inputs, sound modes and zones, DLNA media servers whose libraries are browsed and played on the home's players, routers with UPnP ([UPnP](modules/upnp.md)) |
| Online services (`online`) | add a weather forecast, a solar forecast for the panels, or the grid's carbon intensity (with your own Electricity Maps key); each asks for the place. Add electricity prices (the market zone, your surcharge and VAT), a value from a web address of your own, an AI model (Claude or Gemini, with your own key), a voice from ElevenLabs (with your own key; then one of your voices), or an MCP server of your own (its address and the header it asks for), whose tools an AI model may call. Find a radio station and keep it, or remove one | the weather now and ahead, what the panels are expected to produce, how much carbon the grid's electricity emits, what a kilowatt-hour costs this hour and the next 36; the home's radio stations, from radio-browser.info; a number or a text from any address; an AI model that rules can ask; a voice that says sentences on the home's speakers; they need the internet ([online services](modules/online.md)) |
| Calendars (`calsync`) | link a calendar: sign in to Google, Microsoft (Outlook), iCloud or a CalDAV server, or paste a shared link; allow saving in an account; sign in again; use your own Google or Microsoft app | the calendars of those accounts and links in the Calendar tab, whose events rules can start at; they need the internet ([calendars](modules/calsync.md)) |
| Google Cast (`cast`) | find devices on the network, or enter an address | Chromecasts, Google and Nest speakers and displays, TVs with Cast built in, and Cast speaker groups ([Google Cast](modules/cast.md)) |
| Bluetooth (`bluetooth`) | listen and pick what is heard, with the key of an encrypted device; change a device's key; add an ESPHome Bluetooth proxy by its address and key | BTHome, Xiaomi, Govee, Ruuvi and SwitchBot sensors and iBeacon tags that broadcast their readings, heard through the machine's adapter (BlueZ) and through ESPHome Bluetooth proxies; on an SMHUB whose proxy holds the radio, through the hub's own proxy without being asked ([Bluetooth](modules/bluetooth.md)) |
| TVs (`tv`) | find TVs on the network, or enter an address, then accept on the TV or type the code it shows | LG webOS TVs, Samsung Tizen TVs, Android TV and Google TV devices, with their remote, apps and inputs; turned on by Wake-on-LAN ([TVs](modules/tv.md)) |
| Messages (`messages`) | add a Telegram chat, a Slack channel, a Microsoft Teams channel, an Element (Matrix) room, email, a web request, an ntfy topic or Pushover, each logging in and sending a first message; or a web service that rules send requests to, with its address and secret header | channels outside HomeSM that messages and notifications go to, with buttons and answers on Telegram, Slack, Element and ntfy, and Pushover's emergencies acknowledged; they need the internet ([messages](modules/messages.md)) |
| Tuya (`tuya`) | sign in with the Smart Life or Tuya Smart app's user code and a QR code the app scans; sign out | the app's plugs, switches, lights, curtains, thermostats, air conditioners, fans and sensors; reached at home where they are heard, through Tuya's cloud otherwise; they need the internet ([Tuya](modules/tuya.md)) |
| SmartThings (`smartthings`) | sign in on SmartThings' page and paste the code it shows; choose the location; sign out | the location's lights, plugs, sensors, locks, thermostats, blinds, appliances, TVs and speakers, through SmartThings' cloud; they need the internet ([SmartThings](modules/smartthings.md)) |
| Home Connect (`homeconnect`) | sign in on Home Connect's page with the code the step shows; sign out | Bosch, Siemens, Neff, Gaggenau and Thermador appliances: their programs (started from afar where the appliance allows it), doors, power and alerts, pushed by Home Connect's cloud; they need the internet ([Home Connect](modules/homeconnect.md)) |
| LG ThinQ (`thinq`) | sign in with a personal access token from LG's page and the account's country; sign out | the LG ThinQ app's washers, dryers, dishwashers, ovens, fridges, air conditioners, air purifiers, humidifiers and dehumidifiers, robot vacuums, hoods, fans and water heaters, through LG's cloud; they need the internet ([LG ThinQ](modules/thinq.md)) |
| Ring (`ring`) | sign in with the Ring account's e-mail address and password, then the code Ring sends; sign out | Ring doorbells and cameras (still pictures, lights, sirens, batteries) and the Ring Alarm with its contact and motion sensors; rings and motion are not received; they need the internet ([Ring](modules/ring.md)) |
| Roborock (`roborock`) | sign in with the Roborock account's e-mail address and the code Roborock mails; sign out | Roborock robot vacuums: start, pause, dock, rooms, suction, mopping, errors, battery and wear parts; a robot that answers at home is asked there, the others through Roborock's cloud; they need the internet ([Roborock](modules/roborock.md)) |
| Alexa Devices (`alexa`) | choose the country, sign in on Amazon's own page, paste the address of the page Amazon ends on; sign out | Echo speakers and Echo Show displays: announcements and spoken text, do not disturb, the temperature and light level an Echo measures, what plays, playback and volume, read every five minutes; they need the internet ([Alexa Devices](modules/alexa.md)) |
| Spotify (`spotify`) | sign in on Spotify's page and paste the code it ends on | a Spotify account's playback on its Connect devices: what plays, play, pause, skip, volume, the device and a playlist, controlled on a Premium account; it needs the internet ([Spotify](modules/spotify.md)) |
| Cameras (`camera`) | find cameras on the network, or enter an address, with the camera's user name and password, or the address of any camera's still picture or video stream; a Reolink camera's RTSP and ONVIF are turned on if you agree | Reolink cameras and doorbells, ONVIF cameras, and any camera by its picture or stream address: motion, person, vehicle and animal detection (Reolink, ONVIF), a doorbell's press, a Reolink spotlight and siren, still pictures for notifications, for Chat and for a camera's card, and the stream addresses for other programs ([cameras](modules/camera.md)) |
| Printers (`printer`) | find printers on the network, or enter an address | network printers that speak IPP: their state, what needs attention, and each ink's or toner's level, read every 60 s; over SNMP where they answer it, their page count and drum and other units, a Brother's own values ([printers](modules/printer.md)) |
| Commands (`commands`, turned on by an administrator) | an administrator adds a command (a program and its arguments), a sensor read from a command, or a switch made of commands, each with its time and output limits, then lets people and groups use each on its page | programs on this machine, run without a shell as HomeSM's own user: commands rules and people run, values read on a timer, switches ([commands](modules/commands.md)) |
| InfluxDB export (`influxdb`) | send readings to InfluxDB: the database's address, version (1, 2 or 3), database or organisation and bucket, its password or token, and a HomeSM token that may see what is sent; optionally only some devices or capabilities | readings as they happen and each hour's statistics, written in batches to a database of one's own, caught up from the built-in history after an outage ([InfluxDB export](modules/influxdb.md)) |
| TP-Link Kasa and Tapo (`tplink`) | find devices on the network, or enter an address; the TP-Link account (the Kasa or Tapo app's e-mail and password) when a device needs it, and change it | Kasa and Tapo plugs (with their energy where they measure it), wall switches and dimmers, bulbs and light strips, and power strips with each outlet on its own, read every 30 s over their own local protocols ([TP-Link](modules/tplink.md)) |
| Broadlink remotes (`broadlink`) | find Broadlink remotes on the network, or enter an address; learn a button by pressing it on its remote (or give its Pronto or Broadlink code), forget one; reconnect a remote that moved | the RM4 pro, RM4 mini, RM4C, RM mini 3, RM pro and RM2 universal remotes: infrared buttons and, on the radio models, 433 and 315 MHz buttons learned and sent; temperature and humidity of those that measure, read every 60 s ([Broadlink](modules/broadlink.md)) |
| P1 smart meters (`p1`) | add a smart meter by how it is connected: a USB cable on this machine (pick its port, then the kind of meter, or let it find out), a network bridge (its address and port), or a HomeWizard P1 meter found on the network or by its address, its local API turned on in HomeWizard's app | the grid meter of a DSMR or e-MUCS P1 port: the energy drawn and returned by tariff, the power in all and on each phase with its voltage and current, the tariff in force, a Belgian meter's demand and peak, and the gas and water meters on its M-Bus at the times they read them ([P1 smart meters](modules/p1.md)) |
| Solar and batteries (`solar`) | add an inverter or battery by its maker (a SunSpec device, Fronius, a Tesla Powerwall 2 or Powerwall+, Huawei SUN2000, Sungrow SH), the way in where there are two, its address, its Modbus unit id or a Powerwall's customer password | its grid meter, inverter (with its strings) and home battery, each a device of its own: power every 5 seconds, totals every minute, a battery's charge, capacity, state, reserve and mode ([Solar and batteries](modules/solar.md)) |
| Tasmota (`tasmota`) | enter a device's address and its web password, or pick one found on the network; set the MQTT broker the devices use | plugs, switches, dimmers, colour lights, energy meters and sensors running Tasmota, read over HTTP every 30 s or pushed through the broker ([Tasmota](modules/tasmota.md)) |
| MQTT devices (`mqtt`) | set the MQTT broker, HomeSM's own or another; add the devices of a Zigbee2MQTT bridge or those announced in the MQTT discovery format | the devices other programs announce on an MQTT broker: Zigbee2MQTT, Z-Wave JS UI, ESPHome over MQTT, a program of your own ([MQTT devices](modules/mqtt.md)) |
| MQTT broker (`mqttsm`) | add or remove an MQTT account, forget a retained message, set up MQTT over TLS | no devices: HomeSM's own MQTT broker, where MQTT devices and programs meet ([MQTT broker](modules/mqttsm.md)) |
| UniFi (`unifi`) | enter a UniFi console's address and a local account made on it; follow phones and computers it sees | UniFi Network: the followed devices as presence, blocked and allowed on the network; access points, switches and gateways with their state, and each PoE port switched and restarted. UniFi Protect: cameras and doorbells (detections, rings, stream addresses, still pictures), Protect's sensors and lights ([UniFi](modules/unifi.md)) |
| FRITZ!Box (`fritz`) | find the box on the network, or enter its address (`fritz.box`), with a FRITZ!Box user; follow phones and computers it sees | the FRITZ!Box: its internet line, how long it has run, the guest Wi-Fi switched, restarting it, the followed hosts as presence; FRITZ!SmartHome's DECT plugs with their energy, radiator valves, buttons and blinds ([FRITZ!Box](modules/fritz.md)) |
| Phones on the Wi-Fi (`phones`, on Linux) | add a phone | a phone as present or away, from whether it is on the home network, to tell who is home ([phones](modules/phones.md)) |
| Home servers (`servers`) | add a Synology NAS (its address and an account), a UPS through Network UPS Tools (found on the network, or an address), or AdGuard Home (its address and account) | a NAS's use, temperature, volumes and disks, restarted and shut down; a UPS's state, runtime, load and charge, the power failing and coming back as events; AdGuard Home's figures and its protection and filters switched ([home servers](modules/servers.md)) |
| Network tools (`nettools`) | add a machine by its address, its MAC address or both; add the internet speed test and how often it runs by itself | whether a machine answers, waking it with Wake on LAN, and the speed of the home's internet, never measured by itself over mobile data ([network tools](modules/nettools.md)) |
| EV chargers (`charging`) | add a wallbox that connected to HomeSM over OCPP (its OCPP server set to this machine), which then gets a password of its own; add evcc by its address; set the port charge points connect to | wallboxes: each connector's state, power and the energy of its sessions, started and stopped, a current limit, out of service and back, restarted; evcc's loadpoints with its modes, its vehicles as cars with their charge and range while plugged in, and its site as one device: its grid meter, solar meters, home batteries and the home's use ([EV chargers](modules/charging.md)) |
| Cars (`cars`) | add a car account (Tesla, Volvo, Škoda, or BMW and MINI), remove one | the account's cars: charge, range, place, locks and climate as the maker gives them, with the commands it takes (none for BMW and MINI); they need the internet ([cars](modules/cars.md)) |
| Tailscale (`tailscale`, when `tssm` is installed) | connect to a tailnet (Tailscale's or a Headscale's) with an auth key or a sign-in link and its QR code; choose what the machine offers there; disconnect | no devices: the machine on a tailnet, so that HomeSM opens from anywhere on the devices signed in to it ([below](remote-access/README.md#tailscale), [Tailscale](modules/tailscale.md)) |
| WireGuard VPN (`wireguard`, when `tssm` is installed; off until turned on) | set up a tunnel to a WireGuard server of one's own: paste the configuration the server made, or make a key on this machine and type the server's values; change its settings; show this machine's public key; forget the tunnel and its keys | no devices: HomeSM's web page at the machine's address in the tunnel, for the server's side; its keys are in no backup ([WireGuard VPN](modules/wireguard.md)) |
| Other homes (`homes`, runs only while this home is linked to another) | link another home, then choose which of its devices show here | the chosen devices of other homes, live, with their commands passed on to the home they belong to ([other homes](modules/homes.md)) |
| Dynamic DNS (`ddns`, off until turned on) | choose the provider (DuckDNS, Cloudflare, deSEC, No-IP, Dynu, another dyndns2 service, or an update address with `{{ip}}`), give the name and its token or password, and see the first update; change how often the address is checked, IPv6, the echo service; update now; forget the name and its secret | no devices: one name kept pointing at the home's internet address, told to the provider only when the address changes and every 25 days, with a word when the internet provider shares the address; its token or password is in no backup ([Dynamic DNS](modules/ddns.md)) |

A module that is off is not running. One that stopped or froze is started
again by itself. A module that keeps failing is left
stopped after three failures in ten minutes, and Settings › Advanced shows
why, with its last log lines.

### Bluetooth sensors, near the machine and far from it

- **On the machine itself,** turn on Bluetooth and choose this machine's
  own Bluetooth: the module listens through its adapter (BlueZ).
- **On an SMHUB,** turn on Bluetooth. When the hub's own Bluetooth proxy
  holds the radio (the Bluetooth proxy mode `hci` on the hub's ESPHome
  page), the module listens through it by itself, with the key the hub came
  with; a hub whose ESPHome key was changed there takes that key under
  **Bluetooth proxies → This hub's own Bluetooth proxy**.
- **Far from the machine,** an ESP32 with ESPHome, `bluetooth_proxy:` and an
  API encryption key in its configuration hears what is near it. Add it
  under **Bluetooth proxies → Add a Bluetooth proxy**: pick it from what
  answers on the network, or enter its address, and give its key. The
  module listens through up to eight proxies, an SMHUB's own included.
- **Then add the sensors** with **Add a Bluetooth device**, the same way
  whichever radio hears them. A sensor that several radios hear is one
  device, with the strongest signal.

The module's page shows each radio and how it hears ([Bluetooth](modules/bluetooth.md#bluetooth-proxies)).

## Bring back a device that does not answer

A device that lost power, ran out of battery or went out of range says
**No answer** on its tile and its page, with why in plain words. Tap its
tile (or open its page), then:

1. **Reconnect.** Its module's way of bringing it back runs in a dialog
   that says what to do: switch it off and on again, put in a new battery,
   reset it as its model is reset. For a Zigbee device the network is
   opened for it for 4 minutes; when that ends without it, **Open again**
   gives it 4 more. A Wi-Fi device is searched for on the home network by
   its hardware address, also at a new address; a Bluetooth device is
   listened for.
2. **It is back:** the same device, with its name, room, rules, cards and
   history. The activity says **Reconnected**.
3. **A different device answered** (another one in pairing mode joined
   instead): if it is the new one, **Put it in its place**, which replaces
   the old device with it ([below](#replace-a-broken-device)), both already
   chosen.

A device whose module has no way to reconnect it shows what to check
(power, batteries, the distance to the radio, the Wi-Fi) and **Search
again** where its module adds devices; once it can be reached, it answers
by itself. A device that is back after a power cut shows what it said
before, its last known state, with **Not confirmed yet** until it reports;
HomeSM asks its module once to read it again.

## Replace a broken device

A relay, a plug or a sensor that broke is replaced without changing a rule,
a scene or the home screen:

1. **Pair the new one** as any device (**Add a device**). It may connect
   another way than the old one: a Shelly relay can replace a Zigbee relay.
2. **Put it in the old one's place:** on the new device's card that
   appears when it joins, **Is it replacing a device?**, and choose the old
   one (those that no longer answer come first); or on the old device's
   page, **Replace this device…** under its settings (**Replace it with a
   new one** when it left its network), and choose the new one (the newest
   come first).
3. **Read the check.** It lists everything that uses the old device, each
   rule, routine and scene, the cards on every home screen, helpers, who may
   use it, and says for each whether the new one does it too: ✓, or ✗ with
   why ("Power — the new one does not measure it"). When the devices have
   several parts (two sockets, two buttons), say which new part takes the
   place of which old one; the proposal takes the same part, else one that
   can do the same. A new device that something uses already must be freed
   first.
4. **Replace.** The old device now uses the new hardware: it keeps its
   name, room, rights and its place on every screen, and its history goes
   on, with the day marked on its graphs. The new device's own entry is
   gone. The old hardware is removed from its network if it still answers;
   a broken one that cannot be reached is said, and comes back as a device
   of its own only if it is paired again. The message afterwards says what
   keeps working and what does not ("1 rule uses Power, which the new device
   does not measure"), with **Undo**. Settings › History lists it too, to
   undo later.

When both are of one module that keeps something of its own for a device
(on a Zigbee network, its groups and the links other devices have to it),
the module is told, so that it can move that to the new one
([module protocol](contracts/module-protocol.md#a-device-replaced-by-another));
the message says when it could not.

## People and their rights

**Settings → People** adds the people of the home, each with their own user
name and password, and says what each may do:

- **In the whole home:** nothing, see, use, set up, or everything (an
  administrator). **More in some rooms** and **More for single devices**
  give more where it is needed: a guest one room, a child the lights of
  their room, a neighbour the front door. The widest that applies wins.
- **Locks, alarms and garage doors** need their own switch.
- **When:** always, or only at set times: a first day, a last day, and
  weekly hours ("Tuesdays 9:00–12:00" for the cleaner, "from Friday to
  Sunday" for a guest), in the home's time zone. Outside them the person
  cannot sign in, and a page they have open goes back to the sign-in page
  saying when their hours open again. Rules they made keep running. Within
  their hours the switch for locks applies as it does at any time, so a
  door can be theirs for those hours alone.
- **Only from the home network:** the person signs in and uses the home
  only from its own network, not from away; a tunnel module (Tailscale, the
  WireGuard VPN) counts as away, over IPv4 and IPv6.

A device's page shows administrators who may use it. Every change of rights
is in **Settings → History**, with who made it, and can be undone there.

**Two-step sign-in.** Under **Settings → Signing in** each person can turn
on a second step: after the password, signing in asks for the six-digit code
of an authenticator app on their phone (any app that reads an `otpauth://`
QR code). Turning it on asks for the password, shows the QR code, and takes
the first code the app shows; then ten recovery codes are shown once, to
keep somewhere safe, each good for one sign-in without the phone. Someone
who lost both their phone and their codes asks an administrator: their
dialog under **People** turns the second step off, and the history says who
did. A person turns it off themselves with their password.

Failed sign-ins are limited: after five within 15 minutes, for a user name
or from one address, the next waits 30 s, then longer. An IPv6 address
counts with every address of its /64, the network a provider gives one
customer, at home too: the devices that reach the home over IPv6 there
share one count, while an IPv4 address counts by itself.

**Someone who does not sign in.** "Add a person" without a user name and
password adds a child, a grandparent who never uses a screen, or anyone who
is only to be counted as home: they have no rights and nothing to sign in
with. An administrator gives them a user name and a password later, on
their page.

## Reach the home from away

HomeSM lets nobody in from outside until an administrator turns on a way in:
Tailscale, a WireGuard server of your own, a VPN you already have, Dynamic
DNS or HomeSM Remote Link. What each needs, how each is set up and which to
choose are on [Remote access](remote-access/README.md).

## Phones with the HomeSM app

The HomeSM app shows the home on a person's phone. It is a product of its
own, not the app HomeSM Server that makes a phone or tablet
[the hub](#on-an-android-tablet), and it is in no app store yet.

The HomeSM app on a phone reaches its home through the app's link, the same
way at home and from outside ([app's link](contracts/app-link.md)): TLS with
the hybrid key exchange to the home's own link key, which the phone knows
from pairing, and inside it a second layer keyed with a secret the phone
and the home share and nobody else has. These are not the phones the
presence module notices on the Wi-Fi.

- **Pair a phone** in **Settings › Phones › Add a phone**, signed in at a
  browser at home, with the phone on the home network: the page shows a
  code (a QR code, and its text to paste), the app scans it, and the page
  names the phone that used it with six digits, which the phone shows too.
  Pair it only when the numbers are the same; refuse it when they differ or
  the phone says the code was already used. The code works once, for 5
  minutes, and only on the home network. The first time, the home makes its
  link key and opens its port for the link (`--link-listen`, 8443).
- **Pair a phone only on your own home network.** The page and its code
  travel in clear on the home network. Someone who can read that network
  can take the code, but cannot pair unnoticed: their device shows other
  numbers than your phone, or your phone says the code was already used,
  and a second device on one code ends the pairing for everyone (the page
  then says so: start again, and check who is on your network). Someone who
  can change the traffic on that network can still pair a device of their
  own, because they can change the page and its numbers too. Adding a phone
  is refused through Remote Link or a tunnel, and the secret the two then
  share is derived on both ends from the code and that one connection,
  never sent. Afterwards the link no longer depends on the home network:
  from outside, through Remote Link, the phone uses the same link.
- **A phone is you:** it opens the home with your rights, with no password.
  A lost phone is removed in Settings › Phones or in your list of signed-in
  devices; its link ends at once.
- **"Through Remote Link: paired apps only"**, in Settings › Remote Link,
  off by default: with it on, a browser that comes through Remote Link sees
  only a short page that says the home accepts only its paired apps, the
  browsers connected that way are closed, and the app works as before. It
  is about Remote Link only: Tailscale and the WireGuard VPN reach the home
  as before. A browser trusts any certificate a public authority issued for
  the home's name; a paired app trusts only this home's link key and the
  secret it shares with it. Turn it on when the household uses the app away
  from home and nobody needs a browser there.
- The link's key and the phones' secrets are in no backup: after a restore
  the phones are paired again. A restore on the same machine keeps the home
  that was there in `before-restore-<time>/`, whose `secrets.db` still holds
  the old link key and phones' secrets: remove that folder once the
  restore is known to be good.

## Who is home

The top of the home screen shows who is home: a pill with the faces (each
person's initials in their colour) of the people who live here and are
home, and in words "Amy and Mia are home", "Nobody is home", "Everyone is
asleep", or "On holiday until Sunday". Each person has their own chip
beside it: **I'm home** or **I'm away**, one tap, and **Asleep** while they
sleep. A tap on the pill opens **Who is home**: who is home, asleep, away
or not known, and since when; visitors; and a holiday to start or end.
**People** lists everyone, and a person's page says how HomeSM knows
whether they are home.

- **Lives here or visits.** An administrator says on a person's page
  whether they live here or visit. A new person whose rights have hours (a
  cleaner, a guest for a weekend) visits; everyone else lives here. "The
  last person leaves", "everyone is home" and "nobody is home" count only
  the people who live here, and only those whose presence is known.
- **A phone or a tag tells HomeSM.** On a person's page, under **How HomeSM
  knows**, choose their phone on the home's Wi-Fi ([the phones
  module](modules/phones.md)) or a Bluetooth tag on their keys or in a
  school bag ([Bluetooth](modules/bluetooth.md)). The person is home as soon
  as one is seen, and away once all of them have been gone for a while: a
  phone counts as gone 10 minutes after it last answered, a tag 2 minutes
  after it was last heard, and then the person's own **Counts as away
  after** (2 minutes; up to 30). Saying "I'm home" or "I'm away" by hand
  always works too: the later of the hand and the phone wins. A phone or a
  tag that tells for someone is theirs: only they and administrators see
  it.
- **Before the home counts as empty.** Under **Settings → People**, choose
  motion sensors, doors or players that must be quiet for a while (10
  minutes; at most an hour after the last one left) before the home counts
  as empty, so that someone whose phone is asleep is not counted out.
- **A holiday** for the whole home, with dates, from **Who is home**: rules
  read it, and it ends when someone who lives here comes home, if it is to.
- **Privacy.** A person's history of coming and going is theirs and the
  administrators', kept as long as the rest of the history (10 days) and
  deleted on their page. A person may hide whether they are home from the
  others who live here (they are still counted), and may turn following
  their presence off: an administrator cannot turn it on again. HomeSM
  never keeps a place on a map.
- **Opening the door when someone arrives.** A rule that unlocks a door,
  disarms the alarm or opens the garage when someone arrives asks that
  person first, on a notification ("Unlock Front door?"), and does nothing
  without an answer within 2 minutes: a phone's address can be copied and
  a tag can be taken.

## Options of the core

| Option | Environment | Default |
|---|---|---|
| `--data <folder>` | `HOMESM_DATA` | `data` next to the program |
| `--listen <address:port>` | `HOMESM_LISTEN` | `0.0.0.0:8080`; on Windows `127.0.0.1:8080` |
| `--link-listen <address:port>` | `HOMESM_LINK_LISTEN` | `0.0.0.0:8443`; on Windows `127.0.0.1:8443`; on an SMHUB `0.0.0.0:8443`: where phones with the HomeSM app reach the app's link at home, open only once a phone was paired ([Phones with the HomeSM app](#phones-with-the-homesm-app)) |
| `--behind-web-server` | `HOMESM_BEHIND_WEB_SERVER=1` | off: take a visitor's address from a web server on this machine ([Behind a web server](#behind-a-web-server)); given here, it cannot be changed in Settings |
| `--own-page <name=where>` | `HOMESM_OWN_PAGE` | none: the button that opens this machine's own page, as in `--own-page "My NAS=5000"` ([The machine's own page](#the-machines-own-page)); given here, it cannot be changed in Settings |
| `--ui <folder>` | `HOMESM_UI` | `ui` next to the program, or `/usr/share/homesm/ui` |
| `--zeesm <file>` | `HOMESM_ZEESM` | `zeesm` next to the program |
| `--zwsm <file>` | `HOMESM_ZWSM` | `zwsm` next to the program |
| `--mtsm <file>` | `HOMESM_MTSM` | `mtsm` next to the program |
| `--thsm <file>` | `HOMESM_THSM` | `thsm` next to the program |
| `--tssm <file>` | `HOMESM_TSSM` | `tssm` next to the program: the Tailscale and WireGuard VPN modules' program |
| `--catalogue <url>` | `HOMESM_CATALOGUE` | `https://raw.githubusercontent.com/homesm/homesm-marketplace/published/catalogue.json`: where the marketplace's catalogue is read from, an `https` address. From any other address than this one no item is shown as Official: every item is marked as from another source, with that address's host ([The marketplace](#the-marketplace)) |
| `--browser` | | open the browser at HomeSM's address once it answers, and only that when HomeSM already runs on this computer; a start with no arguments does it by itself on the computer a person sits at |
| `--safe-mode` | | start with every module and rule off; not with `--demo` |
| `--remote-link <address>` | `HOMESM_REMOTE_LINK` | `https://api.home-sm.com/v1`: the account service the home's Remote Link connection asks ([Remote access](remote-access/README.md#homesm-remote-link)) |
| `--gateway <address>` | `HOMESM_GATEWAY` | `https://mcp.home-sm.com`: the connector gateway for AI assistants, `https://` and a host without a path. A home takes this address with `/mcp/v1` as the resource of a connection made through the gateway, and names its metadata when it refuses such a connection's token ([Use HomeSM from an AI assistant](#use-homesm-from-an-ai-assistant)). For a Remote Link of one's own, and for the test environment. HomeSM does not start with an address that is not one |
| `--demo` | | a public demo: a simulated home that anyone looks at without signing in and no one changes; only on an empty data folder or one a demo made ([A public demo](#a-public-demo)) |
| `--demo-story <folder>` | | with `--demo`: the folder of the story the demo home is made from, in place of the folder `demo` beside the program |
| `--demo-password <file>` | | with `--demo`: its door also asks for a password, another every week, worked out from the random key in the file ([The door](#the-door)); a file that is missing or holds no key stops the start |
| `--demo-site <origin>` | | with `--demo`: a website whose pages may ask for this password and show it, as in `https://example.com`; up to four; not with `--demo-open` |
| `--demo-newest <file>` | | with `--demo`: a file whose one line says which release is the newest, by which the door's page says whether this one is ([The door](#the-door)) |
| `--demo-map <address>` | | with `--demo`: where its map comes from, `https://tiles.openfreemap.org` or what hands that on from this machine, `http://127.0.0.1:<port>` ([Maps](maps.md#in-a-demo)). Without it the map is a drawn ground without streets |
| `--demo-open` | | with `--demo`: no door in front of it; for a machine of your own |
| `--updates <address>` | `HOMESM_UPDATES` | `https://raw.githubusercontent.com/homesm/homesm/updates`: where the channel files of HomeSM's own updates are read from, as `<address>/<channel>.json`, over `https` only. From an address of your own HomeSM also takes files that lie below it. Empty (`--updates ""`): HomeSM never looks for an update ([Updates of HomeSM](#updates-of-homesm)) |
| `--extra-roots <file>` | `HOMESM_EXTRA_ROOTS` | none: a file of further root certificates (PEM, 1 to 32 certificates, at most 256 KiB), read once when HomeSM starts and trusted beside the machine's own for every connection to the online services: to the update service and a release's files, to the marketplace catalogue's host and the items' hosts, to the account service and to the certificate authority it names. For services of one's own, and for the test environment. HomeSM does not start with a file it cannot read, one that holds no certificate, or a block that is not one |
| `--service-module <id>` | `HOMESM_SERVICE_MODULES` | a module a service manager runs with a right of its own (`phones`: `CAP_NET_RAW`; `thread`: `CAP_NET_ADMIN` and `CAP_NET_RAW`; `tailscale` with a tun device: `CAP_NET_ADMIN`); the core connects to it and never starts it |
| `--developer-module <id>` | `HOMESM_DEVELOPER_MODULES` | none: a module program of your own, which HomeSM connects to and never starts; also named by a line in the file `developer-modules` in the data folder; four at most; not with `--demo` ([A program of your own as a module](#a-program-of-your-own-as-a-module)) |
| `--developer-user <user>` | `HOMESM_DEVELOPER_USER` | the user HomeSM runs as: the user the programs of your own run as, by name or number |
| | `HOMESM_LOG` | `info`; also `trace`, `debug`, `warn` |

No option lets search engines in. A home is never meant to be found by one:
every answer says so in a header, `/robots.txt` keeps crawlers out of
everything, and a known crawler that comes to the home's public address all
the same is refused ([architecture.md, "Security"](architecture.md#security)).

## Behind a web server

When a web server on the same machine passes visitors on to HomeSM, turn on
**Settings › Connection › Behind another web server**. HomeSM then reads from
the web server who is at home and who is away. Without it, everyone who comes
through the web server counts as at home.

- Only administrators see the setting, and it is off until one turns it on.
- The web server must run on the same machine as HomeSM, or share its network:
  in Docker, with the host's network for HomeSM. From anywhere else the
  address is not believed.
- Caddy, Traefik and Apache send the address by themselves. nginx needs these
  lines:

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_read_timeout 1h;
}
```

## The machine's own page

A hub or a NAS often has a page of its own. **Settings › Connection › This
machine's own page** puts a button to it into the menu: give it a name and a
port, such as `5000`, or a whole address. Administrators see the button, at
home only: through Tailscale, the WireGuard VPN or Remote Link that page is
not reached. **Remove** takes the button away.

## The data folder

| File | Holds |
|---|---|
| `home.db` | what the home is: places, people, devices, rules, lists and their items, notifications, the record of changes |
| `secrets.db` | each person's second step for signing in: its secret and the hashes of its recovery codes; the home's Remote Link connection: what the home is to its account, and its keys (the hub key, the licence token, the home's certificate with its key) |
| `state.db` | the last value of everything, who is home |
| `stats.db` | 5-minute and hourly summaries |
| `history/<year>-W<week>.db` | readings, changes and the activity log of one week; weeks older than 10 days are deleted |
| `chat/<home>/` | one folder for each home that has chat: its conversations and messages in `chat.db`, their pictures in `pictures/` |
| `list-photos/` | the photos of lists' items, one file each |
| `map-tiles/`, `map-radar/` | map tiles and rain pictures kept for a while ([maps](maps.md)); fetched again when they are missing |
| `modules/<id>/` | each module's own data: a Zigbee network and its keys, the Z-Wave networks and their keys, the WLED lights it knows |
| `modules/app_<10 digits>/` | an app from the Marketplace: its files in `app/`, what it keeps in `state.json` |
| `apps-compiled/` | the apps' code compiled for this machine; in no backup, made again when it is missing |
| `marketplace/catalogue.json` | the marketplace's catalogue as it was last fetched, read from here every time it is used and fetched again when it is missing |
| `marketplace/catalogue.source` | the address that catalogue was fetched from; a catalogue kept from another address than the one HomeSM reads now is deleted |
| `backups/` | backups made on this machine, the newest ten |
| `update/` | HomeSM's own update: its record (`state.json`: the version an update installed, and how the last install ended), the channel file last accepted, and a release's file while it is fetched |
| `versions/<version>-<commit>/` | the version an update installed, unpacked from its archive: the program, its web UI and its subsystem programs. One is kept |
| `before-restore-<time>/` | the home as it was before a restore, until an administrator of the machine removes it |
| `moving/` | a home's package or a backup sent to bring a home in or restore one from, only while it waits; emptied when HomeSM starts |
| `run/` | the modules' sockets while HomeSM runs; in `run/developer/`, those of programs of your own |
| `developer-modules` | written by whoever administers the machine, never by HomeSM: the ids of the programs of their own that HomeSM attaches, one a line ([A program of your own as a module](#a-program-of-your-own-as-a-module)); no backup holds it and no restore brings one |

**Whose it is.** On Linux everything in the data folder is readable and
writable by the user HomeSM runs as, and by no other user of the machine:

- HomeSM gives itself, and with it the modules it starts, a file mask that
  leaves what they make to their own user (077): files with mode 0600,
  folders with 0700. Every database is set to 0600 when it is opened.
- When it starts, HomeSM takes the group's and the others' rights from
  every file and folder in the data folder's root that belongs to its user:
  whatever made them, such as a service that runs beside it. It leaves
  `run/` as it is, which holds only sockets with rights of their own, and
  what belongs to another user, such as a `developer-modules` that root
  wrote.
- The data folder's own rights are the machine's administrator's. Where
  they let another user pass (0755 with the systemd unit), that user sees
  the names in the folder and can open nothing HomeSM keeps there.
- The programs an administrator defines in the
  [Commands module](modules/commands.md) are not HomeSM's files: they keep
  the file mask HomeSM was started with.

## Backups and moving to another machine

**Settings → Backups** makes a backup now, lists the kept ones, downloads one
and restores one. A backup is one file: a consistent copy of every database
and every module's own data, radios' networks included, with a manifest that
lists each file with its size and SHA-256 hash. A home is moved to another
machine by restoring its backup there: on a machine of the same kind, and for
Zigbee with a radio of the same type, devices follow without being paired
again.

To restore, HomeSM checks the backup, stops, puts the restored home in place
when it starts again, and keeps the home that was there in
`before-restore-<time>/` in the data folder. A restore that a power cut stops
in the middle is finished by the next start, from where it was. A backup can
be restored wherever the disk has room for it: HomeSM keeps the file sent to
it while it unpacks it, so one from another machine needs about twice its
size free, and says so when there is less. The modules' keys and tokens
(each module's `private/` folder, which is in no backup) stay with the
machine: they move from the home that was there into the restored one,
whichever machine the backup came from. A module uses a key or token only
with the settings it was given for, and each Set up keeps it with the
settings it saves, a token kept by an empty field as well as one given
anew. So a restore of a backup made since a module's last Set up, and for
the WireGuard VPN since its keys or its server last changed (on the same
machine), keeps a tunnel and a name working. Restored from another machine, or from a backup made before such
a change (another provider, host, user name, name, key or server), a key
or token may not belong to the settings: Dynamic DNS keeps with a token or
password the provider, the host it is sent to, the user name and the name
it updates, so after a restore of another home's backup with the same
provider (two homes on one DuckDNS account, another Cloudflare zone,
another No-IP user) this machine's token is never sent with that home's
names. A module counts
one as missing when there is none or the one here was given for other
settings (for the WireGuard VPN its private key or its pre-shared key),
never uses it, says so on its line, and offers only Set up, to give it
again, and Forget.
HomeSM starts itself again for it, however it was started.

A machine with one home moves to a new machine this way, whole: download a
backup, set up HomeSM on the new machine, restore the backup there. Its
Zigbee network and the other radios' come along, so devices follow without
being paired again.

Two things a backup never holds: the keys of the home's
[Remote Link connection](remote-access/remote-link.md), and the app's link's key with the
phones' secrets ([Phones with the HomeSM app](#phones-with-the-homesm-app)).
A home that was linked to an account is not linked after a restore, on the
same machine or another, and an administrator links it again; the account
pages then offer the same home, with its name and its licence. Its phones
are paired again.

### Restore one home

Where an installation holds several homes, one of them goes back to a backup
without touching the others: **Settings → Backups**, **One home…** beside a
backup (or **One home from a file…** for a backup downloaded before), and
choose the home. The check says what happens: its rooms, device names and
rooms, rules, routines, scenes and screens go back to the backup's; a device
removed since comes back **Waiting for its device**; a device added since
stays; history is kept as it is. **Restore**, and HomeSM restarts with it. In
a building, of a flat with residents only its fixtures removed since come
back.

### Bring in a home

A home downloaded from another HomeSM (a `.homesm-home` file: one home of
another installation, or a flat its residents took along) comes into this
one as a home of its own:

1. **Settings → Backups → Bring in a home…**, and choose the file. On a
   machine set up just now it can take the place of the empty home the first run
   made.
2. **Read the check:** what comes in; the devices found here already (paired
   here before, they are recognised by their address); those that wait for
   their device; its people, who come without a sign-in (someone who signs
   in here already, by the same user name, is that person). Give it a name
   if a home here has its own.
3. **Bring it in.** HomeSM restarts with the new home. A home with a time
   zone and location of its own keeps them; one that used its
   installation's uses this one's.
4. **Pair the devices that wait,** each as a new device (**Add a device**).
   A Zigbee device, a Shelly or a WLED is recognised by its address and takes
   its place by itself, with its name, room, rules and history. One that is
   not the same hardware is put in its place from its page, **Replace it with
   a new one**, as a broken device is ([above](#replace-a-broken-device)).
   Give sign-ins and rights to its people under **Settings → People**, and
   link its other homes again with Multihome.

### Move a home to another hub

A home of several on this machine (a garden flat that gets a machine of
its own) moves out in three steps, from **Settings → Homes → Homes on this
hub**, **Move to another hub…**:

1. **Download it,** with its history if you want it.
2. **Bring it in** on the other machine, as above.
3. **Remove it from this hub.** The check lists what goes: its devices leave
   their networks here (to be paired on the other machine; one whose module
   does not run here is said, and is to be reset), and its rooms, rules,
   screens, lists, history and the presence there are deleted. People stay
   people of this installation. It is not undone.

The first home stays: it is the installation's. To move it, move the whole
installation, by a backup.

## Updates of HomeSM

HomeSM looks for a new version of itself 24 hours after it last looked, and
when an administrator opens **Settings → Updates**. An administrator then
sees "Version X is available", there and as a notice on every page: what is
new, how much there is to download and about how many minutes it takes.
Nothing is downloaded or installed until one of them presses **Update**. The
page follows the steps, HomeSM starts again, and the new version runs.
An administrator who does not want HomeSM to look by itself turns **Look for
new versions automatically** off on that page: HomeSM then asks for nothing,
neither daily nor when the page is opened, until somebody presses **Look for
updates now** or chooses another channel.
The calls are in the [API](contracts/api.md#updates-of-homesm-itself), the
reasons in
[architecture.md, "Updates of HomeSM itself"](architecture.md#updates-of-homesm-itself).

It is the same however HomeSM was installed. The program knows that from one
word in the file `installed-as` beside it, which the package or the image
brought:

| Installed as | `installed-as` | Update |
|---|---|---|
| An archive for Linux or macOS, or for Android in Termux | `archive` | HomeSM installs it |
| The container image | `image` | HomeSM installs it, from the Linux archive of the machine |
| The SMHUB package | `smhub_package` | HomeSM installs it, from the RISC-V Linux archive |
| The Windows archive | `windows` | HomeSM installs it |
| The Android app HomeSM Server | none: the app says it (`android_app`) | the button downloads the new app, and Android asks before it installs it over the old one, which keeps the home |
| Anything else: a developer's build, a program copied without the file | none | HomeSM tells of a new version, and installs none |

A demo looks for nothing, and neither does a HomeSM started with an empty
address (`--updates ""`), which says so on that page.

**After the press**, HomeSM:

1. reads the channel's file again, fetches the release's file for this
   machine from the address in it, never more bytes than the channel file
   states, and holds it against the SHA-512 and the length stated there;
2. unpacks it into the data folder, `versions/<version>-<commit>/`, and runs
   the new program once to say its version;
3. makes a backup of the home, as Settings → Backups does;
4. starts again, as the new version.

An install that fails at one of the first three changes nothing: Settings →
Updates says why, and the button is there again.

**The program that was installed stays as it is.** It is never written:
`/opt/homesm`, the image and the folder of `homesm.exe` keep the version they
came with. At every start that program looks into the data folder and gives
way to the version an update installed there, with the same options and with
that version's own web UI and subsystem programs. Of the options it reads
only where the data folder is; the version that runs checks them, so a
command may name an option that only a later version knows.

- **On Linux, on an SMHUB, in a container, on a Mac and in Termux** the new
  version takes the program's place in the same process. A service manager
  and a container see one program that goes on; nothing outside HomeSM has to
  start it again.
- **On Windows** the program starts the new version and waits for it, so two
  `homesm.exe` run. **Close HomeSM** in the icon's menu stops both, as closing
  the window or Ctrl+C does in a terminal.
  Windows may ask once more whether HomeSM may use the network, because the
  new version is another file.
- **When the machine cannot start the new version's program at all,** the
  installed program runs itself, deletes that version, and Settings → Updates
  says that it did not start.
- **A newer archive unpacked by hand, a newer package or a newer image wins:**
  when the program the machine starts is newer than the version in the data
  folder, it runs and that version is deleted.
- **The services beside the core** (`homesm-phones`, `homesm-thread`,
  `homesm-tailscale`; on an SMHUB `homesm-phones` and `homesm-thread`) keep
  running the programs in `/opt/homesm` until a newer archive or package is
  installed there.
- **One update at a time**, and one version kept in the data folder. What an
  install that was cut off left there (HomeSM was stopped, the power went) is
  removed at the next start.
- **The first start of a version that stores history in a new layout** takes
  longer than other starts: before the home opens it builds `stats.db` and
  each week's history file again in that layout, beside the file, and logs a
  line for each with its rows and time. Measured on a PC, quiet and under
  load, the [typical home](targets.md#targets) (a year of statistics, and the
  weeks of history kept for its last 10 days) takes 5 to 9 s, and the stress
  load (about 2,450 values) 30 to 60 s; an SMHUB or a Raspberry Pi takes
  roughly ten times that. Each file is built beside itself, so the disk needs
  room for the largest of them with its log and a tenth more for `stats.db`,
  which grows by about 4 %, or a fifth more for a week's file, which grows by
  about 15 %: about 2 GB for the stress load's `stats.db`, and 410 MB for one
  of its week's files. A `stats.db` that cannot be built again (the disk too
  full) stops the start; a week's file that cannot be is left as it is, and
  its week's graphs stay empty.

**Channels.** The channel is `stable` unless an administrator chooses `beta`
(what may become the next release, and each release) or `dev` (every build of
a merge). Their numbers say which they are: `1.0.0-beta.1`, `1.0.0-dev.1`.

**Where the files come from.** The channel files are plain files on the
branch `updates` of HomeSM's repository on GitHub, read from
`https://raw.githubusercontent.com/homesm/homesm/updates/<channel>.json`, or
from the address given with `--updates`. HomeSM takes a release only from the
releases of that one repository, over HTTPS, and only a file with the checksum
and the length its channel file names; a channel file that names a file from
anywhere else is refused whole. GitHub answers a file's address with one at
its own storage, which HomeSM follows over HTTPS only. Whoever controls that
repository decides what homes are offered. A first install of any kind, and
the Android app's new file, are as trustworthy as their download
([update files](contracts/update-files.md#what-protects-each-kind-of-install)).
Someone who runs their own update service gives its address with `--updates`,
and with `--extra-roots` the root certificate of an authority of their own.
HomeSM then takes files from below that address as well.

### Go back to the version before

A new version that starts and turns out not to suit is left by hand. The
version the machine was first given is still there, and so is the backup made
before the update; what the home recorded since is lost.

1. **Stop HomeSM** (`sudo systemctl stop homesm`, on an SMHUB
   `sudo rc-service homesm stop`, `docker stop homesm`, or close its window).
2. **Delete the folder `versions`** in the data folder.
3. **Restore the backup made before the update:** in the data folder, unpack
   it into a new folder `restore-pending` and put an empty file named `READY`
   beside its files. Then start HomeSM. It puts that home in place, and keeps
   the one that was there in `before-restore-<time>/`.

Backups are named by the time they were made (UTC). On Linux from the archive,
the last two steps are:

```sh
cd /var/lib/homesm
sudo rm -r versions
sudo ls backups
sudo -u homesm mkdir restore-pending
sudo -u homesm tar -xf backups/<backup>.tar -C restore-pending
sudo -u homesm touch restore-pending/READY
sudo systemctl start homesm
```

On an SMHUB, all three steps, in a shell as root (`sudo sh`):

```sh
rc-service homesm stop
cd /opt/homesm/data
rm -r versions
ls backups
sudo -u homesm mkdir restore-pending
sudo -u homesm tar -xf backups/<backup>.tar -C restore-pending
sudo -u homesm touch restore-pending/READY
rc-service homesm start
```

In Docker the same commands, from `rm` to `touch` and without `sudo`, are given
in the volume, in a small container with a shell and as the user HomeSM runs
as there; `docker start homesm` is the last step:

```sh
docker stop homesm
docker run --rm -it --user 10001 -v homesm-data:/data -w /data alpine sh
```

On Windows, in PowerShell in the folder `data`:

```powershell
Remove-Item -Recurse versions
mkdir restore-pending
tar -xf backups\<backup>.tar -C restore-pending
New-Item restore-pending\READY
```

This goes back to the version the archive, the package or the image brought.
For another one, install that version's archive or image, and do the same.

## When something is wrong

- **Safe mode** (Settings, or `--safe-mode`) starts HomeSM with every module
  and rule off, and with no program of your own attached. Turn modules on
  one by one to find the one that breaks the home.
- **A device does nothing:** its page shows what happened to it and why, with
  each command's outcome and evidence.
- **Logs:** the core writes to standard error (the journal under systemd,
  the window it was started in by a double-click, `homesm.log` beside the
  program on Windows, `/var/log/homesm.log` on an SMHUB); each
  module's last lines are under Settings › Advanced.

## A public demo

`homesm --demo` runs the program as a demo for everyone: a simulated home
that anyone opens without signing in and no one changes. It is the same
program as in a home, so the demo shows what the build does.

```text
homesm --demo --data /var/lib/homesm-demo --listen 0.0.0.0:8080
```

### The door

In front of a demo stands a door that keeps robots out: nothing of the demo,
not a page, a file or an answer of the API, is given to anyone whose browser
has not solved a small puzzle first. It does so by itself, on a page of the
demo's own. Search engines, scripts and AI assistants get no further
([the rules](contracts/api.md#the-door)).

For a preview the door also asks for a password, which is another every
week, and a website shows it to its visitors:

```text
openssl rand -hex 32 > /etc/homesm-demo/key
homesm --demo --demo-password /etc/homesm-demo/key --demo-site https://example.com
```

- **The key's file** holds one line, at least 32 random bytes in hexadecimal
  or base64; only HomeSM's user should read it. It is read once, at the
  start. A demo whose file is missing, cannot be read or holds anything else
  does not start: it never opens by mistake.
- **The password** is two English words and two digits, `maple-lantern-27`,
  worked out from the key and the week, so nobody has to change it. A week
  begins on Monday, 00:00 UTC, by the machine's clock; the last one's
  password is taken for a day longer. Whoever was let in stays so for 7 days.
- **The language** is chosen below the password, among all that HomeSM has;
  at first it is the browser's. The demo opens in it. The visitor's city
  ([below](#what-a-demo-shows)) is the last field.
- **`homesm demo-password <file>`** prints this week's password of the demo
  whose key is in the file, for whoever runs the server.
- **`--demo-site`** names a website that shows the password: the pages of
  this origin, and of no other, may ask the demo for it
  ([how](contracts/api.md#the-door)). It is written as a browser writes it,
  without a path; plain `http` only for this machine. Given more than once,
  up to four times, the door's page leads to the first, at `/demo/#open`, and in another
  language at the folder of its tag in small letters (`/de/demo/#open`,
  `/sr-latn/demo/#open`).
- **`--demo-newest <file>`** lets the door's page say whether the demo runs
  the newest HomeSM. The demo looks for nothing itself: what keeps the server
  up to date writes the file each time it has looked, one line of the newest
  release's version, its commit (7 to 40 hexadecimal digits, small letters)
  and when it was made, in seconds since 1970, with one blank between them:
  `1.0.1 9a8b7c6 1798675200`. It is read at most once a minute. The page says
  "Latest version" or "Newer version: 1.0.1" beside the number and the day of
  the build that runs, and only that number and day when the file is missing,
  says anything else, or was last written more than two hours ago.
- **Another key** ends every pass and changes the password at once: another
  file and a restart.
- **Without `--demo-password`** the demo is public: the door only keeps
  robots out, and the next visit after 12 hours, or after a restart, passes
  it again by itself.
- **`--demo-open`** takes the door away, for tests and for a machine only you
  reach. It goes with neither `--demo-password` nor `--demo-site`.
- `/robots.txt` and `/api/v1/health` are answered without a pass, for
  crawlers that ask and for the service manager.

### What a demo shows

- **The story.** At the first start on an empty data folder HomeSM makes the
  demo home from a story: the folder `demo` beside the program, or the one
  `--demo-story <folder>` names. The packages for Linux on x86-64 and ARM64
  and for Windows, and the container image, hold one: a family in four
  homes, whose months are told to the program one moment after another, by
  its own API and at the times they happened, so that lists, chat, the
  activity and the energy have a past. It is told around the day the demo
  starts, and ends now. Until the home is made, every request to the API is
  answered `503`, `/api/v1/health` too, and may come again two seconds later:
  a health check, as the container image has one, says when it is there. A
  story that cannot be told as it is written stops the program with the
  file, the moment and the reason.
- **The visitor's city.** With `cities.tsv` in the story's folder the door's
  page, where it asks for a password, lets a visitor choose the city the demo
  is set in ([how](contracts/api.md#the-visitors-city)): a line a place, the largest
  first, with its name, its country's code, latitude, longitude, time zone and
  other names (`|` between them), at most 60,000 of them in 4 MiB.
  `city-names.tsv` beside it says what each language calls the well-known
  ones; its first line names the languages. The list in this repository is
  made from GeoNames' by `tools/demo-cities.mjs`. The demo takes about 7.5 MB of
  memory for it; without the file nobody is asked, and the home is in London.
- **The map.** With `--demo-map https://tiles.openfreemap.org` it shows the
  streets of the visitor's city ([maps](maps.md#in-a-demo)). On a public
  server the demo itself should reach nothing outside: there a proxy on the
  same machine hands on that one service, and the option names it,
  `--demo-map http://127.0.0.1:<port>`. Without the option the map is a drawn
  ground without streets.
- **The story in other languages.** It is told in English, and the web app
  shows its rooms, messages, events and lists in the visitor's language when
  the folder has them: one file a language, `texts/<tag>.json` in the story's
  folder (`de`, `sr-Latn`, `zh-Hans`), at most 512 KiB each and 60 of them.
  A file is `{ "format": 1, "texts": { "Kitchen": "Küche", "{device} is
  still open.": "{device} ist noch offen." }, "called": { "Eva": "Eva" } }`
  ([what each part is](contracts/api.md#a-demo-told-in-another-language)).
  The files are read at every start, also when the home is made already. One
  that is not as it must be is left out, with a line in the log that says
  why; a language without a file sees the story in English.
- **Without a story** the program makes a small home from a description
  inside it: five rooms, the simulated module's demo home of 29 devices
  ([simulated module](development/simulated-module.md#the-demo-home)), two
  people whose presence follows a simulated phone and a tag, three rules, a
  scene, and the history of the two days before, drawn around what the
  devices read at that moment. The simulated devices keep reporting and the
  rules keep running, so the history goes on. An emptied folder comes back
  as the same home; only the ids of devices differ.
- **Visitors.** Nobody signs in. Every visitor sees the home as its first
  resident, an administrator, does: every page, with its controls. In a
  story's home they may look as another of the people it offers, a child or
  a cleaner, and see what that person sees. A banner at the top says that
  this is a demo, that nothing changed here is kept, and which version and
  build it is; in the story's home it also changes between the resident's view
  and the child's.
- **What a visitor may try**, in a story's home: its lights, plugs, blinds,
  heating, fans, players and the vacuum, room by room or one by one, and the
  scenes made of them ([the list](contracts/api.md#a-demo)). Rules hear it
  as in any home. No text a visitor writes reaches the home. Three minutes
  (the story may say otherwise) after the last thing that was tried, and at
  the latest ten minutes after the first, the home is put back: by the
  story's own scene, and by the simulated devices, which go back to their
  plans. The activity keeps what was done for ten minutes, and the runs of
  the rules it started until the folder is emptied.
- **This machine.** The device "This machine" shows the server's load,
  memory, storage and temperatures, as in a home. Nothing says which machine
  it is: the device has no name of its own, no model and no version of its
  system, and Settings › About names no model.
- **What is refused.** Everything else that is not reading: other commands
  (locks, the alarm, gates, valves, the stove, the car), settings, people,
  modules, rules, lists, messages, backups, signing in and out. A control
  that is used answers "This is a demo, so this is turned off." Reading is
  refused for this machine's network connections, backups, a home's package,
  a flat's export and chat's. The rule editor still checks a rule as it is
  built, and in a story's home tries it on the days before, since neither
  keeps anything; saving it is refused.
- **The Marketplace** lists what the story brought, and installs nothing. No
  catalogue is fetched.
- **Modules.** Only the simulated module runs. The Modules page lists the
  others as not available in the demo.
- **The network.** The core makes no connection out of the machine: maps
  have no tiles, no address search and no rain radar, and no module that
  reaches a network or the internet runs. A firewall that blocks outbound
  traffic changes nothing a visitor sees.
- **AI assistants** do not pass the door. With `--demo-open` the local MCP
  server answers without a token, as the same guest: the tools that read
  work, a tool that changes anything is refused. It answers this machine and
  private networks only, as in a home, so it is reachable through a proxy on
  the same machine or network.
- **Limits**, for all visitors together: 200 event connections, 40 of them
  at most from one address; 100 requests
  a second to the API, the event connection and the MCP server, 1,200 in a
  burst, 20 a second and 600 in a burst of them from one address; 120 MCP
  calls a minute. A request beyond them is answered `429` and says when it
  may come again. `/api/v1/health`, for whoever watches over the demo, and
  the web UI's files are not counted. The MCP server's 8 sessions are
  shared. What visitors try has a limit for each of them as well. An address
  is the last one in `X-Forwarded-For`, an IPv6 address by its /64: the
  proxy in front of the demo adds the visitor's
  there, or the visitors share one visitor's part ([the
  figures](contracts/api.md#a-demo)). None is for the day, so that whoever
  comes late finds a home they can try.
- **A proxy in front of HomeSM**, for a demo or a home, closes its idle
  connections to HomeSM within 30 s, for example after 25 s (nginx:
  `keepalive_timeout` in the `upstream` block; Caddy: `keepalive` of the
  `http` transport; any other proxy: how long it keeps an idle connection to
  the server open for the next request): HomeSM closes a kept-alive
  connection on which no request comes for 30 s, and a request a proxy sends
  on it just then gets no answer.
- **The data folder.** `--demo` starts only on an empty folder (nothing but
  `run/` and the count of starts) or on a folder whose home a demo made,
  which is marked in its `home.db`; the mark is the first thing a demo
  writes there. On any other folder it stops with a message and changes
  nothing, so a real home is never shown to everyone. A demo home in turn
  starts only with `--demo`.
- **A start that fails.** A demo takes its port before it touches the
  folder, so a port that is in use leaves the folder as it was. When HomeSM
  stops before the home is finished (it was stopped during an update, the
  power failed in the middle of a write, or the simulated module did not
  start in time), the next start with `--demo` empties the folder, all but
  `run/`, and makes the home again: the mark says that a demo made
  everything in it. A service manager that restarts HomeSM brings the demo
  back by itself.
- **No safe mode.** A demo never starts in safe mode, which no visitor could
  leave: starts that failed are not counted towards it, and `--safe-mode`
  together with `--demo` is refused.
- **Keeping it fresh.** Whoever runs the demo empties the folder when a new
  build is installed and once a day; the next start makes the home again. A
  story's home is told around the day it was made.
- **A folder that grows.** What visitors do adds little: it is forgotten after
  ten minutes, and the files use its room again. Should the folder of a
  story's home pass 100 MB all the same, the demo makes its home anew once
  nobody has asked for anything for five minutes, and past 150 MB at once
  (each at least 25 MB more than the folder held at the start, and sooner on a
  file system with less room: once six, or eight, tenths of what was free at
  the start are taken). HomeSM ends in good order and starts again, empties
  the folder, all but `run/`, and tells the story. Open pages wait for it and
  load themselves again.
- **Starting again.** HomeSM starts itself again for it in the same process,
  so a service manager or a container sees no end. A proxy in front does best
  to try again for ten seconds while nothing listens.
- **Memory.** A story's home takes about 190 MB while it is made and 160 MB
  with 200 pages open, 70 MB of each being the data folder when that is kept
  in memory. With room for the folder to grow, 512 MB are enough.

## Arrange your home screen

The home screen arranges itself: every room shows a card for each of its
devices, a forecast for the weather and a thermostat for a thermostat. A
card says what each value is ("Processor 2 %", "Memory 61 %"), and a tap
on a value shows its last 24 hours or 7 days. To change the screen, tap
**Edit** at the top. Every card then has a pencil.

1. **Tap a card** to change it. Its sheet shows it as it will look:
   - **Size**: small, wide, large or the whole width, shown as pictures. The
     cards flow, so a small card fills a gap a larger one leaves, but for a
     page with a heading or a note: its cards stay below theirs.
   - **Show as**: a speaker as a tile or a player, a weather service as a
     tile or a forecast, a thermostat, a list, a camera as a tile or its
     picture.
   - **What it shows**: up to four of a device's values, from any of its
     parts ("Memory in use" of the machine, its "Space used" on the data
     disk), each listed with its reading now; a meter's energy also as
     what it used today. The first is the main one, shown largest; the
     arrows move a value up or down, and **Back to the usual values**
     returns to what suits the device. Turn its controls off to make it a
     card to look at. Other cards ask what suits them: how far back a
     graph goes, the hours or the days of a forecast, the lowest and
     highest of a gauge.
   - **Icon** (for someone who may set up the device): its kind's, or one
     of the icons shown. It is the device's own, saved at once, and shows
     wherever the device does; its page has the same choice under
     **Settings**.
   - **Show it**: always, or only while someone is home, while nobody is,
     after sunset until sunrise, in daylight, or while a value of a device
     is above or below a number or is a state ("the balcony door is
     open"). The card comes and goes as that changes; while editing it
     stays, faded. The sun's times need the home's location (Settings ›
     Home).
   - **Name on the screen**, **Move earlier** or **later**, **Add to
     favourites**, the **pages** it is on, and **Hide** or **Remove**.
2. **Add a card** at the end of a room or a page shows suggestions for that
   room first ("Lights in Living room", "Living room at a glance",
   "Temperature graph"), each as it will look, then every kind of card: a
   device, a room at a glance, devices of one kind, a value with its
   history, a gauge, a forecast, a routine or a scene, a player, a
   thermostat, a list, a camera's picture, a floor of the plan, a heading
   or a note. A camera's picture is renewed every 10 seconds while you look
   at it (every minute for a camera behind its maker's cloud, such as Ring),
   and at once when the camera sees someone or its doorbell rings; a tap
   opens it large, with **New picture** and your other cameras. HomeSM keeps
   the picture in memory only, for 10 minutes after someone last looked. A
   camera on a battery takes one only when you tap or it sees something.
   A floor of the plan shows its rooms with the lamps that are on, where
   someone is (a dot for each person a room sensor follows) and what is wrong,
   such as water; tap a lamp to switch it, and anywhere else to open **Plan**.
   It shows the floor you looked at last, or always the one you choose.
3. **Undo** in the bar on top goes back one change at a time. **Done**
   saves; the message that says so offers **Undo** for the whole edit, and
   **Settings → History** keeps it with every other change.

**At the top** of the screen, while editing, chooses what the top
shows: the **status lines** (the short summary under each room's name and
the home's, such as "22 °C · 2 lights on · Balcony door open", where a tap
on an item lists the devices it counts and the lights' list has **Turn all
off**) and each **badge**: who is home, the alarm, the weather now,
energy, and alerts (water or smoke, devices that left their network or do
not answer, low batteries, modules that stopped).

With a mouse, a card can also be dragged onto another. The arrows beside a
room's name move it up or down or hide it; **New page** makes a page of
your own ("Bedtime"), shown as a tab above the rooms. The arrangement is
yours: an administrator can make it everyone's with **Use for everyone**,
and **Use the home's screen** goes back to it.

## A tablet on the wall

Any browser can be a panel on the wall that shows one page of the home
screen and nothing else. Sign in on the tablet, then either open
**Settings › This browser › Wall panel**, choose what it shows (the home
screen or a page of your own, such as "Hall") and tap **Make this a wall
panel**, or open the address `http://<the machine>:8080/?panel` (the home
screen) or `…/?panel=<page>` (a page of your own; Settings shows the exact
address).

The panel fills the screen at the first touch, has larger cards and
buttons, and no menus. It keeps the screen on where its address is a secure
one (`https`), as browsers allow it only there; at `http`, set the tablet
itself to keep its screen on. On the panel a visitor can switch the lights
but cannot reach the settings, the devices' pages or the editor. Between
sunset and sunrise the screen is dimmed; a tap brightens it for a minute.
The sun's times need the home's location (Settings › Home).

To leave the panel, hold the lock in the bottom corner for two seconds and
sign in. The tablet then shows the whole app again, signed in as the
person who signed in.

## Listen to the radio

HomeSM plays radio stations from radio-browser.info, a free directory of
stations kept by its community, on speakers and media players that play an
address: Sonos speakers and other UPnP media players
([UPnP](modules/upnp.md)), Chromecasts and Google speakers
([Google Cast](modules/cast.md)).

1. Turn on **Online services**: **Add a device › An account or a
   service** does it.
2. Open a speaker's page, or its tile's controls, and choose **Radio**.
3. Search by name, country, language or kind of music, and tap a station
   to play it. It is kept among the home's stations, so next time it is in
   the list at the top; the bin removes it.

The stations kept are one device, **Radio**, with a part for each station:
it can be renamed, put in a room and given to people like any device, and a
station renamed there keeps its new name. Playing a station needs the right
to control the radio and the speaker; finding and removing stations needs
the right to set up the home. The home keeps at most 50 stations.

**In a rule,** add **Do something with a device**, choose the speaker and
**Play an address**, and pick the station instead of typing an address: the
rule then tunes the station in first, so the address is the one the
directory gives now, and plays it. Such a rule needs the internet. The
example [`radio-in-the-morning`](../contracts/examples/rules/radio-in-the-morning.rule.json)
plays a station on weekdays at 07:00.

Each time a station is played, radio-browser.info is asked for its address
and counts it as someone listening, as it asks every program to do. A
search sends what was typed; nothing about the home or its people is sent,
and the directory's station logos are not loaded. When the directory
cannot be reached, the address it gave before is played. How it works:
[online services, "Internet radio"](modules/online.md#internet-radio).

## Say things on the speakers

HomeSM says sentences on the same speakers and media players, in a voice
from ElevenLabs, a text-to-speech service: "Someone is at the front door",
"The washing is done", "It is 3 °C outside". It needs an ElevenLabs account
of your own and the
internet; ElevenLabs counts the characters spoken against your plan.

1. On elevenlabs.io, make an API key (Developers › API keys) with the
   rights **Text to Speech** and **Voices** (read).
2. Turn on **Online services**, then **Add a device › An account or a
   service › Online services › Add a voice from ElevenLabs**: give it a
   name, paste the key, and choose one of your voices. The voice is a
   device of its own; the key stays in the module's data folder.
3. On the voice's page, **Try a sentence** says one on a speaker you
   choose.

**In a rule,** add **Say on a speaker**: what to say (values go in braces,
as in a notification), the speakers, and the voice; from the step's menu,
a volume to say it at (the volume before comes back afterwards), another of
the voice's voices, or more speakers. The step waits until the speakers
have said it, so two sayings one after the other do not cut each other
short. What a speaker played before is not resumed. The example
[`say-at-the-door`](../contracts/examples/rules/say-at-the-door.rule.json)
says who rang, and sends a notification when the speakers cannot.

The speakers fetch the clip from HomeSM itself, at its address on the home
network, so HomeSM must answer there, as it does on Linux
(`--listen 0.0.0.0:8080`) and on an SMHUB (port 8090). On Windows it
answers on `127.0.0.1` unless started with `--listen 0.0.0.0:8080`. How it
works:
[online services, "A voice from ElevenLabs"](modules/online.md#a-voice-from-elevenlabs)
and [rules, "Say on a speaker"](contracts/rules.md#say-on-a-speaker).

## Several homes on one machine

A machine that reaches more than one home of a family (a house and its
garden flat, a holiday cottage on the same plot) holds each as a home of its
own, with its own rooms, devices, rules, routines, scenes, screens and
history. With one home nothing of this shows.

1. **Add another home:** an administrator opens **Settings → Homes → Homes
   on this hub** and chooses **Add another home**, with its name. The new
   home opens, empty.
2. **The switcher** at the top of every page now says which home the page
   shows and lists the others. Each browser tab shows one home: two tabs can
   show two homes.
3. **Add devices to it:** **Add a device** asks **Which home is it for?**,
   the home shown first. A Zigbee pairing window, a search of the network or
   a set-up conversation is that home's, and what joins goes there. One home
   at a time opens a pairing window on a network: while the garden flat's is
   open, the house's waits ("This network is adding devices to another home
   now").
4. **Move a device** to another home from its page: **Move to another
   home**, by an administrator. It leaves its room and takes its history
   along; rules, scenes and screens of the home it left no longer find it.

People and their rights are the installation's: someone's right for the home
covers every home, and a right for a home under **Who may use it** gives that
home alone (the neighbour who waters the cottage's plants). A person sees the
homes they have rights in. Modules, networks, backups and updates are the
same for every home, and so are the time zone and the location, set in the
first home's **Settings → Home**, unless a home has its own: another home's
**Settings → Home**, or **Time zone** on it in **Settings → Homes** (for
anyone who may configure it), chooses "The same as" the first home or its own
zone and location, which its rules, hours and screens follow at once.
**Settings → Homes** also renames a home and removes one that holds no
devices, with its rooms, rules and screens; the first home stays. A home far
away can have a machine of its own: link it with Multihome (below). A home that
gets a machine of its own moves there with **Move to another hub…**
([above](#move-a-home-to-another-hub)).

## Look after several homes

Someone who looks after several homes (an installer, the family's holiday
house, a parent's flat) sees and uses them all from their own home with
**Multihome**. Each home keeps its own HomeSM; nothing changes for the
people who live there.

1. **Turn it on** for yourself: **Settings → Homes → Look after several
   homes from here**. A **Homes** tab appears first in the menu, with this
   home as its first card, then the other homes on this machine.
2. **In the other home**, someone who administers it opens **Settings →
   Homes** and chooses **Make a code**, for themselves or for one of
   that home's people (the link will have that person's rights there, to see
   and to control). The code is shown once and works once, for 15 minutes.
   The page also shows that home's address as the browser reaches it.
3. **In your home**, on **Homes**, while you are at home, choose **Add a
   home** and enter the other home's address (`http://192.168.1.20:8080`) and
   the code. Your home must reach that address: on the same network, or
   through a VPN between the two.

Each card says whether the home answers, how many devices it has and how
many do not answer, its networks ("Zigbee · Working · 23 devices"), what
needs attention (an alarm, a module that fails, a device that left its
network, a low battery) and when something last happened there. Tap a card
to open that home as it always looks; the switcher above the page says which
home you are in and takes you back. Through a link you see and control, as
that person may there; settings, rules and people of that home are changed by
signing in there.

**Use a device of another home here:** in a rule, a routine, a scene, a
recipe or a card of the home screen, the list of devices ends with **Your
other homes**. Pick a device
there and confirm "Show Home-1's Hall switch in this home?": it becomes a
device of this home, shown as "Hall switch · Home-1" with a small home badge,
usable in rules here like any other. It has no room here: the home screen
keeps such devices folded under "From Home-1" after the rooms. When that home cannot be reached, the device says "Home-1 not
reachable", rules that use it do not start (their runs say why), and they are
marked "Depends on Home-1".

**Remove a link** from a card's **…** menu: only the link goes; the other
home and everything in it stay as they are, and its devices shown here go.
The other home can cut it too, under **Settings → Homes → Homes that may
open this one**; it ends at once. A code is made in one home of an
installation, and the link reaches that home.

## Use HomeSM from an AI assistant

**In testing.** The server is built and checked with test clients; no AI
assistant has been tried against it in a home yet.

HomeSM's own local MCP server is made for assistants such as Claude Desktop
and Claude Code. Through it an assistant lists places and devices with their
values, reads history and the activity log, reads rules and their recent runs,
commands devices, runs routines and scenes, and drafts rules, routines and
scenes for you to approve and pages for your home screen, always with the
rights of the person who connected it. "Make me a page for the garden" is
enough: the home screen then says that a page waits, and you look at it and
add it or delete it. It answers at `/mcp/v1` on HomeSM's own address: from the same machine and
the home network to an assistant that was given a token, and from anywhere to
an assistant that signed in on the home's own page
([the MCP server](contracts/mcp.md)). Through a tailnet or the WireGuard VPN a
token works for a device of the tunnel's own network, over IPv4 and IPv6, and
signing in on the home's own page is not offered there. A visitor whom a
server at the tunnel's far end lets in from the internet is refused when the
server passes on the visitor's own public address. A server that forwards a
port and rewrites the source to its own tunnel address (the usual recipe with
masquerading) makes the visitor look like the tunnel's own network: the AI
connection then answers it as near, and a token made in Settings works for it
from the internet. Whoever forwards a port into the tunnel keeps assistants'
tokens as secret as passwords, or forwards without rewriting the source.

**On the home network**, for Claude Code, Claude Desktop and other
assistants on a computer at home:

1. In HomeSM, open **Settings → AI assistants** and choose **Connect an
   assistant**. Name it ("Claude on the laptop") and choose **View only** or
   **View and control**.
2. Copy what the page then shows: the token, shown only once, and the
   configuration below with this home's address and the token filled in.
3. **Withdraw** on the same page stops it at once.

**Claude Code**, from a terminal:

```bash
claude mcp add --transport http homesm http://<machine>:8080/mcp/v1 --header "Authorization: Bearer <token>"
```

or in a project's `.mcp.json`, with the token in the environment variable
`HOMESM_TOKEN`:

```json
{
  "mcpServers": {
    "homesm": {
      "type": "http",
      "url": "http://<machine>:8080/mcp/v1",
      "headers": { "Authorization": "Bearer ${HOMESM_TOKEN}" }
    }
  }
}
```

**Claude Desktop** starts the servers in its configuration file as programs
on the computer, so it reaches HomeSM through the bridge `mcp-remote`, which
needs Node.js. In **Settings → Developer → Edit config**
(`claude_desktop_config.json`), then restart Claude Desktop:

```json
{
  "mcpServers": {
    "homesm": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://<machine>:8080/mcp/v1", "--allow-http", "--header", "Authorization:${HOMESM_AUTH}"],
      "env": { "HOMESM_AUTH": "Bearer <token>" }
    }
  }
}
```

`--allow-http` is needed because HomeSM answers over plain HTTP at home. The
header has no space after the colon, with `Bearer` in the variable, because
Claude Desktop on Windows splits arguments at spaces.

On a Linux machine or a PC the port is 8080, on an SMHUB 8090, and on Windows
HomeSM answers only on the same PC (`127.0.0.1:8080`). Commands to locks,
alarms, garage doors and gates are sent only after the assistant has asked you
and you have said yes; an assistant that cannot ask cannot send them.

**Rules drafted by the assistant.** A connection that may read and control,
of a person who may change rules, drafts rules, routines and scenes. Ask in
your own words, for example:

> Make a rule for my HomeSM: on weekdays at 6:45, if anyone is home, turn the
> kitchen lights on at 40 % and turn them off again at 8:00. Then show me what
> you drafted.

The assistant reads the rule format and the home's names, writes the rule,
and HomeSM checks it as the rule editor does; when something does not fit
(a device that is not there, a value out of range) the assistant is told
where, corrects it and tries again. What passes is kept as a draft, switched
off: it appears first under **Automations**, marked **Draft**, with the
assistant's name and its line on why. Open it to see it in the rule editor,
change it, try it now with **Try it now, sending nothing**, then **Approve and
switch on** (a routine or a scene: **Approve**) or **Delete**. A draft does
nothing until you approve it, and the assistant can never switch it on. The
assistant may change or withdraw its drafts until you approve them; at most
20 wait at a time for each connection.

**From anywhere.** This is for assistants that run on the internet, such as
Claude on the web and in its desktop and phone apps. It is built and tested
in the same way, with test clients only, and is offered to nobody. The home
needs an address they can reach, which it has once it is linked to
[Remote Link](remote-access/remote-link.md).

1. An administrator opens **Settings → AI assistants** and turns on **Let
   assistants connect from anywhere**. It is off until then, also in a home
   linked to Remote Link.
2. The page then shows the **Address for the assistant**, the home's address
   with `/mcp/v1`. Copy it.
3. In Claude, open **Customize → Connectors**, choose **Add**, then **Add
   custom connector**, give it a name and paste the address. Claude reads
   the home's settings by itself; keep **Use Claude's published identity**.
4. Claude opens the home's own page. Sign in as at home, with your second
   step if you have one. The page says who asks and where your browser goes
   afterwards, and you choose **View only** or **View and control**; **Cancel**
   allows nothing. When the page names the assistant with a host in brackets
   and warns that it gave itself its name, the assistant registered itself
   with the home (**Register automatically** in Claude): the host is what to
   go by.
5. Claude says it is connected. In HomeSM, **Settings → AI assistants** lists
   "Claude, from anywhere" with when it was last used. **Withdraw** stops it
   at once; an administrator sees and withdraws everyone's.

When the home leaves its account, its address is gone and **Let assistants
connect from anywhere** is turned off with it; the connections stay listed
for when the home has an address again.

Nobody but the home takes part in the sign-in: the page is the home's, and
the home keeps only hashes of what Claude holds. An assistant unused for 30
days is disconnected by itself. A person whose rights are limited to the
home's network cannot connect an assistant from anywhere. Claude Code on a
computer away from home connects the same way:
`claude mcp add --transport http homesm https://<the home's address>/mcp/v1`,
then `/mcp` in a session to sign in.

To see the whole sign-in work on one machine, without Remote Link,
`sh packaging/run.sh sh tools/oauth-walk/walk.sh` starts a core and walks it
with curl as an assistant's client does, from an address that counts as
away.

## The marketplace

**Settings › Marketplace**, for administrators, lists what can be added to
the home from HomeSM's marketplace: recipes, cards and pages for the home screen,
device descriptions and apps. The marketplace's catalogue is published nowhere, so the page says
that the marketplace could not be reached; an app can be installed from its
link all the same.

- **Who made an item.** Every item carries a label, in the list, on its page
  and when you install or update it. **Official · made and maintained by
  HomeSM** is HomeSM's own; its page may add **Tested with: …**, which
  names what it was tried on. **Community · by** an author's name **· not
  made or tested by HomeSM** is everyone else's: the author is the GitHub
  account that shared it, or that owns the app's repository; an automatic
  check looked at it, and nobody at HomeSM tried it on a device. **Not
  listed · from** a repository is an app you installed from its link. What
  you made or imported in this home yourself is **Yours**. No item is
  "verified": the label says who made an item, no more.
- **Where the list comes from.** HomeSM itself fetches one file, the
  catalogue, over HTTPS from the branch `published` of HomeSM's
  [marketplace repository](contracts/marketplace.md#the-catalogue) on GitHub
  (or the address given with `--catalogue`): when the page is opened, when
  you choose **Read again** (at most once a minute), and 24 hours after it was
  last read. The
  browser loads nothing from the internet. The page shows when the
  catalogue was last fetched. Only the catalogue from HomeSM's own address
  shows items as Official, and of its apps HomeSM lists only those whose file
  is a release of the repository the list names. A HomeSM started with
  another address (`--catalogue`) marks every item **From another source**,
  with that address's host, and says so at the top of the page. A list
  kept from one address is not shown when HomeSM is started with another:
  it is dropped, and what was installed from it keeps the label it was
  installed under.
- **Installing.** Open an item, read who made it, and choose **Install**.
  Before the first community item, HomeSM says once what a community item
  is. Then it asks: it fetches the item's file from the address the
  catalogue gives, uses it only when it is exactly the file the catalogue
  names (its SHA-256 and its size), and says what the item contacts before
  anything is saved. Looking turns nothing on: a module for described
  devices that is off is started for the look and stopped again. What is
  installed is the file you were shown; when the list names another file by
  then, nothing is installed and the page says to open the item again. A
  device description is checked by the module for
  described devices, just as one you import in the description editor, and
  its maker and model are then listed under **Add a device**, under the
  item's label; choosing it there opens the form for that device. The
  module is turned on if it was off. A recipe is added
  to this home's recipes, under **Automation**.
- **What a description from the marketplace may reach.** It asks the device
  at the address you enter. Where it names an address of its own, the
  install question shows it first ("This item contacts"), and an update
  that changes an address, or where a password goes, shows what the version
  you have contacts beside what the new one does, before you agree. A
  password you enter is sent only to the address you entered, nothing you
  enter is sent to an address the description names itself, and a
  description that points at this machine itself is refused. A description
  from the marketplace never takes the place of one built into HomeSM,
  except from an Official item, and the install question then says so, with
  how many of your devices will use it.
- **When your device is not listed** under **Add a device**, the list of
  brands there offers the Marketplace.
- **Updating and removing.** An installed item shows its version; **Update**
  appears when a newer one is on offer, and nothing updates by itself.
  **Remove** takes out what the item installed. A description that devices
  still use and a recipe that rules were made from are not removed: remove
  those devices or rules first.
- **Apps.** An app adds support for a kind of device or an online service.
  It is someone else's program, and it can do on this machine whatever HomeSM
  can: install one only if you trust who made it. After that it is under **Add a device** like any module, and
  has a page of its own with on and off, its log and its memory.
- **An app that is not listed.** **Add from link** takes the address of the
  app's repository on GitHub, shows the app with one warning, and installs it. Its page has **Check for a new version**.
- **A new owner.** When an app's repository changes hands, HomeSM takes no
  new version from it and says so. The version you have goes on running.
- **Withdrawn versions.** When the marketplace withdraws the version you
  have installed, or blocks the item, the page warns, with the reason, and
  offers the version to go to when there is one. An app is also stopped: the
  Home screen says so, and its page says why; its devices and settings stay. The warning about a
  withdrawn version stays until you install another one or remove the item,
  whatever a list read later says.
- **What you made yourself is left alone.** An item is not installed over a
  description or a recipe with the same id that it did not install itself.
  The same holds for what you changed: a description you edited in the
  description editor after it was installed, or a recipe you changed, is
  yours from then on. **Update** and **Remove** say so, leave it as it is,
  and no longer count it as part of the item; choosing **Remove** again
  takes the rest.
- **When the list is empty** the page says why: the catalogue's host could
  not be reached, or it answered and had no list, which says that this
  machine does reach the internet (the page shows when HomeSM tries again,
  and **Read again** tries now); the catalogue was refused, with the reason
  (not a catalogue, too
  large, or dated more than a day ahead of this machine's clock). A demo
  fetches nothing: it shows the list its story brought, or, without one,
  what the page is for.
- **Without the internet** what is installed keeps working: nothing of an
  installed item needs the catalogue. A catalogue that was fetched is kept
  and shown, with the time it was fetched.

The contract is in [marketplace items](contracts/marketplace.md), and what
the page asks of the core in [the API](contracts/api.md#the-marketplace).

## Describe a device yourself

A simple device on HTTP or HTTPS, MQTT or Modbus TCP that HomeSM does not
know yet can be described without code, in a
[device description](contracts/device-descriptions.md). A description may
also say how its device is found on the network, so that "Add a device"
lists it with its address
([described devices](modules/described.md#finding-a-device)).

1. **Settings › Advanced › Described devices → Describe a device** opens
   the description editor (turn "Described devices" on there first if it
   is off). Start a
   **New description**, open a built-in one to start from, or **Import a
   file** (`*.device.yaml`).
2. Fill in the form: the device's maker, model and kind, what is asked when
   it is added (an address, a password), how it is reached, the requests
   repeated on a timer (HTTP), and its parts with the values it reads and
   the commands it takes. The **Text** view shows the whole description as
   YAML, for everything the form does not. Problems are listed with their
   place as you type.
3. **Try on a device**: enter the device's settings. Every value is read
   once and shown as it was understood, beside what the device sent and
   with the time each request took; each command can be sent and the
   device's answer is shown. Nothing is added.
4. **Save**. The description is then offered under **Add a described
   device**, or at once with **Add a device with it**. A saved description
   can be changed: the devices that use it follow at once, and when one
   could not run with the new version the editor says which and why before
   it saves. **Export** downloads the editor's text, to keep. **Share**
  offers a saved description to everyone through the Marketplace
  ([marketplace](contracts/marketplace.md#sharing-from-the-app)).

Descriptions are kept in `modules/described/descriptions/` in the data
folder and are part of every backup. How the module checks, tries and
keeps them: [described devices](modules/described.md#describing-a-device).

## Listen to an MQTT topic

A topic on the MQTT broker can start rules and take their messages without
a description: what a program of one's own publishes, a device HomeSM does
not know.

1. **Settings › Advanced › Described devices → Set the MQTT broker**, once.
2. **Add an MQTT topic**: the topic to listen to (`home/+/state` listens to
   every room's state), the topic to publish to (empty for the same one)
   and whether the broker keeps what is published.
3. The topic is then a device like any other, named after its topic. Its
   page shows the last message, and the message as a number when it is
   one, and has **Publish**; a rule starts on **Message received**, can
   match the message's text and use it in its steps, and publishes with
   the step that sends a command.

What a topic reads, what it leaves out and its limits:
[MQTT topics](modules/described.md#mqtt-topics).

## A program of your own as a module

Whoever administers the machine may attach a module program of their own to
their own home: a program that speaks the
[module protocol](contracts/module-protocol.md#a-developer-module) and
brings devices of its own, written in any language. HomeSM connects to the
program and never starts it. It is for your own home. To share support for a
device with others, make an [app](development/own-module.md#an-app-to-share).
No page of HomeSM attaches a program of your own: it is attached only on the machine, by whoever administers it.

1. **Start your program** on the machine yourself: by hand while you try
   it, as a service of your own for good. It listens at its socket (below)
   and runs whether HomeSM runs or not.
2. **Name its id to HomeSM**: a line in the file `developer-modules` in the
   data folder, one id a line (a line that starts with `#` is a comment).
   No package and no update of HomeSM writes or replaces that file, so it
   is the same step on a Linux machine, a Windows PC and an SMHUB. The
   file's name has no ending. On Windows, `echo nimbus>>data\developer-modules`
   at the command prompt writes it; HomeSM also reads the file as
   PowerShell's `>>` and Notepad write it (UTF-16, or UTF-8 with a
   byte-order mark), and Notepad's `developer-modules.txt` is another file.
   The option `--developer-module <id>` and the variable
   `HOMESM_DEVELOPER_MODULES` name one as well, for a script or a container.
3. **Start HomeSM again.** It reads the names once, when it starts.

| Machine | Where the program of module `<id>` listens |
|---|---|
| Linux, with the systemd unit | `/var/lib/homesm/run/developer/<id>.sock` |
| any other start on Linux | `<data folder>/run/developer/<id>.sock`, or `$XDG_RUNTIME_DIR/homesm/developer/<id>.sock` where that variable is set |
| Windows | a pipe, `\\.\pipe\homesm-<a number of the data folder>-developer-<id>`; HomeSM's log names it. Start the program from PowerShell or the command prompt: Git Bash rewrites an argument that begins with two backslashes |
| Docker | `/run/homesm/developer/<id>.sock` inside the container, which another container reaches only through a volume ([below](#a-program-of-your-own-beside-homesm-in-docker)) |
| SMHUB | `/opt/homesm/data/run/developer/<id>.sock` |

HomeSM makes the folder `developer` when it starts, apart from the folder of
its own modules' sockets, and writes each module's socket to its log.

- **Which user the program runs as.** HomeSM makes the folder for one user
  and goes on only with a program that runs as that user: the user HomeSM
  itself runs as (`homesm` where a package installed it), or the one named
  with `--developer-user <name or number>` (`HOMESM_DEVELOPER_USER`).
- **A user of its own** needs three things, and HomeSM attaches nothing and
  says why while one is missing:
  - a group of its own, of the user's name, with nobody in it but that user
    and HomeSM's: `useradd --system --user-group <name>`. HomeSM gives the
    folder to that group with mode 0770, so everyone in the group could
    make and remove sockets there; a user made without a group of its own
    (BusyBox's `adduser -S` puts it in `nogroup`, some systems in `users`)
    is not taken;
  - HomeSM's user as a member of that group (`usermod -aG <name> homesm`):
    an unprivileged HomeSM can give a folder to no other group;
  - a way through to the folder: the data folder must let other users pass
    (`chmod o+x`), as `/var/lib/homesm` with the systemd unit does. HomeSM
    lets them pass through its runtime folder itself and never changes the
    data folder's own rights. On an SMHUB the data folder is closed to
    every other user and the service sets that at each start, so a program
    there runs as `homesm`.
- **What the program can read.** One that runs as HomeSM's user can read
  and change HomeSM's own data. One with a user of its own passes through
  the data folder and finds nothing there to read: on Linux HomeSM keeps
  everything in it for its own user alone
  ([The data folder](#the-data-folder)). On the machine it still does
  whatever its user may. HomeSM contains it in neither case.
- **What HomeSM says.** While a program of your own is attached, every page
  shows **Developer mode: a program of your own is set up as a module**. Its row
  under **Settings › Advanced** carries the label **Your own program,
  checked by nobody**, and says that the program can read everything on
  this machine. The label stands wherever the app shows the program or its
  words, and where HomeSM names it in a sentence of its own (the Home
  screen's alert, the activity log) it says **Your own program (`<id>`)**,
  not the name the program gave itself. The mark shows from the moment
  HomeSM starts with the module named and turned on, whether or not the
  program answers.
- **What HomeSM checks.** The program must say, in its `hello`, the id it
  was named with. HomeSM takes from it only that module's own devices,
  values and events, and gives it nothing: no token, no address of the API,
  no option. What the program says of itself is cut and cleaned: a name of
  60 characters, never one of HomeSM's own
  ([module protocol](contracts/module-protocol.md#a-developer-module)).
- **Turning it off and on** is an administrator's, at its row: off ends
  HomeSM's connection and leaves your program running, on connects again.
  Nothing else turns it on: not **Restart**, which is there only while it
  is on, and not **Add a device**, which turns on the modules of HomeSM's
  own that a way of connecting needs.
- **When your program is not there,** or stops, the module's row says
  **Waiting for your program**: HomeSM looks for it again after 5 seconds,
  after 30 seconds and then once a minute, for as long as the module is
  turned on, and counts no failure. Stopping and replacing your program is
  therefore no trouble. Under the row's name HomeSM says why, in the
  page's language, and when it looks again ("HomeSM looks again in 30 s.",
  or "HomeSM looks again every minute." once the pauses are a minute):
  - "Your program is not running: there is no socket at <path>.": nothing
    is there, as after a program that stopped in order and took its
    socket away;
  - "Your program is not running: nothing answers at <path>.": a socket
    is there and refuses the connection, as one a program left behind
    when it crashed does (on Windows, a pipe that stays busy for a
    second);
  - "Your program closed the connection.": it went away during the start
    or later.

  The API gives the reason as data (`Module.waiting`) and, for other
  clients, the same in English in the module's health text: `your program
  is not running: no socket at <path>`, `your program is not running:
  nothing answers at <path>` or `your program closed the connection`,
  each followed by `; looking again in <N> s`. What the connection's
  library said goes to HomeSM's log, beside the sentence. A program that stops again less than a minute
  after it started is looked for at the next of those pauses, so one that
  keeps crashing is looked for once a minute, and its start after such a
  short run is written in the activity log only once that run has lasted
  a minute: a program that keeps crashing gives one row, one that was
  mended gives its row a minute after it came back. Turning the module off
  and safe mode end the waiting at once.
- **When your program answers wrongly** (another id in its `hello`, the
  wrong user, an answer HomeSM cannot read), HomeSM counts a failure, as
  for a module of its own: it tries again after 5 and 30 seconds, and after
  three failures within ten minutes it waits for **Restart** at the
  module's row.
- **Safe mode** attaches none, and a public demo does not start with one
  named.
- **Its devices** are devices like any others: they get names, rooms and
  rules. When the program is gone or no longer named they stay in the
  home, with what they last reported shown as old, until they are removed
  on their pages.
- **Backups** hold the home with those devices' names, rooms and rules, and
  nothing of the program: its data is yours to keep, and HomeSM never asks
  it for a backup.
- **Limits.** Four programs of your own at most. An id is a lower-case
  letter followed by up to 31 lower-case letters, digits and underscores,
  and none of HomeSM's own modules' ids. HomeSM holds the program to no
  memory cap: its memory is yours to watch.
- **A name HomeSM cannot take** (an id of one of its own modules, an id of
  another form, a fifth program, a user it does not know, a folder it
  cannot make for that user) never stops HomeSM from starting: that module
  is not attached, HomeSM's log says why, and so does **Settings ›
  Advanced**, to administrators of the installation.

### A program of your own beside HomeSM in Docker

The image has no shell and only HomeSM's own programs, so yours runs in a
container of its own, and the two share the folder of the sockets through a
volume:

```bash
docker run -d --name homesm --restart unless-stopped -p 8080:8080 \
  -v homesm-data:/data -v homesm-run:/run -e HOMESM_DEVELOPER_MODULES=nimbus ghcr.io/homesm/homesm:stable
docker run -d --name nimbus --restart unless-stopped --user 10001:10001 \
  -v homesm-run:/run -v nimbus-data:/var/lib/nimbus <your image> \
  /opt/nimbus/nimbus --service --endpoint /run/homesm/developer/nimbus.sock --data /var/lib/nimbus
```

- **The volume at `/run`** is made by the first of the two commands that
  runs; start HomeSM first, so that the volume takes the rights the image
  gives `/run`.
- **The program runs as the user 10001,** the user HomeSM runs as in the
  image: HomeSM takes no program of another user there. Its own data
  folder must be writable by that user.
- **The id** is named with `-e HOMESM_DEVELOPER_MODULES=<id>`, or as a line
  in `/data/developer-modules`.
- **What your image holds** is yours: a program built for the machine's
  processor and linked statically runs in any.

How such a program is written, and what a module that is to be shared later
may count on: [a module of your own](development/own-module.md). The
[module template](https://github.com/homesm/homesm-module-template) is a
working one, with a command that starts a HomeSM with a simulated home and
the module attached, and sample service files.

## Get messages on Telegram, Slack, Teams, Element, ntfy, Pushover or by email

A rule's notification reaches the people it is for in HomeSM's own pages.
It can also reach them where they are: a Telegram chat, a Slack or Teams
channel, an Element room, a mailbox, their phones through ntfy or Pushover,
or any address with a webhook (Discord, Gotify). Each such place is a
channel of the module Messages ([messages](modules/messages.md)); it needs
the internet.

1. Under **Add a device › An account or a service**, turn on **Messages**
   and choose what to add:
   - **Telegram:** in Telegram, send `/newbot` to @BotFather and copy the
     token it gives; for a group, add the bot to it. Paste the token, then
     send `/start` to the bot in the chat that is to get the messages.
   - **Slack:** an app with a bot token and Socket Mode (buttons work), or an
     incoming webhook (messages only). The form says which settings to turn
     on at api.slack.com/apps.
   - **Microsoft Teams:** in the channel's menu, **Workflows**, "Send webhook
     alerts to a channel"; paste the address it gives. Messages only.
   - **Element:** an account for HomeSM on any Matrix server, invited to a
     room **without end-to-end encryption**; its access token and the room's
     address. Replies with a button's number answer.
   - **Email:** your mail server's outgoing address, TLS (port 465) or
     STARTTLS (587), its login, and who gets the mail. Messages only.
   - **A web request:** the address, POST or GET, and the fields it wants.
   - **ntfy** (free on ntfy.sh, without an account): install the ntfy app
     and subscribe to the topic the form offers, on ntfy.sh or your own
     server; the form's QR code opens it on the phone. Keep the long random
     name: on ntfy.sh anyone who knows a topic's name can read it. For a
     protected topic, an access token or a user name and password. Buttons
     work: their answers come back through a second, private reply topic,
     which on a server with logins everyone must be allowed to write to.
   - **Pushover:** on pushover.net, your user key, and the API token of an
     application you create there; optionally the devices. Choose whether
     important messages are emergencies: repeated every minute for 30
     minutes until someone acknowledges them, and the acknowledgement
     answers. Otherwise messages only.

   Each set-up sends a first message, so you see it arrive.
2. Each person opens **Notifications** and turns on the channels their
   notifications also go to ("also send them to"). A notification's buttons
   are buttons on Telegram, Slack and ntfy; on Element they are numbered and
   a reply answers; elsewhere they are written out, and the answer is given
   in HomeSM (a Pushover emergency with one button is answered by
   acknowledging it). The first answer, wherever it comes from, is the one
   the rule gets.
3. A rule can also send to a channel itself: a command **Send a message**
   to the channel, then wait for its answer.

Tokens, passwords, webhook addresses, ntfy's topics and Pushover's keys are
kept only in the module's data folder, readable only by HomeSM, and are part
of backups like the radios' keys; they are never shown again. A channel that
stops working (a revoked token, a room that was encrypted) says why under
Settings › Advanced.
