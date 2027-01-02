# The hub hardware module

The module `hub` uses an SMHUB's own hardware when HomeSM runs on that
SMHUB: its infrared (the hub learns the buttons of a remote control, sends
them, and reports when it sees the remote send one), its light ring, its
buzzer, its two buttons, and its LTE modem for text messages (SMS) to phone
numbers. It is a role of the HomeSM executable (`homesm module hub`) and
speaks the [module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and five set-up flows: `learn` ("Learn a remote's buttons"),
`check` ("Check the infrared receiver"), `forget` ("Forget a learned
button"), `hardware` ("Choose the light ring, buzzer, buttons and modem")
and `sms` ("Add a phone number for text messages").

The core offers the module only on a machine with infrared (a kernel LIRC
device under `/sys/class/lirc`). Like every module it is off until someone
turns it on (choosing an infrared remote under "Add a device" does it for
an administrator); while it is off it opens
nothing, so the hub's own software keeps the hardware. The light ring, the
buzzer, the buttons and text messages each have a switch of their own in
the module, off until the person turns it on
([the light ring, the buzzer and the buttons](#the-light-ring-the-buzzer-and-the-buttons),
[text messages](#text-messages-through-the-lte-modem)).

## The infrared hardware

- **Through the kernel's LIRC devices,** in their default modes, with no
  setting changed: the receiver is read as raw timings ("mode2"), the
  transmitter is written pulses and spaces and sends them at its default
  carrier, 38 kHz.
- **Which is which** is read from `/sys/class/lirc`: a device whose rc
  device decodes (it has `protocols`) receives, one without sends. On an
  SMHUB that is `/dev/lirc0` (receiver, GPIO `porta 4`) and `/dev/lirc1`
  (transmitter, GPIO `portb 1`). `--ir-receiver` and `--ir-transmitter`
  name others.
- **Access:** both devices belong to the group `gpio` on an SMHUB; the
  package adds the user `homesm` to it. A device the module cannot open
  makes its health `degraded`, with the reason in plain words.
- **The hub does not hear itself:** while it sends, and for 300 ms after,
  what the receiver sees is dropped.

## A press

The receiver's timings are collected until 110 ms pass without any (or
the kernel says the press ended). A press is split into frames at spaces
of 20 ms or more, and its first frame that decodes (a NEC repeat skipped)
is its code:

| Protocol | Recognised by | Kept |
|---|---|---|
| NEC (and its 16-bit addresses) | header 9 ms + 4.5 ms, 32 bits | address and command, all 32 bits |
| Samsung | header 4.5 ms + 4.5 ms, 32 bits | address and command, all 32 bits |
| Sony | header 2.4 ms + 0.6 ms, 12, 15 or 20 bits | address, command, bits |
| RC-5 | 889 µs halves, 14 bits | address and command (the extended field included); the toggle bit is ignored |
| RC-6 | leader 2.67 ms + 0.89 ms, mode, 16 to 32 bits | mode, address, command; the toggle of mode 6 remotes is ignored |

A decoded code is recognised by its meaning, however the remote's timing
wanders. Any other code (air conditioners send long codes of their own) is
kept as its timings and recognised when what the receiver sees has as many
timings, each within a quarter (or 150 µs).

## Learning

"Learn a remote's buttons" is a conversation:

1. **Which remote:** one learned before, shown with its buttons, or
   "Something new". For a new one: what it controls (TV, air conditioner,
   fan, light, speaker or sound system, media player or TV box, something
   else), which becomes its declared kind, and its name ("Living room TV").
2. **Which button:** its label as the remote shows it ("Power"), and,
   instead of pressing it, its Pronto code if the person has one (only the
   raw form, beginning `0000`).
3. **Press it:** the module listens for 30 s ("Press Power on the remote").
   A press too short to be a button, or longer than 1,024 timings, is
   asked for again.
4. **Learned:** what it is ("It is an NEC code (address 4, command 8)."),
   then learn another button, send it once to try, or done.

The module keeps no names, so its conversations show a learned remote by
what it controls and its buttons' labels as learned ("TV: Power, Volume up,
Mute"); a name given in HomeSM afterwards ("Living room TV", "Sound off")
is shown everywhere else.

"Check the infrared receiver" listens for 20 s and says what it saw and
whether it is a learned button. "Forget a learned button" removes one
button, or a whole remote; a remote whose last button goes is removed.

## The remote-controlled devices

Each remote-controlled thing is a device:

| Field | Value |
|---|---|
| id | `ir_` and 8 random characters |
| identifiers | `vendor`: `infrared:<id>` |
| model | Infrared remote |
| kind | what the person said it is |
| suggested name | the name given while learning, sent until the module restarts and never written: names belong to the core |
| availability | `online` while the transmitter can be used, else `offline` |
| parts | one per button: id `b_` and 6 random characters, the label given when it was learned, capability `infrared` |

A button's label is kept as a remote's printed labels are; the person's
own name for a button is the core's (a part's name).

## Infrared commands

| Command | What goes out |
|---|---|
| `infrared` `send` (`repeat`: presses, 1 to 20, 1 unless given) | the button's frame: built from the decoded code with the protocol's own timings, or the learned timings; Sony three times per press, as Sony devices want; one frame every 110 ms (RC-5 and RC-6: 114 ms, Sony: 45 ms) |

Sends go out one after another (at most 16 waiting). Infrared gives no
answer, so the outcome is `sent`, with "The hub sent Power by infrared;
infrared gives no answer, so it is not confirmed." A command for a button
the module does not have is refused (1001), another command (1002), a
`repeat` out of range (1003), a deadline already passed (1005), and every
command while the transmitter cannot be used (1006).

## Infrared events

`infrared` `received` on a button's part when the receiver sees its code,
once per press however long the button is held. While a learning or
checking conversation listens, presses go to it instead.

## The light ring, the buzzer and the buttons

On an SMHUB the light ring (12 WS2812B LEDs on SPI0) and the buzzer (PWM3)
belong to the hub's second core from the start: the hub's operating system
hands them over with device-tree overlays, and the core runs an ESPHome
firmware that drives them. `smhub-broker` passes that firmware's native
API to Linux on port 6053, so the hub's own software, other programs on the
hub and HomeSM all reach it the same way, side by side. The buttons belong to the
kernel (`gpio-keys`), which reports every press as a key event that any
number of programs read.

| Piece | Owner on an SMHUB | How the module uses it | Device and part |
|---|---|---|---|
| Light ring | ESPHome on the second core, its light "AmbiLight" | a session of ESPHome's native API on `127.0.0.1:6053`, encrypted with the hub's API key | `light_ring` (kind `light`), part `ring` |
| Buzzer | ESPHome on the second core, its action `play_rtttl` (one text: a melody) | the same session | `buzzer` (kind `siren`), part `buzzer` |
| Buttons | the kernel's `gpio-keys`: "User Button" (`KEY_SETUP`) and "Factory Reset" (`KEY_RESTART`) | its key events on `/dev/input/event*`, read beside the hub's own readers, never taken for itself | `buttons` (kind `remote`), parts `user` and `reset` |

Each device has the identifier `vendor` `hub:<device id>`, the maker
SMLIGHT, and a suggested name ("Hub light ring", "Hub buzzer", "Hub
buttons").

### Turning them on

"Choose the light ring, buzzer, buttons and modem" is one form: a switch
for each of the four (all off until turned on; text messages are
[below](#text-messages-through-the-lte-modem)) and, only for a hub whose
ESPHome key was changed on the hub's own ESPHome page, that key (32 bytes
in base64, 44 characters). Every build of the hub's ESPHome firmware ships with the same
factory key, published with its configuration, and the module uses it
unless given another. When the light ring or the buzzer is to be on, the
module first tries the firmware (within 4.5 s, so that the step is
answered within the protocol's 5 s); when the buttons are to be on, it
opens their device once. What fails is said on the form, which comes back:
the firmware refused the key, does not answer, or has no light ring or no
buzzer; the buttons' device is missing or cannot be opened. Otherwise the
switches are kept and the devices appear.

A piece that is off has no device, and the module opens nothing of it: no
session with the firmware while both the ring and the buzzer are off, no
key events while the buttons are off. Removing one of the three devices in
HomeSM turns its switch off.

### The light ring

| Capability | From the firmware |
|---|---|
| `onoff` | the light's state |
| `level` (feature `transition`) | its brightness, 0–1 as 0–100 % |
| `color` | its RGB at full brightness (the largest channel at 255) |
| `light_effect` | its effects without "None" (Pulse, Strobe, Random, Rainbow, Color Wipe, Scan, Fireworks); the firmware's " Effect" at the end of four names is left out |

| Command | Sent to the firmware |
|---|---|
| `turn_on`, `turn_off`, `toggle` | the light's state; `toggle` from the state it last reported |
| `set_level` | on, brightness = level / 100 (0 % as 1 %: ESPHome turns a light off at 0), with the transition when one is given |
| `set_color` | on, the RGB with the largest channel at 1; black is refused (1003) |
| `set_effect`, `stop_effect` | on with the effect under the firmware's own name; the effect "None" |

The firmware pushes the light's state after every change, whoever made it
(the hub's own software, another program on the hub), so the readings
follow it and nothing is polled. A command is `confirmed` when the state shows what was
asked (a brightness within 1 %, each colour channel within 3 of 255),
with what the ring reported ("The light ring reported on, brightness 30 %,
colour #ff0000."); at once when it shows it already; `unknown` when no such
state comes before the deadline; `failed` when the session ends first.
Whoever changes the ring last wins. The effects are kept in the module's
file so that the ring is described the same while the firmware does not
answer.

### The buzzer

The `siren` capability with the feature `tones`. The tones are the
module's own melodies:

| Tone | Sounds | Length |
|---|---|---|
| `chime` | two notes, high then low | 1.5 s |
| `doorbell` | the chime twice | 2.4 s |
| `beep` | one short high note | 0.1 s |
| `double_beep` | two | 0.4 s |
| `success` | three rising notes and a high one | 0.5 s |
| `failure` | two falling low notes | 0.8 s |
| `alarm` | high and low in turn, over and over | 1.3 s each time |

`start` sounds the tone asked for (`alarm` when none is): a short tone once,
or over and over for the duration when one is given; the alarm until
stopped or for its duration. Without a duration the alarm stops after 30
minutes at most. `stop` sends no more. A melody goes out as the action
`play_rtttl`, and only once the module's melody before it has ended: the
firmware's player refuses a melody while it plays one, and it has no stop,
so a melody always plays to its end (at most 3 s). A melody started by
another program makes the firmware refuse the module's until it ends, and
the module cannot tell. The firmware does not report sounds,
so every command is `sent`, with what was asked ("The hub's ESPHome
firmware was asked to sound Chime; it does not report sounds."). `active`
is true from the first melody to the end of the last, as the module times
them; `tone` is the tone sounded last.

### The buttons

| Press | Events |
|---|---|
| The user button let go within 1 s | `pressed` |
| The user button held for 1 s | `long_pressed` at once, `released` when let go |
| The factory reset button let go within 1 s | `pressed` |
| The factory reset button let go after 1 to 3 s | `long_pressed` and `released`, when let go |
| The factory reset button held longer than 3 s | nothing |

The factory reset button may be on its way to a factory reset while it is
held (10 s, by the hub's own `smhub-reset-daemon`), so it reports only once
it is let go, and nothing after a long hold. The module never takes the
key device for itself, so the hub's reset program, `smhub-broker` (which
tells ESPHome and other programs on the hub) and the hub's own software
still get every press, and the factory reset works. The kernel debounces
the buttons (50 ms); its key repeats are ignored.

The device is found under `/sys/class/input`: the input device whose
`phys` begins with `gpio-keys`, with the keys its `capabilities/key` lists.
It belongs to the group `input` on an SMHUB (`root:input`, 0660); the
package adds the user `homesm` to it. Without it the form says so, and
health says why.

## Text messages through the LTE modem

The SMHUB Essential and Premium can carry an LTE modem, a SIMCom A76xx on
the hub's USB. With text messages on, HomeSM sends a person's
notifications, and any rule's message, as text messages to the phone
numbers added, and an answer by text message from such a number answers
the latest message with buttons. A text message needs no internet: it
reaches a phone while the internet is down, which is when an alarm (smoke,
water, a break-in) matters most, so rules that send them are not marked as
needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

### The modem and the hub's own software

- **The modem's ports.** In its RNDIS mode the A76xx is the USB device
  `1e0e:9011` with a serial port (`/dev/ttyUSBn`, driver `option`) per
  USB interface. ModemManager's rules for it
  (`77-mm-simtech-port-types.rules`) make interface 4 its primary AT port
  and interface 5 its PPP port, which takes AT commands too, and leave
  interface 2 (diagnostics) alone. The ports and their interfaces are read
  from `/sys/bus/usb-serial/devices`. The hub's own software (`smhub-services`
  2.0) uses the highest `ttyUSB` of the modem, so HomeSM takes interface
  4's port, or interface 5's when 4's is the highest. `--modem` names
  another port.
- **What the hub's own software keeps.** `smhub-services` opens its port
  only while its LTE page asks for the modem's state, sends a few queries
  (`ATE0`, `AT+CSQ`, `AT+CEREG?`, `AT+COPS?`, `AT+CGSN`) and closes it
  again; it reads and sends no text messages, so the two use their own
  ports side by side. Its LTE page also powers the modem on and off and
  resets it: that takes every port away, and HomeSM opens its port again
  when the modem is back. The modem's power, its reset, the USB mode, its
  LED and its internet connection (the RNDIS network that NetworkManager
  uses, the APN, `DIALMODE`, `usbnetmode`) stay the hub's: HomeSM never
  touches them, and never powers the modem on. The modem must be on, from
  the hub's LTE page.
- **When they cannot share it.** ModemManager is part of the hub's system
  and starts when something on D-Bus asks for it (NetworkManager can). When
  it runs while the modem is on, it holds the modem's AT ports for itself,
  and the port cannot be opened (it is busy). The switch then says plainly,
  when turned on, that another program holds the modem's port, and the
  health says the same while it lasts; HomeSM stops nothing of the hub's.
- **What HomeSM sets on its own port,** none of it saved in the modem (no
  `AT&W`): echo off (`ATE0`), numeric errors (`AT+CMEE=1`), PDU mode
  (`AT+CMGF=0`, the modem's default and the mode ModemManager uses), a
  report of each new message stored (`AT+CNMI=2,1,0,0,0`), reports of the
  registration (`AT+CREG=1`, `AT+CEREG=1`), and, when a report names
  another message store, that store for reading (`AT+CPMS`). The SIM's PIN
  is entered once when the SIM asks for it.
- **Its presence** is read from the line `4g_check` with
  `gpioget --as-is` (which leaves the line as it is), once, and only to say
  whether a modem is fitted when none is on USB: "the hub's LTE modem is
  fitted but off: turn it on on the hub's own LTE page", or "this hub has
  no LTE modem".
- **Access:** the modem's ports belong to the group `dialout` and the GPIO
  chips to `gpio` on an SMHUB; the package adds the user `homesm` to both.
- **The port** is opened raw at 115,200 baud, 8N1, without flow control,
  without becoming the controlling terminal, and without a hang-up on
  close (closing must not drop the modem's DTR), by the serial crate
  `homesm-serial`, which the [P1 reader](p1.md) opens its cables with at
  their own speed and framing. It is read through Tokio's reactor, without
  a thread of its own (`tokio::net::unix::pipe`, which takes any descriptor
  the kernel can poll); termios through `nix`.

### Turning text messages on

The switch "Text messages through the LTE modem" is in "Choose the light
ring, buzzer, buttons and modem". When it is to be turned on, the module
tries the modem within 4 s, beside the firmware for the ring and the
buzzer: the port (found, not busy, may be opened), an answer to `AT`, the
model (`AT+CGMM`) and the SIM (`AT+CPIN?`). The port is closed again
after. The form comes back with what failed: no modem fitted, the modem
off, the port busy or not allowed, no answer, no SIM, a SIM locked after
wrong PINs (unlock it with its PUK in a phone).

**The PIN.** A SIM that asks for its PIN brings the form back with a field
for it (4 to 8 digits, a password field). The PIN is entered once per
answer of the form; a PIN the SIM refuses is said ("after three wrong PINs
a SIM locks itself and needs its PUK") and not kept. A PIN the SIM took is
kept in `hardware.json` (0600), never shown again, never sent to the core,
never written to the log. The module enters it once each time it opens the
port and the SIM asks; if the SIM refuses it then (it was changed in a
phone), the module forgets it at once, never tries it again, and the
health and the form ask for it. Turning text messages off forgets it.

Turning text messages off, or removing the modem's device, removes the
modem's device and every phone number's device; the numbers are forgotten,
and messages not sent yet fail ("text messages were turned off"). While
the form tries the modem, and when a new PIN is kept, the modem's session
stops and starts again; messages not sent yet fail then too, with the
reason.

### Phone numbers

"Add a phone number for text messages" (only while text messages are on,
at most 8 numbers) is a form: the number with its country code ("+44 7700
900123"; spaces, dashes, dots and brackets are dropped, `00` is taken as
`+`, a number without its country code is asked for again), a name ("Amy's
phone", sent once as the device's suggested name), and "Also ring it for
important messages" (off unless chosen). The module then sends a first
text message, "HomeSM will send its messages here.", so that the person
sees it arrive; the step waits for it (up to a minute), and the number is
kept only when the network took it. Otherwise the reason is shown, and any
answer goes back to the form.

| Field | Value |
|---|---|
| id | `sms_` and 6 random characters |
| identifiers | `vendor`: `hub:<id>` |
| maker, model | SMS, Text messages through the hub's LTE modem |
| kind | `message_channel` |
| description | "Text messages go to +447700900123 through the hub's LTE modem; an answer by text message from that number comes back.", and "Important ones also ring it for 20 seconds." when chosen |
| suggested name | the name given, else "Text messages to +447700900123" |
| availability | online while the modem is registered on a mobile network, else offline |
| parts | `main`, capability [`messaging`](../contracts/capabilities.md#messages) with the feature `replies` |

A person's notifications go to it when they choose it on the Notifications
page ([rules.md, "Then: steps"](../contracts/rules.md#then-steps)); a rule
sends to it with `send` like to any channel. Removing the device forgets
the number.

### Sending

- **The text:** the title (after `!! ` when the message is important; no
  emoji, so that a Latin text stays in the GSM alphabet), the text, and the
  buttons numbered: `[1] Done  [2] Remind me later`.
- **Every message is a PDU** (3GPP TS 23.040): in the GSM 7-bit alphabet
  (with its extension: `€ [ ] { } \ ^ ~ |`) when every character is in it,
  otherwise in UCS-2, so that Greek, Czech (č, š, ž) and any other
  text arrives readable. Text mode is not used: it cannot carry the header
  of a concatenated message, and UCS-2 in it is hex anyway.
- **Parts:** one message holds 160 GSM characters or 70 UCS-2 ones; a
  longer text goes in concatenated parts of 153 or 67 (a header with an
  8-bit reference), never splitting a GSM escape or a UTF-16 pair. At most
  4 parts (612 GSM or 268 UCS-2 characters): a longer text is cut, the
  title and the buttons kept, with `...` (GSM) or `…` (UCS-2) where it was
  cut. Each part asks the network to keep it for 24 hours when the phone
  cannot be reached.
- **One at a time,** each part with `AT+CMGS` in PDU mode through the
  SIM's message centre. The outcome is `confirmed` when the network took
  every part (`+CMGS`), with "The hub's modem gave the text message to the
  mobile network (2 parts)."; `failed` with the reason in plain words for a
  refusal (the number does not exist, barred, the plan has no text
  messages, the SIM names no message centre, its memory is full) or when
  the deadline passes. A refusal that passes (no network for a moment,
  congestion, the network's time-out, a busy SIM, an unknown error) is
  tried again after 5, 10 and 20 s within the deadline, from the part that
  failed. A message waits for the modem to be registered, within its
  deadline (a notification's is 60 s; a command's at most 10 minutes).
- **Limits:** at most 40 parts in any hour, all numbers together, counted
  when a message is handed to the modem; a message that would go beyond is
  refused (1008), so that a rule that runs away cannot spend the SIM's
  credit. 16 messages wait at most; the 17th is refused (1008).

### Answers by text message

- **Reading:** each new message is reported (`+CMTI: "SM",<index>`), read
  (`AT+CMGR`) and deleted (`AT+CMGD`) at once. When the port is opened, and
  after more reports came than wait to be read (32), the unread messages
  are listed (`AT+CMGL=0`), handled and deleted. Messages read before, and
  messages stored for sending, are left alone. A full message store is said
  in the health ("the SIM's message memory is full (20 of 20), so no text
  message can arrive"), read from `AT+CPMS?`.
- **From a channel's number:** the same number in international form, or,
  written the national way, its digits without the leading zeros (at least
  seven) ending the channel's number. Such a message answers the latest
  message with buttons sent to that number, of the last 24 hours, if it is
  not answered yet: "1", "2" or "3", or a button's label in any case
  (a `.` or `!` after it allowed), is that button; other words are button
  0 with the words. The event `answered` carries `button`, `text` (the
  label, or the words, at most 400 characters), `by` (the number as it
  arrived) and `reference`. Later answers to it, and messages when no
  message waits for an answer, are deleted without an event.
- **From anyone else** (another number, a name such as an operator's): the
  message is deleted; the first 10 in any hour are logged with the sender
  and their length, never their text.
- **A long message** answers with its first part; its other parts are
  deleted.
- **The sender's number can be forged** on mobile networks, so an answer by
  text message is as trustworthy as that; a rule should not open a door on
  it alone.

### Ringing for important messages

Optional per number, and marked so in its form: after an important
message, the hub calls the number (`ATD<number>;`) and hangs up after 20 s
(`AT+CHUP`), or when the call ends first, without sound, so that the phone
rings. A call that is answered costs what a call costs. At most 10 calls in
any hour, one at a time; the outcome's evidence says whether it rang.

### The modem's device

| Field | Value |
|---|---|
| id | `lte_modem` |
| identifiers | `vendor`: `hub:lte_modem` |
| maker, model | SIMCom, the model the modem names (`AT+CGMM`, such as A7670E) and "LTE modem" |
| kind | `other` |
| suggested name | Hub LTE modem |
| availability | online while it is registered on a mobile network (`+CREG` or `+CEREG` 1, 5, 6 or 7, reported by the modem when it changes); offline otherwise, and then its readings are unavailable |
| parts | `modem`, capability `signal`: `strength` in dBm (−113 + 2 × the modem's rssi, 0 to 31) and `quality` in % (rssi / 31) |

The signal is read when the port is opened, after the registration
changes, and every 5 minutes. The health says "Text messages are ready, on
<operator>." (the operator from `AT+COPS?`), or why not: the modem is off,
busy, does not answer, has no SIM, asks for its PIN, is not registered,
its message store is full. When the port fails (the modem was switched
off or reset, it started again, the SIM went), its devices go offline and
the module opens the port again after 1, 2, 5, 10, 30 and then every 60
seconds; messages waiting are sent once it is back, within their deadlines.

## Its files

`infrared.json` in the module's data folder: format 1, and per device its
id, kind and buttons (id, label, the decoded code if any, the timings, the
carrier). It is written whole and renamed into place. A file that cannot
be read is left alone: the module reports `degraded` and learns nothing
until it is fixed or removed.

`hardware.json`: format 1, the four switches, the ESPHome key when the
person gave one, the SIM's PIN when the SIM took one, and the ring's
effects as the firmware last listed them. It may hold a key and a PIN, so
on Unix it is readable by the module's user only (mode 0600); it is written
whole through a temporary file and renamed. A file that cannot be read is
left alone, with the module `degraded` and the four pieces off.

`sms.json`: format 1, and per phone number its id, the number in
international form and whether it is rung for important messages; no names.
It holds phone numbers, so it is readable by the module's user only (0600),
and written whole through a temporary file and renamed. A file that cannot
be read is left alone, with the module `degraded` and no numbers.

A backup copies all three.

## Health

`ok` with what is ready ("Infrared receiver and transmitter ready. The
light ring, the buzzer and the buttons are ready."); `degraded` with the
reason for each piece that cannot be used: the receiver or the
transmitter; the light ring and the buzzer (the firmware does not answer,
refused the key, lacks one of them); the buttons; text messages
([the modem's device](#the-modems-device)). While the firmware does
not answer the module tries again after 1, 2, 5, 10, 30 and then every 60
seconds, and the ring and the buzzer are `offline`; commands to them are
refused (1006).

## Options

| Option | Default | What it does |
|---|---|---|
| `--esphome <address:port>` | `127.0.0.1:6053` | where the hub's ESPHome firmware answers |
| `--buttons <device>` | the `gpio-keys` device found | the key events to read (the tests give a pipe) |
| `--modem <port>` | the modem's AT port found on USB | the LTE modem's port to use (the tests give a pseudo-terminal) |

## Limits

| Limit | Value |
|---|---|
| Remote-controlled devices | 64 |
| Buttons per device | 100 |
| Timings in a learned code | 1,024 |
| Timings in a press | 4,096; a longer press is cut |
| Sends waiting | 16 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Conversations listening at once | 1; a new one takes the receiver over |
| Commands to the ring and the buzzer queued | 16; waiting for the ring's state, 16 more |
| A message from the firmware | 64 KiB; 256 entities and 32 actions read |
| Starting a session with the firmware | 10 s (4.5 s in the set-up flow) |
| A sound | 30 minutes |
| Key events read at once | 16 |
| Notes from the module's own tasks waiting | 32 |
| Phone numbers for text messages | 8 |
| Parts of one text message | 4 (612 GSM or 268 UCS-2 characters); a longer text is cut |
| Parts sent in any hour, all numbers together | 40; a message beyond is refused (1008) |
| Text messages waiting to be sent | 16; the 17th is refused (1008) |
| A text message's deadline | a notification's 60 s; a command's as given, at most 10 minutes |
| A part reaching the network | 60 s; a refusal that passes tried again after 5, 10 and 20 s within the deadline |
| Messages remembered for answers | 50 with buttons, for 24 hours, in memory only |
| Reports of new messages waiting to be read | 32; past it the unread messages are listed |
| Messages from other numbers logged | 10 in any hour |
| Unsolicited results from the modem waiting | 32; past it the unread messages are listed |
| A line from the modem | 4,096 bytes without a line end are dropped |
| An AT command's answer | 2 to 10 s (60 s for a part); a modem that does not answer in time is taken as gone, and its port opened again |
| Calls for important messages | 10 in any hour, each ringing 20 s |
| Trying the modem in the set-up flow | 4 s |
| The modem's port opened again | after 1, 2, 5, 10, 30, then every 60 s |
| The signal read | every 5 minutes, and when the registration changes |

## Simulated infrared

On a machine without infrared, `HOMESM_HUB_FAKE_IR=1` (for the core,
which then offers the module) or `--fake-ir` (for the module) simulate it:
learning and checking get a made-up NEC press 1.5 s after they start
listening, a new code each time, and sending waits as long as sending
would take. It is for development and tests.

## How it is verified

- Decoding and building every protocol above, through a receiver's
  distortion (pulses longer, spaces shorter); RC-5's toggle; a press with
  NEC repeats; raw matching; Pronto codes.
- End to end with simulated infrared, the test acting as the core: a new
  remote learned by pressing (its kind, suggested name and button label
  announced), a second button from a Pronto code, trying it, `send` with
  `repeat` reported `sent`, each refusal, checking the receiver, a backup,
  forgetting a button and then the whole remote; learned buttons back after
  a restart, without the name.
- Unit tests: the ring's states in the catalogue's terms and what shows a
  command; the devices; the tones' lengths; the key bitmap of the hub's
  `gpio-keys`; key events read whole; short and long presses of both
  buttons; the switches' file and its mode.
- End to end against a fake of the hub's ESPHome firmware (encrypted with
  the factory key; the light AmbiLight and the action `play_rtttl`) and a
  pipe of key events, the test acting as the core: nothing opened while
  off; a short and a wrong key refused on the form; all three on; the
  ring's effects without " Effect"; a colour and an effect confirmed by
  the state the fake pushes, a command already shown confirmed at once, an
  effect it lacks refused; a chime sent once, an unknown tone refused, an
  alarm for 2 s sent after the chime and once more, nothing after `stop`;
  a short press of the user button and a 1.2 s hold of the factory reset
  button; removing the buzzer turns its switch off; all off again.
- On an SMHUB Essential (OS 1.0.2, the hub's software 2.0.0,
  ESPHome 2026.5.3), through a core running as `homesm`: the module found
  and opened `/dev/lirc0` and `/dev/lirc1` ("Infrared receiver and
  transmitter ready"), a button given as a Pronto code was sent through the
  transmitter (`sent`), and the receiver reports what reaches it. It did
  not see the hub's own sending (one 234 µs pulse of a 41-timing frame), as
  expected when the LED and the receiver both face outward. A person
  pressing a real remote at the hub: "Check the infrared receiver" saw it.
  The light ring: found with its seven effects; a colour, a brightness, an
  effect, no effect and off each `confirmed` in about 130 ms by the state
  the firmware pushed, beside the hub's own session, which stayed. The
  buzzer: a chime, a beep, a doorbell and alarms for 3 and 6 s, which the
  firmware's log shows played one after another without a refusal, and a
  stop. The buttons, with the group `input`: the module read
  `/dev/input/event1` beside `smhub-reset-daemon`, `smhub-broker` and the
  hub's own software; two presses of the user button written to the
  device (0.2 s and 1.5 s) gave `pressed`, then `long_pressed` after 1 s
  and `released`; without the group the form said why. With the three
  switches off again, the key device and the session were closed. The
  module held 0.8 MiB of its own memory with all three on, and used no
  processor time in a minute without presses or commands.
- Not tried on the hub: a person pressing the buttons (the presses
  above were written to the key device), the factory reset button (never
  pressed or written in a test, so that no factory reset can start), a hub
  whose ESPHome key was changed, and hearing the tones (the firmware's log
  shows them played).
- **Text messages, unit tests:** the PDU codec against the published
  SMS-SUBMIT ("hellohello" to +46708251358, `0011000B916407281553F8…`)
  and SMS-DELIVER (from 27838890001 through the centre +27381000015)
  vectors; 7-bit packing with and without a fill bit; the GSM alphabet and
  its extension; UCS-2 for "Žofie", checked by hand; a 400-character text in
  three concatenated parts with their header, read back whole; a UTF-16
  pair never split between parts; cutting to four parts, in GSM and in
  Cyrillic; a received UCS-2 part with a header from an alphanumeric
  sender; a stored SMS-SUBMIT and a status report told from a received
  message. The AT layer over an in-process pipe: a command's lines with a
  `+CMTI` between them kept for later, the `> ` prompt and Ctrl-Z, a
  refusal's code, a modem that does not answer, a closed port. The modem's
  port found by its USB interface beside the hub's own (serial ports on
  interfaces 2 to 6, 2 to 4 and 2 to 5). The modem's task over an
  in-process modem with time paused: a message sent, its number rung and
  hung up 20 s later, a part refused with `+CMS ERROR: 332` sent again 5 s
  later. Numbers written in several ways, `send`'s arguments and their
  limits, the text composed, answers matched to buttons, `sms.json` and its
  mode, the devices.
- **Text messages end to end against a fake SIMCom A76xx** on a
  pseudo-terminal (`tests/sms.rs`, Linux), which the module opens as the
  modem's port; the test acts as the core: off, nothing opened and no
  number can be added; turning text messages on, the SIM asks for its PIN,
  a PIN with a letter is refused on the form, a wrong one is refused by the
  SIM and not kept, the right one is kept in `hardware.json` (0600); the
  modem's device comes online with its model and a signal of −73 dBm, the
  health names the operator, and the session's commands were sent (PDU
  mode, new-message reports, registration reports, the unread messages
  listed); a number without its country code is asked for again, then one
  with a name and ringing is added once its first message ("HomeSM will
  send its messages here.") was sent, with `replies`, the name given, and
  the number in `sms.json` without the name; a long important notification
  in Greek with two buttons goes as 4 UCS-2 parts, its title after
  `!! ` and its buttons numbered, `confirmed`, and the number is rung; a
  Czech message goes as one part; arguments that are not ones (1003)
  and a device that is not one (1001) are refused; an answer "2" from the
  number is read and deleted and reported as `answered` with button 2, its
  label, the number and the notification's reference; a second answer, and
  a message from another number, are read and deleted without an event;
  the fake modem going away takes the channel offline and the health says
  why; removing the number takes it from `sms.json`; removing the modem's
  device turns text messages off and forgets the PIN.
- **On an SMHUB Essential** (2026-11-08), read only: its modem is fitted
  (`4g_check` reads 0) but off: not on USB, no `ttyUSB` port, `modem-power`
  inactive, no `lte.autostart`. ModemManager 1.24.2 is installed, started
  through D-Bus, and was not running; its SIMCom rules give `1e0e:9011`
  interface 4 as the AT port and 5 as the PPP port. `ttyUSB*` belong to
  `dialout`. No AT command was sent, since there was no port, and nothing
  was sent through the modem.
- **Built** for the SMHUB (riscv64, musl, release): text messages add
  162,944 bytes (159 KiB) to the program, 17,809,816 bytes with them and
  17,646,872 without.
- **Not verified:** anything with a real modem and SIM: which `ttyUSB`
  ports the A76xx shows on an SMHUB and on which interfaces, that interface
  4's port takes AT commands while the hub's own software uses another,
  that `+CMTI` reaches HomeSM's port, the modem's answers in PDU mode, a
  real SIM's PIN, a network taking the parts, a phone showing Greek and
  Czech text and joining the parts, the call ringing, ModemManager
  holding the ports, the time a part takes, and the module's memory and
  processor use on the hub with text messages on.

## What it does not cover

- Carriers other than 38 kHz: the transmitter's carrier is not changed, so
  a Pronto code for 36 or 40 kHz goes out at 38 kHz (most devices accept
  it).
- Pronto codes other than raw ones (`5000` RC-5, `6000` RC-6, `900A` NEC
  and others): learn the button by pressing it instead.
- A database of codes by brand and model; the state of the device (infrared
  gives none: a TV turned on by its own remote is not known to be on).
- **The light ring and the buzzer driven from Linux** (`/dev/spidev0.0`,
  the PWM files): Linux has them only after the hub's ESPHome page hands
  them back and the hub restarts, which changes the boot configuration and
  takes them from the second core and from every program that reaches them
  through it. On such a hub the firmware has no working ring or buzzer, and
  the module says so.
- **Single LEDs of the ring, effect speed, other effects, a volume, and
  cutting a melody short:** the firmware offers none of them.
- **The service LEDs** (`led_pwr`, `led_cus`): ESPHome's switches "Power
  LED" and "Blue LED", which `smhub-broker` sets again from ESPHome's saved
  state at each start. HomeSM's ESPHome module reaches them, with the
  ring, when the hub's ESPHome device is added there (its key is the
  factory key above).
- An SMHUB without infrared (the SMHUB Nano and Nano MR): the core does not
  offer the module, so their buttons are not reached. Neither has an LTE modem.
- **Text messages:** text mode (`AT+CMGF=1`); delivery reports; MMS;
  sending to more than one number at once (each number is a channel of its
  own); text messages that are not answers (a message from a channel's
  number with no message waiting for an answer starts nothing); calls with
  sound, and calls that are received; a modem that ModemManager holds; a
  modem whose ports are none of the SIMCom A76xx's (another modem that
  speaks 3GPP TS 27.005 in PDU mode may work with `--modem`, untried);
  the modem's internet connection, its power and its reset, which stay the
  hub's own software's.
