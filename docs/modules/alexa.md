# The Alexa Devices module

The module `alexa` ("Alexa Devices") brings in the Echo speakers and Echo
Show displays of a person's Amazon account: announcements and spoken text
to them, their do-not-disturb, what they play and its volume, and the
temperature and light level an Echo measures itself. It is a role of the
HomeSM executable (`homesm module alexa`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
two set-up flows: `sign_in` ("Sign in with Amazon") and `sign_out` ("Sign
out of Amazon"). Like every module it is off until someone turns it on,
under "Add a device › An account or a service".

Amazon publishes no interface for other programs to an account's Echo
devices. The module signs in as Amazon's own Alexa app does and speaks to
Alexa's web service as Amazon's own pages do, from the shape of Amazon's
answers. Everything reaches the devices through Amazon's cloud, so a rule
that uses one of them is marked as needing the internet
([rules.md, "Where it runs, what it needs"](../contracts/rules.md#where-it-runs-what-it-needs)).

## Signing in

1. **The country.** The flow lists the countries of Amazon's shops; each
   gives the Amazon domain the account lives on (`amazon.de`) and the
   language announcements are spoken in. Where Amazon serves a country from
   another country's domain (Austria and Poland from `amazon.com`, New
   Zealand from `amazon.com.au`), the list says so.
2. **Amazon's own sign-in page.** The step's link opens Amazon's sign-in
   page as the Alexa app opens it: OpenID with Amazon's OAuth extension,
   PKCE (`S256`), the scope `device_auth_access` and the app's client id
   (`device:` and the hexadecimal of this installation's serial and the
   app's device type). The person signs in there, with the code Amazon
   sends when it asks for one. HomeSM never sees the password.
3. **The page Amazon ends on.** Amazon then sends the browser to
   `…/ap/maplanding`, a page that shows nothing or says it cannot be found;
   its address carries `openid.oa2.authorization_code`. The person copies
   the whole address from the browser's address bar and pastes it into the
   step's one field; an address without the code asks again, saying what to
   copy.
4. **Registering.** The module registers this installation with Amazon
   (`POST api.amazon.<domain>/auth/register`) with the code and the
   verifier, as the app does, and gets a refresh token, the web service's
   cookies and the account's id. Then it reads the devices and ends with how
   many it found.

**The app's identity.** Amazon offers no registration for these
interfaces. The sign-in carries the device type, the name and the version of
the program that signs in. They are given when HomeSM is built
(`HOMESM_ALEXA_DEVICE_TYPE`, `HOMESM_ALEXA_APP_NAME` and
`HOMESM_ALEXA_APP_VERSION`; the name and version are "Amazon Alexa" and its
version unless given); the same variables at run time take precedence.
Without a device type, the `sign_in` flow says that signing in is not
available and asks Amazon nothing.

**Signing out** forgets the refresh token, the cookies and the devices; they
stay in the Alexa app, and the registration stays among the account's
devices on Amazon's "Your devices" page until it is removed there. A device
is removed in the Alexa app: the next read no longer has it and it leaves
HomeSM. The module does not offer `remove`.

## Amazon

HTTPS through the module kit's client (`homesm_modkit::https`), with rustls
on `aws-lc-rs` and the machine's own root certificates, HTTP/1.1, JSON, one
connection per request. Plain HTTP is taken only for addresses on this
machine (the tests' fakes). Every request to the web service
(`alexa.amazon.<domain>`) carries the cookies and a `csrf` header with the
value of the `csrf` cookie: the one Amazon sets with the device list, kept
in `secrets.json` and sent from then on; until Amazon has set one, a number
the module chose at sign-in.

| Request | When | Requests |
|---|---|---|
| `POST api.amazon.<domain>/auth/register` | signing in | 1 |
| `POST www.amazon.<domain>/ap/exchangetoken/cookies` | once a day, and when the web service refuses the cookies | 1 |
| `GET /api/devices-v2/device`, `GET /api/dnd/device-status-list` | each read | 2 |
| `GET /api/np/player?deviceSerialNumber=…&deviceType=…` | each read, for each device that plays | 1 per device |
| `GET /api/phoenix` | the first read, then every six hours | 1 |
| `POST /api/phoenix/state` | each read, for the Echo devices' sensors | 1 |
| `POST /api/np/command` | play, pause, next, previous | 1 |
| `POST /api/behaviors/preview` | an announcement, spoken text, the volume | 1 |
| `PUT /api/dnd/status` | do-not-disturb on or off | 1 |

**Why every five minutes.** Amazon pushes nothing to programs outside its
own apps, so a **read** (the devices, do-not-disturb, each player, the
sensors) happens on an exact timer: every five minutes, and 3 s after a
command, to see what it did. A home with three Echo devices costs about
1,700 requests a day. A failed read is tried again
after 1, 5, 15, then 60 minutes; 429 waits as Amazon says.

**When Amazon refuses.** A read the web service refuses (401, 403) renews
the cookies once from the refresh token; a renewal Amazon refuses (400, 401,
403) forgets the sign-in and makes the health `degraded` with "Sign in with
Amazon again". Other failures of a renewal are tried again after 1, 5, 15,
then 60 minutes.

## The devices

A device of Amazon's list is taken when its family is `ECHO` (Echo
speakers), `KNIGHT` (Echo Show) or `ROOK`; the Alexa app on a phone (`VOX`),
speaker groups (`WHA`), Fire TV and other makers' speakers with Alexa are
left out. Each is a device of kind `speaker`:

| Part | Capabilities | From |
|---|---|---|
| `main` | `media_playback` (`title`, `artist`, `album`, `art`), where Amazon lists `AUDIO_PLAYER` | the player: `PLAYING` is `playing`, `PAUSED` `paused`, anything else `stopped`; the title and the two lines below it; the cover's https address |
| `main` | `volume` (`volume`), where Amazon lists `VOLUME_SETTING` | the player's volume, 0 to 100 |
| `main` | `temperature_measurement`, `illuminance_measurement`, where the Echo measures them | the account's smart-home list: an appliance whose `alexaDeviceIdentifierList` names the Echo's serial, with `Alexa.TemperatureSensor` or `Alexa.LightSensor`; its state in °C (°F converted) and lux |
| `announcements` (kind `message_channel`, label "Announcements") | `messaging` | — |
| `do_not_disturb` (label "Do not disturb") | `onoff` | the do-not-disturb list |

Each has the identifier `serial` and the id `alexa_<serial>` in lower case;
maker Amazon, model "Echo" or "Echo Show", Amazon's device type as model id,
its software version. The name the person gave in the Alexa app goes to the
core once, as `suggested_name`, when the device first appears; it is not
kept.

## Commands

| Part, capability | Commands | Outcome |
|---|---|---|
| `main`, `media_playback` | `play`, `pause`, `stop` (a pause), `next`, `previous` | `confirmed` when the read 3 s later shows it playing or paused; `next` and `previous` `sent` once Amazon took them |
| `main`, `volume` | `set_volume` (0 to 100); `mute` is refused with 1002 | `confirmed` when the read shows the volume |
| `announcements`, `messaging` | `send` (`text`, `title`, `importance`, `reference`) | `sent` once Amazon took it: an Echo does not confirm that it spoke |
| `do_not_disturb`, `onoff` | `turn_on`, `turn_off`, `toggle` | `confirmed` when the read shows it |

**An announcement** plays Alexa's chime, then says the text in the
account's language; an Echo Show also shows the title ("HomeSM" unless
given). With `importance` `low` the Echo says the text without the chime
(`Alexa.Speak`). A text longer than 250 characters is cut at a word, and the
evidence says so; buttons and pictures are refused with 1003. So an Echo
device can be one of the channels a person's notifications also go to
([messages](messages.md)).

A command is checked at once (1001 an unknown device, 1002 a command its
part does not have, 1003 its arguments, 1006 while not signed in, 1004 when
8 requests are running or 64 commands wait). Its outcome is waited for at
most 60 s, or the command's deadline when that is sooner; a command that
Amazon took and the read did not show by then is `sent`.

## Health

`alexa_cloud` (the web service: failed with what went wrong and when it
tries again). The module is `ok` with "Not signed in" while it is not, and
`degraded` with the reason when Amazon refused the sign-in, the web service
failed, or a file cannot be read.

## Its files

In the module's data folder, each written whole through a temporary file and
renamed into place:

- `secrets.json`, format 1, mode 0600 from the moment it exists: this
  installation's serial, the country, the refresh token, the cookies, the
  `csrf` number, the account's id and when the cookies were given. Never a
  password. None of it is ever logged.
- `devices.json`, format 1: for each Echo device what Amazon's list said it
  is (its serial, device type, family, what it can do, its sensors and the
  account it belongs to). No names, no rooms.

`backup` copies both. A file that cannot be read leaves the module without
devices, its health `degraded` with the reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Echo devices | 64 |
| Sensors asked for in one read | 64 |
| One request | 10 s to connect, 30 s in all; an answer at most 4 MiB |
| Requests to Amazon at once | 8 |
| Reads | every 5 minutes and 3 s after a command; the smart-home list every 6 hours |
| Cookies | renewed once a day |
| Text spoken at once | 250 characters |
| Commands waiting for their outcome | 64; 60 s at most |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| Memory cap | 64 MiB: the smart-home list of a large home is several megabytes of JSON |

## What HomeSM must register

- **The app's identity** (`HOMESM_ALEXA_DEVICE_TYPE`, and the name and
  version): Amazon has no developer registration for these interfaces. The
  device type of Amazon's own Alexa app for iOS is the one other programs
  sign in with. The build scripts in this repository give none, so a build
  they make offers signing in only when `HOMESM_ALEXA_DEVICE_TYPE` is set.

## How it is verified

- **Unit tests:** the sign-in page's address (its return address, the
  country's handle, the client id, the challenge, the language) and the
  code read from the address Amazon ends on, a cancelled sign-in and an
  address without a code; cookies from Amazon's lists, unsafe ones left out,
  and the header they make with `csrf`; Echo devices from Amazon's list
  (the phone's app and a speaker group left out) and what each becomes; the
  player's states and values; the text cut at a word; the announcement, the
  spoken text and the volume as sequences; the sensors found in the
  smart-home list and their states, °F converted; do-not-disturb; the files
  round trip.
- **End to end, the test acting as the core** against a fake of Amazon on
  this machine (plain HTTP: registering, the cookies, the devices,
  do-not-disturb, the players, the sequences, the smart-home list and its
  states). The country chosen, the link to the sign-in page with the
  country's handle and the client id; an address without a code asked
  again; the address Amazon ends on taken, its code and the verifier checked
  against the page's challenge by the fake; two Echo devices with their kinds,
  parts, capabilities and suggested names, the phone's app left out; the
  temperature, the light level, what plays and its volume, do-not-disturb;
  Amazon's own `csrf`, set with the device list, sent from then on and
  kept; the secrets file 0600, `devices.json` without names; pausing, the volume
  and do-not-disturb confirmed by the next read; `mute` and a volume out of
  range refused; an announcement with its text, language, device and
  account, a long text said plainly and cut, a picture refused; the web
  service refusing the cookies, a command failing, the cookies renewed and
  the next command confirmed; a restart with the devices back at once
  without names; signing out. A refused renewal asks to sign in again and
  forgets the sign-in. Without the app's identity, signing in is not offered
  and Amazon is not asked.
- **Not verified:** anything against Amazon itself: there is no account. The
  sign-in page's parameters, the page it ends on, registering, the cookies'
  renewal and every endpoint of the web service are as Amazon's answers are
  described in public, not seen; so is whether Amazon sets its `csrf` with
  the device list and takes the module's own number until it does, the
  smart-home list's shape and the device families named. The hosts of
  countries served from their own domain (`alexa.amazon.com.be`) are not
  known to exist. Memory, CPU and size on a small board: nothing was
  measured.

## What it does not cover

- Being told at once what changes on a device: Amazon pushes to its own
  apps only, so everything shows within five minutes.
- Alarms, timers and reminders set on the devices, routines, shopping and
  to-do lists, Alexa's own smart-home devices (they come through their own
  modules or through Matter), Echo's built-in Zigbee hub, music chosen by
  name or from a service, speaker groups, Bluetooth on the Echo.
- Muting (an Echo has no mute here: its volume goes to 0).
