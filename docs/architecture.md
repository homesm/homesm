# Architecture

The design of HomeSM, from the top (people) to the bottom (hardware). The
reasons are in the decision table near the end, numbered from A1. What is
described here without a remark is built; the rest is marked "Designed, not
built", and [targets.md](targets.md#not-built) lists it.

## Terms

| Term | Meaning |
|---|---|
| **Core** | The part that holds the model of the home, runs automations, checks permissions and serves the API. One per installation |
| **Installation** | One HomeSM: one core with its modules, one data folder, one backup. It holds one home, or several homes that share its radios; each network serves every home or the homes chosen for it ([API](contracts/api.md#homes-of-this-installation)) |
| **Module** | A separate program that connects one kind of device or service: a radio protocol, a brand's network protocol, a bridge |
| **Face** | A way in from outside: the web UI, the API, a webhook, the local MCP server |
| **Capability** | One thing a device can do or measure, with typed values: on/off, level, temperature, lock |

## The whole system

```mermaid
flowchart TB
  people["People: browser, phone, voice"]
  others["Other systems: API, webhooks, MCP"]
  people --> faces
  others --> faces

  subgraph core["Core: one process, one per installation"]
    faces["Faces: web UI, API, webhooks, MCP"]
    access["Access: sign-in, permissions, one command path, causes"]
    auto["Automation: rules, routines, scenes, expressions"]
    model["Home model: devices, capabilities, people, places, live values"]
    memory["Memory: history, statistics, activity"]
    host["Module host"]
    faces --> access
    access --> auto
    access --> model
    auto --> model
    model --> memory
    model --> host
  end

  host -->|"module contract, local socket"| modules["Modules, each a process of its own"]
  modules --> devices["Radios, network devices, services"]
```

## Where it runs

### The base design: everything on one machine

**The whole system runs on one machine,** and a small board is enough. The
core, the web UI, the rules, the history and the device modules all run on
that machine, side by side, with nothing else required. Every target in
[targets.md](targets.md#targets) is set for this arrangement and measured on a
small board: an SMHUB Essential, with one 1 GHz RISC-V core and 512 MB of memory.

"Modular" does not mean "spread over several machines". The modules are
separate programs on the same machine, started only when their kind of device
is in use.

What one small board runs:

| Part | On one small board |
|---|---|
| Core, web UI, rules, history, statistics | yes |
| Every device module: Zigbee, Thread, Matter, Z-Wave, Bluetooth, WLED, ESPHome, Shelly and the others | yes: each is a small Rust program |
| The marketplace and what is installed from it | yes |
| Speech recognition, camera video processing, a local language model | no: beyond one 1 GHz core and 489 MiB whatever the software |

A home that outgrows a small board moves to a larger machine whole, by a
backup ([Moving to another hub](#moving-to-another-hub)); its radios can be
USB sticks there or coordinators on the network.

### More than one machine

Designed, not built: modules on another machine than the core, a **node**,
for homes that outgrow one machine and for the heavy services in the last row
above. Modules are separate programs behind one contract, so nothing in a
module has to change for it.

- A node hosts modules and opens one encrypted, mutually authenticated
  connection to its core, which carries all its modules' traffic. The node
  dials out, so it works behind a router without opened ports, and it joins
  by a code shown in the UI.
- When the link is down, the node keeps its devices' state, holds changes in
  a bounded queue and reports the gap when it reconnects; the core shows the
  node's values as stale.
- A rule whose devices all live on one node can run there, with the rule
  engine the core uses.

## Top to bottom

### 1. People and other systems

| Who | Reaches the system through |
|---|---|
| Someone in a browser | the web UI |
| Someone on a phone | the browser, or the HomeSM app for Android ([On a phone](#on-a-phone)) |
| Apple Home, Google Home, Alexa, SmartThings, and their phone apps | designed, not built: a Matter bridge, in which chosen devices appear there, locally, without a cloud account |
| Any system that speaks MQTT | designed, not built: an MQTT face with a documented topic layout, which publishes values and accepts commands |
| Someone away from home | a private network (Tailscale, WireGuard), a name of the home's own, or HomeSM Remote Link ([remote access](remote-access/README.md)) |
| Scripts, tools, other software | the API with a scoped token; webhooks |
| An AI assistant on the home network | the local MCP server, in testing ([MCP](contracts/mcp.md)) |

Other systems are reached through standards. No face imitates another
product's private API.

### 2. The web UI

- **Stack:** Preact, TypeScript, Vite, plain CSS and the same kit as the
  SMHUB's own UI, so one skill set serves both. HomeSM has its own
  interface on every machine; on an SMHUB, the hub's own pages link to it.
- **The home screen builds itself** from rooms and the kinds of devices in
  them. Adding a lamp to the kitchen puts it on the kitchen's page. People who
  want to arrange things can; nobody has to.
- **The screen is made of cards** (A34): each room and each page of one's
  own is a grid that flows, 2 columns on a phone and 4 to 6 on a wide
  screen, of cards that are small (1×1), wide (2×1), large (2×2) or the
  whole width. A device's card is its tile, with the values and controls
  chosen for it; the other built-in cards are a room at a glance, a group
  of one kind switched as one, a value with its history, a gauge, a
  forecast, a routine or scene button, a player, a thermostat, a list, a
  camera's latest picture (A101), a floor's plan (A102), a map of the
  household, a web page, a
  picture with devices placed on it and a heading or a
  note. "Edit" changes them by tapping: a card's sheet with its
  size as pictures and what it shows as a checklist, and a gallery that
  suggests cards for the room's devices first; cards are dragged by touch
  or mouse, and moved to another room, a page or the favourites. What one
  changes is a layer of their own over the home's, holding only the changes,
  so the rest keeps arranging itself (A51,
  [API](contracts/api.md#the-home-screen)). The editor has two depths,
  chosen with one switch in its bar, "More options", each person's own: it
  adds conditions that combine, cards that fill themselves from a filter,
  what a tap and a hold do, a room's status line and graphs of several
  values, and never changes what the screen shows or what anyone may do
  (A52).
- **Controls come from capabilities.** A capability has one control and one
  tile, drawn the same way for a Zigbee lamp and a Matter lamp. A new device
  needs no UI work.
- **Forms come from schemas** the core sends: setting up a module, a device's
  settings, the fields of a rule.
- **Rules are built in a visual editor of our own**
  ([The rule editor](#the-rule-editor)).
- **Live data over one WebSocket.** A page subscribes to what it shows and
  receives only changes. Nothing is polled.
- **Simple by default, advanced on request:** more depth where it is
  used, behind a labelled step there ("More options" in the home screen's
  editor, A52; the rule editor's levels), and technical details shown to a
  person who asks for them ("Show technical details", kept per person with
  their menu); every text translatable, every value formatted for the
  user's region and units.
- **Each person's menu** (A46). A person chooses which items their main
  menu shows, in which order, and whether it starts folded to the side
  (icons only) or open; a button at its foot folds and unfolds it, and it
  starts as it was left. A computer, a tablet and a phone, told apart by
  the browser's width (a phone narrower than 600 px, a tablet narrower than
  1,024 px), show one menu until the person gives a kind of screen its own
  items and order. The core keeps it all with the person, so that it
  follows them to every browser. Administrators decide what each menu may
  hold: the items left out of everyone's menu in a home, administrators'
  too; menu presets that hide main menu items, Settings sections and the
  home screen's tools, given to groups and people (a group's preset holds
  for everyone in it and in the groups inside it); and, for one person,
  items turned on, which wins over everyone's setting and presets, or
  turned off. The most specific wins. The person's own choice only hides
  more and orders: they cannot bring back what is left out. Settings and
  its Menu section always show, so that everyone finds their menu. Nothing
  of it is a right: what anyone may do is what their rights say, and a
  page left out opens from its address
  ([API](contracts/api.md#menus-and-presets)). The main menu holds what a
  household uses: Home, Lists, Calendar, Plan, Rooms, Automation, Devices,
  Notifications, People and Settings; how the home's networks run is a
  section of Settings. With chat on, the menu has Chat, which for a person
  who has chat stands in the place of Notifications ([Chat](#chat)); with
  chat off nothing of it shows but Settings › Chat. The bar at the bottom,
  below 900 px (a phone, and a tablet narrower than that), draws this
  screen's menu and holds at most five places: every item of it while there
  are five or fewer; with more, the first four in the person's order for
  this kind of screen (its own, or every screen's while it has none), or,
  with no order of theirs, four by their rights, drawn in the menu's order:
  Home, Lists, Calendar and Notifications for a person who may not
  configure the home, Home, Lists, Notifications and Automation for one who
  may, Chat in the place of Notifications for a person who has chat; and
  More, which holds every other item their menu shows, so that none is out
  of reach below 900 px.
- **Every device page says what happened to it and why:** its recent commands
  and changes, each with its cause (a person, a rule, a module, and the cause
  before it), read from the activity log. "Why did the light turn on?" has an
  answer one tap away.
- **Networks first, then the devices on them.** "Add a device" asks how
  it connects (Zigbee, Bluetooth, Wi-Fi or cable, an infrared remote, an
  account or a service, something of the home's own), turns on what that
  needs, and leads on from there: the Zigbee network set up once, then a
  pairing window; what listens for Bluetooth, then what is heard nearby; a
  search of the home network grouped by brand. Settings › Networks has a
  card per kind of network (Zigbee, Z-Wave, Thread, Matter, Bluetooth), which
  sets the first one up where there is none, and a kind's page a card per
  network with its devices; a device's page names its network. No page
  asks a person to know what a module is.
- **The modules themselves** (state, memory, CPU time, restarts, their last
  lines, turning them on and off) are a technical page under Settings ›
  Advanced; the safe mode is in Settings.
- **Budget:** a first load of at most 1,000 KB as the machine sends it.
  The Calendar tab's own code, loaded when it is opened, is at most 60 KB,
  and the Kids view's at most 80 KB, the room going to how they look, the
  Kids view's above all ([web UI](development/ui.md#the-calendar-tab)).
- **A marketplace page** to find, install and update additions: Settings ›
  Marketplace, for administrators, loaded when it is first opened
  ([The marketplace](#the-marketplace)).
- **Looks:** each person chooses how the app looks to them, a ready-made
  theme, an accent colour and light or dark, and an administrator makes one
  everyone's; the home screen and each page of it can have a picture behind
  it (A103, [web UI](development/ui.md#looks)).
- **Cards people made** come through a small, versioned card interface, each
  in its own frame, never through the UI's internals. In the arrangement such
  a card takes the form of a built-in one: a size, a name, the devices chosen
  for it and what the person set, as the document in its file names them
  (A104, [cards](contracts/cards.md)).
- **A page can be shared**: its cards and their order, with a blank wherever
  one names a device, a room, a routine or a scene, which whoever adds the page
  fills with their own (A105, [shared pages](contracts/pages.md)).
- **An AI assistant may draft a page** for the person who connected it: the
  home screen says that it waits, and the person looks at it with its live
  cards and adds it or deletes it (A106, [MCP, "Drafts of
  pages"](contracts/mcp.md#drafts-of-pages)).

#### On a phone

The phone matters: most people control their home from a phone.

A phone reaches the home in one of these ways:

| Way | What it gives | State |
|---|---|---|
| **The phone's browser** | HomeSM's interface: the whole home, rules, settings; notifications in the open page | built |
| **Our app for Android** | the same interface inside a thin app, a link of its own to the home, and notifications with buttons | built: a program of its own, in the repository `homesm-android`; in no store |
| **Our web app** | HomeSM's interface, added to the phone's home screen, with notifications | designed, not built |
| **Our app for iOS** | as the app for Android | designed, not built |
| **Apple Home, Google Home, Alexa** | chosen devices in those apps and their voice assistants, through the Matter bridge, controlled locally; each app shows only what it supports through Matter | designed, not built |

There is one interface to build. The apps wrap the web interface and add
only what a page cannot do; there is never a second, separate phone
interface.

What each is designed to do:

| | Web app | Android and iOS apps |
|---|---|---|
| Control, rules, settings, history | yes | yes, the same interface |
| Notifications | yes, on Android and on iPhones since iOS 16.4, once added to the home screen | yes, reliably, with action buttons |
| Where the person is, for presence, zones and the map (A56) | only while the page is open, on a secure page, once the person lets it | yes, at the edges of the home's zones, in the background |
| Widgets, quick controls, watch, car | no | added over time |
| The lists without a connection, in the shop | no | yes: a copy of the lists the person may see, its changes sent when the home's machine answers again |
| Chat ([Chat](#chat)) | alerts in the open page; what is written while the connection is lost waits in the page, at most 100 messages for 7 days, and is sent when the home answers again | the same, and at home a system notification for each conversation, which gathers its messages, none while that conversation is open; tapping a notification of the home opens Chat's row Home |
| Without a licence for HomeSM Remote Link | only in the browser at the machine's local address: not installable, no notifications | in full at home, notifications included; away from home only the copy of the lists |

**What the web app needs**

- **A trusted certificate.** At home, HomeSM serves its page over
  plain HTTP. Phones then refuse to install the page as an app or to send it
  notifications. Each installation needs an address with a
  certificate from a public authority: one it gets with
  [Remote Link](remote-access/remote-link.md). Two things are
  open: how the name reaches the machine inside the home where a router
  blocks public names that point to a home address, and what a home does that
  stays offline longer than its certificate lasts.
- **A notification relay** (designed, not built). Apple and Google deliver
  notifications only from a
  server that holds the publisher's keys. HomeSM Remote Link runs a small
  relay that passes them on. The relay cannot read them: web notifications
  are encrypted for the phone by the web standard, and the apps encrypt them
  with a key agreed with the phone when it is added. The relay is a Remote Link service
  and needs a licence. At home, the apps receive notifications directly from
  the home's machine, without the relay and without a licence.

**What the apps add**

- **Pairing at home, without Remote Link** (Settings › Phones,
  [the app's link](contracts/app-link.md)). The app scans a code from the
  home's machine that carries
  its addresses, the fingerprint of the home's own link key and a secret
  good once for 5 minutes; the person confirms the phone by its name and by
  six digits that the phone and the page both show. From
  then on the app reaches the home by one link, at home on a port of its
  own and from outside through the relay: TLS with the hybrid key
  exchange to the pinned link key, and inside it a layer keyed with a
  secret the phone and the home share from pairing, which moves forward
  every day. So the apps work in full at home with no licence.
- **Notifications with buttons** ("Turn off", "Open camera").
- **Arriving and leaving** (designed, not built in the app; the home's side
  is). The app hands the home's zones (`GET /zones`)
  to the phone's own geofencing, which wakes it at a circle's edge; it then
  sends its place with the request the web page sends
  (`PUT /people/{id}/location`), and the core works out the zone as for any
  place (A56). Between edges it sends nothing, so no track leaves the phone,
  and only while the person lets their phone say where they are.
- **Quick controls and widgets** (designed, not built): the phone's own
  controls for favourite devices and scenes.
- **A small bridge** between the page and the app, of our own and versioned
  (designed, not built):
  the app tells the page what it can do (location, notifications, widgets),
  so one page serves the browser and both apps.

**Signing in.** A paired phone is its person's own credential: a token of
the kind `phone`, with that person's rights, used only through the app's
link, without a password. A lost phone is removed in Settings › Phones or
from the list of the person's devices, which ends its links at once.

**Away from home** the phone reaches the home's machine through one of the
ways of [remote access](remote-access/README.md): the browser through any of
them, the app through HomeSM Remote Link, which cannot read the traffic.

**Without the apps,** "who is home" comes from the home network: the phones
module notices the household's phones on the Wi-Fi, and a Bluetooth tag on
the keys or in a school bag is heard by the Bluetooth module. Each becomes a
source of its person's presence (A39). It is less reliable, because phones
turn their radios off while asleep, but needs nothing installed on the
phone.

### 3. Faces

| Face | For | Default |
|---|---|---|
| **API** | the UI, tools, modules' own pages: resources, actions and one event connection, described in one OpenAPI file | on |
| **Webhooks** | something outside triggers a rule | per rule |
| **MCP**, the local MCP server, in testing | AI assistants list, read and control within a token's rights; they draft rules, routines and scenes, which do nothing until a person approves them in the editor, and pages of the person's home screen, which the person adds; and protected kinds (locks, alarms, garage doors) need a person's confirmation | answers nobody until a connection is made for an assistant |

A face that nobody uses opens no socket of its own and runs no task. Every
face goes through Access.

### 4. The core

One process: one Tokio runtime, one SQLite writer thread, a small blocking
pool. Its parts are crates whose dependencies point down only.

What is asked of the databases is done in the order it was asked. A request
waits for its answer, and for one of 1,024 places in the writer's line. A
write that nothing waits for is kept behind a full line too. The devices a
module reports and the numbers of their new values come a message at a time,
faster than a disk takes them one by one when a whole network joins: while
the last thing in line is such a save, what comes joins it, each device in it
once, and one transaction writes it. So every device keeps its id, and every
value its number and with it its history, however many join at once.

#### Access

- **One command path.** Every change to a device, from the UI, a rule, a face
  or a module, is the same call: who, which device, which command, which
  values. Permission is checked there and nowhere else.
- **Quiet hours are the one filter on it.** After the rights and the
  arguments are checked and before the module is called, the home's quiet
  hours may make a command of a rule, a routine or a scene quieter: a light
  no brighter than the quiet level and no cooler than warm white, a speaker
  no louder than the quiet volume ([API, "Quiet hours"](contracts/api.md#quiet-hours)).
  It sits there because that is the one place every command passes with its
  cause and its checked values: one rule covers rules, routines, scenes,
  groups and places alike, no rule has to be written around the night, and
  a person's own command, which carries its person as the cause, goes as it
  was asked, as does a scene or routine a person runs by hand (the engine
  marks such a run, and what it runs, as the person's). The rule stays as
  it is; the operation records what was
  changed, so the run's story and the history say so. Rules that answer
  safety (smoke, carbon monoxide, a leak, an alarm, a siren) and rules
  marked so are never held back, nor sirens and alarms themselves.
- **Adaptive Lighting sits on it too.** A command that turns on a light
  that follows the sun's colour is preceded by the colour of the moment,
  from anyone, so the light comes on in it; a colour from anything else
  pauses it for that light until the light is turned off, and a command
  by hand to a light that Room Lighting runs holds that room
  ([Lighting without rules](#lighting-without-rules)).
- **Rights:** see, control, configure, administer; each for the whole home,
  for rooms, or for single devices. A guest can be given one room; a wall
  tablet one floor; a child everything but the locks.
- **Groups of people.** People who should have the same are put in a group
  of the home: Hosts, Young ones, Inner circle and Guests are there from the
  start, and administrators rename and change them and make their own
  ("Cleaners"), at most 32. A person may be in several groups (Bob in
  Guests, Garage and Summer house) and has their rights and their own
  together, the broadest of each, as in a team site's groups: something
  given to a person (the garage door for a sixteen-year-old) or another
  group never takes a right away, and someone who should have less is
  taken out of a group. A group may sit inside one other group of the
  home, four levels deep at most (Guests › Weekend guests › Summer house
  guests › Pool and sauna): its people are in every group around it as
  well, and have what each gives by the same rules as for several groups,
  so an inner group only adds (A45). A group also says how presence counts
  its people (living here or visiting, in place of their own; living here
  when any of their groups says so), and may hold weekly hours and the
  home network only, which hold for its people besides their own when
  every group of theirs has them. The command path checks what a person
  has with their groups, as it checks any rights. Hosts is never removed
  and always has someone in it, directly or through a group inside it; a
  group removed leaves its people its rights as their own and puts them in
  the group around it, and the groups inside it move up a level with its
  rights added to theirs, so nobody loses what it gave. The person who sets
  a household up is one of its Hosts
  ([API](contracts/api.md#groups-of-people)).
- **Hours.** A person's rights may hold the hours they apply: a first and a
  last day, and weekly periods of days and hours, in the home's time zone
  (the cleaner on Tuesdays 9:00–12:00; a guest from Friday to Sunday). Dates
  are always the person's own; their groups' weekly hours hold besides
  theirs when every group has some, so a person whose groups all have hours
  has rights only within both.
  Outside them the person has no rights: they cannot sign in, their
  sessions, tokens and AI connections are refused with the reason, and so is
  a command on the command path; an open event connection is told and
  closed at the instant they end. Within them the right for locks, alarms
  and garage doors still applies, so a door can be opened for a guest's
  hours alone. Rules and routines the person made keep running: they belong
  to the home. The home always keeps an administrator without hours, judged
  on the rights of the person and their groups together.
- **In a building** the rights of a request are the asker's membership in
  its home with that home's group of theirs, resolved once per request (a
  building's groups are each home's; a household's, like its people, the
  installation's): the common areas and vacant flats
  take them from the installation right, and an occupied flat has none for
  anyone but its members. What belongs to the installation (modules,
  networks, backups, the safe mode, updates, the installation's settings,
  the homes themselves) is checked against the installation right.
- **The home network only.** A person's sign-in, sessions and tokens can be
  limited to this machine and the home's network (loopback, the private
  ranges, link-local and unique local addresses, the IPv6 networks of the
  machine's own interfaces). It is judged by the address of the connection
  itself, never by a header such as `X-Forwarded-For`, which anyone can
  send. Tailscale's range is away: it is a way in from outside, and the same
  range is a provider's shared address space. A visitor through Remote
  Link's relay, or through a tunnel module's door (Tailscale, the WireGuard
  VPN), is away whatever address the relay or the tunnel names (A84).
- **Every command and every change carries its cause:** a person, a rule, a
  module, and the cause before it. The activity log, "why did this happen?"
  and loop protection all read it.
- **Sign-in** is HomeSM's own, on every machine: a password, kept as an
  Argon2id hash, and for those who set one a second step, a code from an
  authenticator app (TOTP, RFC 6238) or one of ten recovery codes. The second
  step's secret is in `secrets.db`, not in `home.db`, so a copy of the home
  alone does not give it away; recovery codes are kept as hashes. Failed
  attempts, passwords and codes together, are limited per user name and
  per network, an IPv6 address counted by its first 64 bits, in tables
  whose limits a flood of addresses or made-up names cannot use to free a
  user's count (A83; [API, "Signing in and rights"](contracts/api.md#signing-in-and-rights)).

#### Home model

See [The home model](#the-home-model). In short: devices made of typed
capabilities, people and places, live values in memory, definitions in one
database.

#### Automation

See [Automations](#automations). In short: rules are data in a when-if-then
form with typed expressions, built in our own editor; they are checked when
saved, compiled to subscriptions, and explain every run.

#### Memory

- **Three kinds of history,** all SQLite (the files and tables are in
  [Storage](#storage)):
  - *Samples:* numeric readings as (10 minutes, value id, time, number), in
    files split by week. One clustered key, led by time, no other index.
  - *Activity:* discrete changes, commands and rule runs with their cause, in
    the same weekly files.
  - *Statistics:* 5-minute and hourly rows (mean, minimum, maximum, sum),
    each with the readings it counted and flags that say what happened in
    it; hourly kept without limit, 5-minute 10 days, as long as history;
    for a part that switches on and off and measures neither power nor
    energy, the time it was on in each hour. Energy use, its cost and
    estimates are built on them ([Energy](#energy)).
- **Statistics are computed from live values** as they pass, not by reading
  rows back. A total's readings are judged one by one, so a meter that
  steps back, starts again or goes silent is never counted twice
  ([Totals](#totals)).
- **Writes are batched**: every 2 minutes, at shutdown, before a backup, a
  package or an export, and at once when the readings, state changes and
  activity entries waiting reach three quarters of their limit (7,500 of
  10,000). One write runs at a time, from taking its batch until the
  database thread has written it or put it back, also when what asked for
  it went away meanwhile (an export cancelled), and every other waits for
  it; after a write that failed none is early until the next regular one,
  and one that the buffer's mark asked for while another ran runs after
  it. The
  unwritten tail is served from memory. A power cut, or the core killed
  without its orderly stop, loses at most those 2 minutes of graph and of
  the activity log, and up to about a minute more that Linux and F2FS had
  not yet written (`synchronous=NORMAL`), never a setting. A batch whose
  write fails (a full disk, a file another program holds) is kept in
  memory and written with the next one, within the limits of what waits
  ([Limits](#limits)); a week whose file is at another format (its upgrade
  at start failed) is neither read nor written, and the rows of that week
  are dropped and counted while the other weeks and the summaries are
  written. A batch being written stays in memory, shared with the write,
  until the database thread has written it or put back what it did not
  keep; what goes back is the batch itself, cut to what was not kept, not
  a copy of it. `GET /history/samples` (raw readings and state changes as well as
  statistics), `GET /history/activity`, `GET /energy`, a person's presence
  history and the assistants' `read_history` and `read_activity` read
  memory on that thread beside the files; the rules' history figures, the
  helpers' stretches and replay, which read the files themselves, take
  memory first and then the files, and keep each reading and state change
  once by its time, each activity entry by its id. So each reading and
  each row is counted once while a batch is written and when its write
  fails; the hours of time on are read only on that thread, so energy
  never adds one twice. A flat moved out of is dropped from the batch
  being written too: a write that fails does not put its history back.
- **Old samples go by deleting the oldest file.** No row deletes for it,
  and a file is rewritten only once: when the core upgrades its format at
  start ([Inside a history file](#inside-a-history-file)). The 5-minute
  statistics older than history are deleted by the hourly purge, a
  15-minute bucket of every value at a time, so the writer is never held
  long.
- **Configuration is versioned.** Every change to a rule, a room, a device,
  a person or a setting is kept with who made it and when, as the version
  before it and the version it left, and can be undone with the same rights
  and checks as the change itself ([the record of changes](#the-record-of-changes)).

#### Module host

- Starts each module that is turned on as a process of its own, stops it when
  it is turned off or the core stops, and starts it again within the restart
  limit ([below](#what-the-host-gives-a-module-and-what-it-watches)). Two
  kinds of module it only connects to: one that the machine's service manager
  runs because it needs a right the core does not have (`--service-module`,
  [running](running.md#options-of-the-core)), and a program of the administrator's own
  ([a developer module](contracts/module-protocol.md#a-developer-module)).
- Speaks the module contract to its modules over Unix sockets (named pipes on
  Windows).
- A few things with no device of their own are built in: time, sun and
  dates (weekdays, the days of the month, a holiday), virtual devices,
  derived values, webhooks, shopping and to-do lists, and the machine the
  core runs on, and the calendars kept in HomeSM. A calendar that lives with
  a service on the internet (Google, Microsoft, iCloud, Nextcloud, a shared
  link) is not among them: it is synced by the module `calsync`, with that
  module's HTTPS client, its limits and its one right, the internet, so the
  core makes no request to the internet for it; the core keeps only an
  index of its next weeks (A91).
- **Maps** ([maps](maps.md)). The vector tiles and address searches of the
  UI's maps are fetched by the core itself, from three named hosts
  (OpenFreeMap, OpenStreetMap's vector tiles, Photon) and no other, with the
  module kit's HTTPS client; the tiles are kept in the data folder. The first
  run shows a map before any module is set up, and the home's browsers never
  reach a map service themselves. The rain radar's pictures come the same
  way, from the four weather services named in [maps](maps.md#rain-radar)
  (A57).
- **Speech clips for the home's speakers** (A44). A rule's `say` and a
  voice's page have a voice make a clip, which its module serves on this
  machine's loopback address; the core gives it an address of its own on
  its listener (`/clips/<token>.mp3`, 10 minutes, the home network only),
  passes each speaker's request on to the module as it is read, and sends
  the players that address ([rules](contracts/rules.md#say-on-a-speaker)).
  This is the only thing the core's listener serves that is not the web UI,
  the API, its event connection or the local MCP server.

#### Start and idle

On an SMHUB the core answers 1.00 s after its first start in a new data
folder, and 0.86 s after a restart with a home of 54 devices (30 December
2026); an idle core uses no CPU and holds little more memory than it works
with ([measured](targets.md#measured-on-an-smhub)).

- **What the build can read is not read at start.** The capability
  catalogue's YAML files are read and checked when the program is built and
  built in as JSON (`homesm-base/build.rs`), which the core reads in a few
  milliseconds. So is what the core and its modules say themselves (the
  crate `homesm-words`: a notification, a chat's answer, a demo's entry
  page), one file a language, about 5 KB each as packed: a language is
  unpacked when it is first said.
- **A new database is written once.** A new `home.db` is made at its newest
  format in one transaction ([Inside `home.db`](#inside-homedb)); `state.db`
  and `secrets.db` make their tables in one transaction each, on a thread of
  their own while `home.db`'s are made: in a new data folder they mostly
  wait for the disk while `home.db`'s keep the processor busy.
- **What a start does not need is made at first use.** An HTTPS client (the
  maps', the rain radar's, the marketplace's, an update's, a module's) reads
  the machine's root certificates and builds its TLS at its first request
  over TLS, not when it is made; the clients of a process share one reading
  of the certificates while any of them holds it.
- **The start's code is let go of.** A start runs code spread over the whole
  program once, and the kernel keeps it in memory, 64 KiB around each page
  touched. 30 seconds after its start, each process of the program (the
  core, each built-in module, the MQTT broker) lets go of the pages of its
  code and read-only data (`homesm_modkit::pages`, Linux and Android). Only
  pages of the program file that are never written go: clean pages, which
  the kernel itself takes back whenever memory runs short, and which a later
  use maps again from the file as it runs. What the idle core's timers run
  comes back that way and stays.

### 5. The module contract

One versioned interface between the core and every module, described in JSON
Schema and checked on both sides.

The contract is designed for HomeSM on its own terms, not from the API of an
existing program.

| Topic | Content |
|---|---|
| Transport | JSON-RPC 2.0 over a WebSocket. Locally on a Unix socket, where file permissions and the caller's user id are the authentication |
| Hello | versions, health, what the module offers |
| Set-up | steps described as schemas (form, choice, progress, done) and drawn by the UI, with a QR code to scan, a table of results or a text to copy when a step needs one: joining a network, entering a key, pairing a device, signing in with a phone app |
| Inventory | devices with a stable id, their identifiers, maker, model and versions, a declared kind for each device and part, and their capabilities from the shared catalogue |
| Values | a snapshot with a cursor, then changes; a gap is stated and answered with a new snapshot |
| Events | things that are not a value: a button press, a doorbell |
| Commands | typed, with a deadline; an operation id; the outcome with its evidence (confirmed by the device, sent, failed, unknown) |
| Operations | long work with progress: pairing windows, firmware updates, diagnostics |

Why modules are separate processes:

- **A fault stays where it is.** A protocol stack that crashes or hangs cannot
  stop rules or the UI.
- **Least privilege.** The core needs neither root nor any device: only the
  module for a radio opens that radio, and a right that one module alone
  needs (the phones module's `CAP_NET_RAW`, the Thread module's
  `CAP_NET_ADMIN` and `CAP_NET_RAW`) is given to that module as a service
  of its own, never to the core. The core and its modules run as
  one unprivileged user, `homesm` where a package installed HomeSM; no
  module has a user of its own, so what keeps one module from another's
  files is its own code, not the operating system.
- **Any language.** The contract is JSON over a socket. Our own modules are
  Rust; a program of an administrator's own can be written in any language.
- **Pay for what is used.** A home without Z-Wave never starts a Z-Wave
  module.

#### What the host gives a module, and what it watches

Memory is what breaks small hubs: SmartThings' 256 MB hub stops accepting
devices once 33–45 drivers are installed, and does not tell the user which of
them uses how much. So every module is supervised the same way, whoever wrote
it.

- **What a module does not carry.** Modules written for this system share one
  executable (decision A17), so HTTP, TLS, JSON and timer code is in memory
  once for all of them.
  Discovery on the local network (mDNS, SSDP) is one piece of the module kit
  for all modules (`homesm-modkit`'s `mdns` and `ssdp`): a module asks one
  question from a port of its own and reads the answers sent straight back to
  it, so no module holds the mDNS port; only a module that needs devices'
  announcements (SSDP's, for media players and routers) listens, on a socket
  shared with other programs. Asking while a person adds devices costs less
  than a listener every module would depend on.
- **A memory cap per module.** A module's manifest states the memory it
  needs, and it is started with that as a hard limit: a per-process limit the
  kernel enforces without control groups (`RLIMIT_DATA`, which a small
  board's kernel has too), the runtime's own heap limit for modules written in
  other languages. A module
  that reaches its cap is restarted and reported with the cap it hit.
- **Memory and restarts are shown.** The host reads each module's private
  memory, CPU time and restarts, and the UI's page of modules shows them. When the
  machine runs short of memory, the message names the largest modules instead of
  failing quietly.
- **A frozen module is noticed.** A program can hang and still be there. The
  core asks a module that has said nothing for a minute whether it is there,
  and once more; one that answers neither within a minute is ended and
  counts as one that stopped, so that it is restarted and its devices' last
  readings are marked stale meanwhile. A module whose devices report is
  never asked. What this cannot see is a module that answers while a part
  of it hangs
  ([module protocol](contracts/module-protocol.md#a-connection-start-to-end)).
- **A restart limit.** A module that stops is restarted after 5 s, then 30 s,
  then 2 minutes. After three failures within ten minutes it is left stopped
  and reported with its last log lines until someone starts it again. The
  host's own service supervisor does this where it has one; otherwise the
  module host does. A program of the administrator's own that is away is
  waited for instead: looked for after 5 s, 30 s and then once a minute,
  with no failure counted; one that answers wrongly fails as any module
  ([module protocol](contracts/module-protocol.md#a-developer-module)).
- **A safe mode.** The system can start with every module and every rule
  switched off: on request in the UI, or by itself after the core has failed
  to start three times in a row. Modules are then turned on one at a time to
  find the one that breaks the home.

#### What the boundary costs

A fair question is whether separate processes talking JSON are efficient
enough on one small core. It was measured on that small board (an SMHUB
Essential) on 2026-11-06 with a test program in which two processes
exchange the contract's messages over a Unix socket, each on a single-threaded
Tokio runtime (`tools/ipcbench/`, one run, the board otherwise idle):

| What | Measured on the board |
|---|---|
| A command and its answer across the boundary (encode, send, parse, reply, parse) | 0.30 ms each (20,000 in 6.1 s; worst single one 3 ms) |
| Value changes flowing from a module into the core, parsed and stored | 38,000 per second; 26 µs each |
| The same encoding and parsing with no boundary at all | 23 µs per message |
| Memory of an idle process of this kind | 0.5 MiB resident, 0.1 MiB private |
| The test binary | 0.5 MB |

What it means:

- **CPU:** a typical home produces a few value changes per second. At 26 µs
  each, even 100 changes per second use 0.3 % of the board's core. The ceiling
  is about four orders of magnitude above what a home produces.
- **Delay:** a command gains 0.3 ms by crossing the boundary. A Zigbee lamp
  answers in tens to hundreds of milliseconds.
- **Memory:** the boundary itself costs about 0.1 MiB per process. Real
  daemons on that board hold 1.5 and 2.4 MiB of private memory with their state
  loaded. Ten modules of that kind would be 15–25 MiB.

#### Would building a module into the core save memory?

A little, and not enough to matter. The Zigbee daemon is the largest module
there is, so it is the test case. Read on an SMHUB Essential on 2026-11-06:

| Process | Resident | Its own memory | Program code held in memory | Code in the binary |
|---|---|---|---|---|
| Zigbee daemon | 21.7 MiB | 2.4 MiB | 19.4 MiB | 26.7 MiB |
| Hub manager (a daemon of the core's kind) | 5.9 MiB | 1.9 MiB | 4.0 MiB | 3.6 MiB |

What merging the two into one process could save:

- **Own memory:** only the fixed cost of being a separate process, because
  the module's state (its network, its devices, its database cache) is needed
  either way. That fixed cost lies between 0.1 MiB (an idle process, measured)
  and about 1 MiB.
- **Program code:** only the libraries both contain, loaded once instead of
  twice. That cannot be more than the smaller program's whole code: under
  4 MiB, and in practice less.

So the saving is at most about 5 MiB, around 1.5 % of the memory that board
has available, and it is an estimate from these readings, not a measured merged
build. The price would be everything the separation buys: a fault in the radio
stack could stop rules and screens, the core would need the radio and the
rights to open it, and the module could no longer be replaced, updated or
moved by itself.

Most of the code saving is available without merging: programs started from
the same executable share its code (decision A17).

The larger lever is elsewhere. Of the Zigbee daemon's 21.7 MiB, 19.4 MiB is
its own program code. That figure is the same wherever the code runs; it
shrinks only if the program does.

#### Many small modules: one program file or many

With ten or twenty modules the question becomes what each one adds. Measured
on the same board on 2026-11-06: 20 idle module processes of the test program
(0.5 MB), started once from a single program file and once from 20 separate
copies of it, read from the kernel's memory counters:

| | 20 processes from one file | 20 processes from 20 files |
|---|---|---|
| Their own memory | 1.5 MiB | 1.4 MiB |
| Program code held in memory | 0.4 MiB, once | 7.0 MiB, 0.36 MiB each |
| Kernel bookkeeping (process tables, stacks) | 1.0 MiB | 1.0 MiB |
| **Total** | **2.8 MiB** | **9.4 MiB** |
| **Per module** | **0.14 MiB** | **0.47 MiB** |

- **From one program file, a module costs 0.14 MiB** plus whatever it keeps
  for its work (1–2.5 MiB for the two real daemons measured on that board).
- **From its own program file, a module also brings its own copy of the
  code.** Here that is 0.36 MiB, because the test program is small. For a
  module as rich as the hub manager it is about 4 MiB (measured: 4.0 MiB of
  code in memory), so ten such modules would hold 40 MiB of mostly identical
  code.
- **Code that is not used is not loaded.** The kernel reads a program file
  into memory piece by piece as it runs. A machine without Z-Wave devices never
  loads the Z-Wave part, even if it is in the same file.

This is why decision A17 puts the core and the modules written for this
system into one executable, started in different roles as separate processes.

Where a modular design does cost, and the rule that answers it:

- **Program files.** Every separate binary keeps part of its own code in
  memory: one existing 36 MB daemon on that board holds 19 MiB that way
  (measured). So the core and the modules written for this system are **one
  executable started in different roles**: the code is loaded once and shared
  between the processes. A module that keeps a binary of its own should be
  small.
- **Modules in other languages** bring their own runtime and its memory: a
  bare Node.js process is 44 MiB on that board (measured). That is the cost of
  the runtime, not of the boundary; the manifest states it and the install
  screen shows it. Our own modules are Rust for this reason.
- **Streams** (audio, video, raw radio frames) do not belong on a JSON
  channel. They get a byte channel of their own between the two ends.

### 6. Modules

Every module is our own Rust program.

#### How many, and where each kind lives

An integration lives in one of two places. The choice follows what it
touches, not how large it is.

| Where | What goes there | Why |
|---|---|---|
| **Inside the core** | things with no hardware and no conversation with outside devices: time, sun, dates and public holidays, virtual devices, derived values, scenes, webhooks, notifications, lists and calendars kept in HomeSM, chat | there is nothing to isolate; they are part of the model. A calendar of an account or a shared link talks to a service on the internet, so it is a device of the module `calsync`; the core and the module read and write iCalendar with one library of our own (`homesm-ical`), and WebDAV and CalDAV with another (`homesm-dav`) |
| **A module, a process of its own** | everything that talks to a device or a service: the protocol stacks (Zigbee, Matter, Z-Wave, Thread), Bluetooth, an SMHUB's own hardware, network device families (Shelly, Hue, WLED, TP-Link, ESPHome and others), MQTT devices, devices described in a file, makers' clouds and online services | a fault stops one module and names it; a radio has one owner; a module is given only what it needs |

A module that is turned off has no process. The small integrations are built
into HomeSM's one program file and started from it, each as a process of its
own, so one costs 0.14 MiB beside what it works with
([above](#many-small-modules-one-program-file-or-many)). The five subsystems
(zeesm, zwsm, mtsm, thsm and tssm) are programs of their own, released from
repositories of their own. HomeSM's packages carry the builds that
`subsystems.lock` names
([checks and releases](development/ci.md#the-lock-file-of-the-subsystems));
the macOS archives carry none.

"Wi-Fi" is not a module. A Wi-Fi device speaks Matter, MQTT or its maker's own
protocol, and belongs to the module for that.

Small integrations are deliberately not put into the core itself. It would
save 0.14 MiB each (measured) and cost the core both of its protections: it
would need rights to hardware and to the network, and a fault in
device-handling code could stop rules and screens.

"Built in" in the table: a Rust module in HomeSM's one program file.

| Module | Covers | Built as | Note |
|---|---|---|---|
| Zigbee | Zigbee devices | zeesm, a Zigbee gateway daemon in Rust; radios in the machine or SLZB coordinators on the network | owns the radio, one network or several ([the module](modules/zigbee.md)) |
| WLED | WLED lights and strips | built in | found with mDNS; changes pushed on a light's WebSocket ([the module](modules/wled.md)) |
| Thread | Thread border routing, needed by Matter devices on Thread | thsm, a Thread border router in Rust | no devices of its own; a border router on each radio ([the module](modules/thread.md)) |
| Matter | Matter devices over Wi-Fi, Ethernet and Thread | mtsm, a Matter controller in Rust | ([the module](modules/matter.md)) |
| Z-Wave | Z-Wave devices | zwsm, a Z-Wave stack in Rust | carries its device knowledge with it ([the module](modules/zwave.md)) |
| Tailscale, WireGuard VPN | HomeSM's web page on a tailnet, or on a VPN, of the person's own | tssm, one Rust program for both | no devices; its visitors come through the core's tunnel door (A84) ([Tailscale](modules/tailscale.md), [WireGuard](modules/wireguard.md)) |
| Other homes | devices of another home shown in this one | built in | reached at the other home's address with a link's token ([the module](modules/homes.md)) |
| Bluetooth | broadcasting sensors, beacons | Rust, a process of its own, through BlueZ on the D-Bus system bus and through ESPHome's Bluetooth proxies on the network, the SMHUB's own included | BlueZ owns the adapter and shares it; the module scans passively where BlueZ offers its advertisement monitor; a proxy passes on what it hears ([the module](modules/bluetooth.md), [below](#bluetooth-heard-through-esphome-proxies)) |
| MQTT devices | devices that speak MQTT, including those that describe themselves on the bus: the devices of Zigbee2MQTT bridges, from each bridge's own typed list | built in | an input like any other; commands confirmed by the state the device reports ([the module](modules/mqtt.md)) |
| MQTT broker | mqttsm: the home's broker for MQTT devices, bridges and other systems; accounts and permissions made by HomeSM, retained messages and persistent sessions kept on disk | Rust, a role of the HomeSM executable in a process of its own, and the same broker on its own (`homesm mqttsm`) | 1.9 MiB private with 2,000 retained messages and 103 clients, under a third of Mosquitto's ([the module](modules/mqttsm.md)) |
| ESPHome | ESPHome devices over their native protocol | built in | |
| Hub hardware | the hub's own infrared receiver and transmitter, lights, buzzer, buttons; text messages through its LTE modem | built in | infrared, ambient lights and buzzer exist on the full-size SMHUB only, the LTE modem on the Essential and Premium when fitted |
| SMLIGHT devices | SLZB coordinators and SMHUBs on the home network: their state, radios, programs and firmware | built in | found with mDNS; changes pushed on one WebSocket per device; on an SMHUB that HomeSM runs on, its hardware stays the hub module's and the machine's figures the `machine` device's ([the module](modules/smlight.md)) |
| Shelly | Shelly switches, covers, sensors and meters, both generations | built in | ([the module](modules/shelly.md)) |
| Philips Hue | the lights, sensors, buttons and rooms of a Hue Bridge | built in | changes pushed on the bridge's event stream ([the module](modules/hue.md)) |
| Described devices | simple HTTP, MQTT or Modbus devices | a device description in a file, no code | for the long tail and for makers |
| UPnP | Sonos speakers, other UPnP and DLNA media players, Denon and Marantz receivers, DLNA media servers, routers with UPnP's Internet Gateway Device | built in | found with SSDP; changes pushed with GENA, a receiver's over its own control protocol ([the module](modules/upnp.md)) |
| Google Cast | Chromecasts, Google and Nest speakers and displays, TVs with Cast built in, Cast speaker groups | built in | found with mDNS; changes pushed on one TLS connection per device ([the module](modules/cast.md)) |
| TVs | LG webOS, Samsung Tizen, Android TV and Google TV | built in | paired by the TV's prompt or code; changes pushed where the TV pushes them ([the module](modules/tv.md)) |
| Tuya | the devices of the Smart Life and Tuya Smart apps | built in | signed in with the app's device sharing; changes pushed by Tuya's push service; a Wi-Fi device heard on the home network is reached there with its local key, the others through Tuya's cloud ([the module](modules/tuya.md)) |
| SmartThings | the devices of a person's SmartThings home | built in | signed in on SmartThings' own page (OAuth with PKCE); changes pushed on SmartThings' event stream (server-sent events) ([the module](modules/smartthings.md)) |
| Home Connect | Bosch, Siemens, Neff, Gaggenau and Thermador appliances: dishwashers, washing machines, dryers, ovens, coffee machines, fridges, hoods | built in | signed in on Home Connect's page with the device flow; changes pushed on Home Connect's event stream; nothing reached at home, as Home Connect offers no local interface ([the module](modules/homeconnect.md)) |
| LG ThinQ | LG's appliances of the LG ThinQ app | built in | signed in with the person's own access token; changes pushed by LG's MQTT push service with a client certificate LG signs for a key made on the machine ([the module](modules/thinq.md)) |
| Ring | Ring doorbells and cameras, the Ring Alarm and its sensors | built in | signed in with the account's password and Ring's code; the device list read every 10 minutes, as Ring pushes only to its app; the alarm's changes pushed on one WebSocket per location ([the module](modules/ring.md)) |
| Roborock | Roborock robot vacuums | built in | signed in with an e-mailed code; changes pushed through Roborock's MQTT broker; a robot that answers at home is asked there in its own messages, the others through the broker ([the module](modules/roborock.md)) |
| Alexa Devices | Echo speakers and displays of a person's Amazon account | built in | signed in on Amazon's own page as the Alexa app is (PKCE); read every 5 minutes and after a command, as Amazon pushes only to its own apps; an Echo can be a channel of a person's notifications ([the module](modules/alexa.md)) |
| Spotify | what plays on a Spotify account's Connect devices | built in | signed in on Spotify's own page (OAuth with PKCE); the player read as each track ends and after a command, as Spotify pushes nothing to other programs ([the module](modules/spotify.md)) |
| Cars | people's cars at Tesla, Volvo, Škoda, BMW and MINI: charge, range, charging, place, locks, doors, windows, climate | built in | through each maker's cloud API with the person's account (OAuth, the device flow, or a key from the maker's app); read on a timer within each maker's limits, a sleeping Tesla never woken to be read; commands where the maker allows them ([the module](modules/cars.md)) |
| Cameras | Reolink cameras and doorbells, ONVIF Profile S and T cameras, any camera by its picture or stream address | built in | found with WS-Discovery; detections pushed through one ONVIF pull point per camera; a camera by its address checked by a connection every 5 minutes; no picture passes the module protocol: a still picture, for a notification, for Chat or for a camera's card, is served on this machine for 10 minutes ([the module](modules/camera.md)) |
| Printers | network printers that speak IPP: their state and each ink's or toner's level; over SNMP, their page count and drum and other units (a Brother's own values) | built in: one protocol, shared by every maker | read every 60 s on an exact timer, as a printer pushes nothing without a subscription to its events ([the module](modules/printer.md)) |
| Commands | programs on the machine HomeSM runs on as commands, sensors read from a program and switches made of programs, defined by an administrator and used only by those given each device | Rust, a process of its own (`commands`): it starts programs, without a shell, as HomeSM's user, within time and output limits; four at once | only an administrator turns it on; no right for the home or a place covers its devices, and a rule runs one only while the person who saved it may ([the module](modules/commands.md)) |
| TP-Link | Kasa and Tapo plugs, switches and dimmers, bulbs and light strips, power strips | built in: a network family with three local protocols (Kasa's legacy one, KLAP, Tapo's secure passthrough) | read every 30 s on an exact timer, as these devices push nothing on the home network; the TP-Link account entered once for the devices that need it ([the module](modules/tplink.md)) |
| Broadlink | Broadlink's RM universal remotes: the infrared and 433/315 MHz radio buttons they learn and send, their temperature and humidity | built in: one maker's local protocol | read every 60 s on an exact timer, as a Broadlink pushes nothing; buttons kept in the hub module's form ([the module](modules/broadlink.md)) |
| Tasmota | plugs, switches, lights, energy meters and sensors running Tasmota | built in: a network family whose devices describe themselves | commands over HTTP; changes pushed over MQTT when a device uses the broker set in the module, otherwise read over HTTP every 30 s, as Tasmota pushes only over MQTT ([the module](modules/tasmota.md)) |
| P1 smart meters | the grid meter through its P1 port: the energy drawn and returned by tariff, the power in all and on each phase with its voltage and current, the tariff in force, a Belgian meter's quarter-hour demand and month's peak, and the gas, water, heat and warm water meters on its M-Bus (an electricity sub-meter and cooling as readings) | built in: one kind of telegram (DSMR 2.2 to 5, Belgium's e-MUCS), read three ways | a USB cable on this machine (115,200 baud 8N1 or 9,600 baud 7E1, through the serial crate the hub module's modem uses), a network bridge that passes the telegrams on over TCP, or HomeWizard's P1 meter over its local API v2 (HTTPS with the meter's own certificate and a token got by pressing its button; v1 for firmware without it); a telegram whose CRC fails is dropped and counted ([the module](modules/p1.md)); ESPHome's P1 readers are read by the ESPHome module the same way ([ESPHome](modules/esphome.md)) |
| Solar and batteries | solar inverters, hybrid inverters, the grid meters beside them and home batteries: power, the totals produced, drawn, returned, charged and discharged, a battery's charge, capacity, state, reserve and mode, an inverter's strings | built in: five makers' local interfaces, every source behind one address read in turn over one connection | SunSpec, Huawei SUN2000 and Sungrow SH over Modbus TCP (a client of its own), Fronius's Solar API over HTTP, a Tesla Powerwall 2's local API over TLS with the gateway's own certificate kept; power every 5 s, totals every minute; each thing a device of the kind that suggests its role, a hybrid inverter one device with a part per stream, strings readings ([the module](modules/solar.md)) |
| Phones | who is home, from the household's phones seen on the home network: the kernel's neighbour table, a probe every 30 s, and ARP broadcasts where it may listen | Rust, a process of its own (`phones`), so only it holds `CAP_NET_RAW`; the core never does | for homes without our apps; less certain than the apps' arrive and leave; Linux only ([the module](modules/phones.md)) |
| UniFi | UniFi Network and UniFi Protect consoles: the clients a person follows as presence and blocked from the network, access points, switches and their PoE ports; cameras, doorbells, Protect's sensors and lights | built in: one console, one local account and one session, two event WebSockets | changes pushed by the console; Protect's still pictures served on this machine for 10 minutes, as the cameras module's ([the module](modules/unifi.md)) |
| FRITZ!Box | the FRITZ!Box over TR-064 (its line, uptime, guest Wi-Fi, hosts as presence, restart) and FRITZ!SmartHome's DECT devices over AHA-HTTP | built in: one box, one account, two interfaces of the same box | neither interface pushes: read on exact timers; the traffic and internet address stay UPnP's router view of the same box ([the module](modules/fritz.md)) |
| Home servers | a Synology NAS, a UPS through Network UPS Tools, AdGuard Home | built in, one module for three small integrations: each a server with an account and an interface of its own, needing nothing but the home network | none pushes: each read on an exact timer, a UPS every 10 s so a power cut reaches rules quickly ([the module](modules/servers.md)) |
| Network tools | whether any address answers, Wake on LAN for any machine, an internet speed test | built in: tools with no account and no service on the other end, needing an unprivileged ICMP socket, a broadcast and, for the speed test, the internet | a ping every 30 s on an exact timer; the speed test never runs by itself over mobile data ([the module](modules/nettools.md)) |
| Dynamic DNS | one name kept pointing at the home's internet address: DuckDNS, Cloudflare, deSEC, No-IP, Dynu, any dyndns2 service, an update address with `{{ip}}` | built in: the kit's HTTPS client, the router asked over NAT-PMP and UPnP IGD for a shared address, the token in `private/` | the address asked of an echo service on one exact timer (5 minutes by default); the provider told only when it changed and every 25 days, never again after a refusal until the person acts ([the module](modules/ddns.md)) |
| EV chargers | wallboxes through an OCPP 1.6J central system (their connectors' states, power and sessions; start, stop, a current limit, out of service, restart) and evcc's loadpoints, vehicles and site (one device: its grid meter, solar meters, home batteries and the home's use) through its local API | built in: chargers on the home network described with one capability, needing no internet | charge points connect to HomeSM and push; evcc pushes on its WebSocket; nothing is polled ([the module](modules/charging.md)) |
| Cloud connectors | brands with no local interface | per brand | need the internet by nature |
| Calendars | the calendars of people's Google, Microsoft (personal), iCloud and CalDAV accounts, synced both ways, and calendars read from a shared link | Rust, a process of its own (`calsync`, `--memory-mib 24`), started while a calendar is linked or being linked and stopped 10 minutes after the last one goes | its store in `private/calsync.db`, in no backup; reads every 15 minutes (5 to 60), every 2 while a person looks; a rule that uses it is marked as needing the internet (A91, A92) |
| Online services | the weather, a solar forecast, the grid's carbon intensity, electricity prices hour by hour, radio stations to play on the home's speakers, a value from a web address of the person's own, a voice from ElevenLabs that says sentences on the home's speakers, MCP servers of the person's own whose tools an AI model may call: services that need no device | built in | need the internet; a rule that uses them is marked so ([online services](modules/online.md)) |
| Messages | messages to people outside the browser: a Telegram chat, a Slack or Teams channel, an Element (Matrix) room, email, a web request, phones through ntfy and Pushover | built in | need the internet; each person chooses the channels their notifications also go to, with buttons where the service has them ([messages](modules/messages.md)) |
| History export | copies readings and statistics to an outside database: InfluxDB 1, 2 and 3 | Rust, a process of its own (`influxdb`), a consumer of the API with a person's token | for detail kept for years and for tools such as Grafana ([An external database](#an-external-database), [the module](modules/influxdb.md)) |


A documented module kit ([writing a module](development/modules.md)) lets
others write modules in any language. How people find and install modules
and other additions is described under [The marketplace](#the-marketplace).

#### Bluetooth heard through ESPHome proxies

An ESPHome device with a Bluetooth proxy passes on the Bluetooth LE
advertisements it hears to a client of its native API. People place such
proxies around the house to reach sensors far from the machine, and on an
SMHUB whose proxy holds the radio (`smhub-broker`, with BlueZ not started)
the SMHUB's own proxy is the only way to hear Bluetooth at all.

The devices heard through proxies belong to the Bluetooth module (A30).
It keeps a session of ESPHome's native API with each proxy itself, with
the ESPHome module's connection code, beside the ESPHome module's own
session for the proxy's entities; an ESPHome device serves several
clients. So:

- **A thermometer is added the same way whichever radio hears it:** in the
  Bluetooth module's "Add a Bluetooth device", which lists what BlueZ and
  every proxy hear.
- **It is one device when several radios hear it.** Its readings are the
  latest any radio heard (a report two radios hear is read once, by its
  counter), its signal the strongest, and it is online while any radio
  hears it.
- **The formats are read in one place,** a library of their own
  (`homesm-ble`) that knows nothing of radios, which any module that
  meets a Bluetooth advertisement can use.

What a proxy can is respected: raw advertisements, a batch in one
message, where it offers them, otherwise each taken apart by the proxy;
active scanning asked for only while it is needed and only of a proxy
that says how it scans, which gets its configured mode back afterwards;
no connection to a device for listening. A device that is moved by
commands over a connection (SwitchBot's Bot, Curtain and Lock) is to be
connected for each command only, through BlueZ or a proxy that offers
active connections, never an SMHUB's own; that is designed, not built
([the module](modules/bluetooth.md#switchbots-bot-curtain-and-lock-the-connection)).

### 7. The host

The program is an ordinary Linux daemon and assumes nothing about the machine.
What differs per host is in one small layer.

| | On a PC, a server or a board | On an SMHUB |
|---|---|---|
| Installed as | a container image, for x86-64 and ARM 64-bit, with HomeSM and its subsystems; an archive on any Linux. Test builds: an archive for Windows, one for macOS, and for Android the app HomeSM Server or an archive. On a Windows PC HomeSM runs for the person who is signed in, with an icon next to the clock and, if they want, from each sign-in on ([on a Windows PC](running.md#on-a-windows-pc)). Designed, not built: an installer on a Windows PC, where HomeSM runs as a Windows service; the HomeSM OS image | a package (`.ipk`), installed from its file, optional |
| Started by | the host's service manager | OpenRC |
| Web address and TLS | its own listener, or behind the user's proxy | its own address on the hub (its own port) |
| Sign-in | its own accounts | its own accounts |
| Updates | HomeSM's own, after an administrator presses Update ([below](#updates-of-homesm-itself)) | the same |
| Backups | its own, stored where the person chooses | the same |
| CPU | x86-64, aarch64, armv7 (32-bit ARM), riscv64; test builds for macOS (Apple silicon and Intel), for Windows (x86-64) and for Android (aarch64, armv7), where a phone or a tablet runs HomeSM | riscv64 |

On an SMHUB HomeSM is an optional package. A hub that does not install it
pays nothing.

**The HomeSM OS** is designed and not built: an installation image for a
Raspberry Pi 4 or 5, or an x86-64 PC. It is written to an SD card, USB stick
or disk, boots, and shows HomeSM in the browser. It is built the way the
SMHUB's own OS is built (Buildroot, as in `sys-builder`): a read-only system,
updates of the whole system to an A/B pair of slots with RAUC, signed and
undone automatically if the new one does not start, a data partition that
updates never touch, and HomeSM as the only application. It carries what
modules need from the machine: BlueZ for Bluetooth, the USB serial drivers of
the common radios, ALSA for audio, NetworkManager for Wi-Fi. Modules reach
hardware directly as processes of the host, never through a container, and
the image runs nothing else: it is an appliance, not an app platform.

**The room on the small board**, read on an SMHUB Essential (OS
1.0.2) on 2026-11-06, one reading:

| | Value |
|---|---|
| RAM | 489 MiB total |
| Available with the base OS, the hub manager, zeesm, an MQTT broker and Tailscale running | 320 MiB |
| A Rust daemon on this board (two measured) | 1.5 and 2.4 MiB of private memory |
| CPU | one core, 1 GHz, RISC-V |
| Storage for programs and data | 5.0 GB free of 5.6 GB |

So the core and its Rust modules fit such a board with a wide margin. On 30
December 2026, on such a board, the core with Zigbee, Z-Wave, Matter, Thread
and the phones module held 48.2 MB of memory (resident) in a simulated home of
54 devices, and 34.5 MB with Zigbee and the phones module alone; with 113
devices the core used 0.23 % of the processor
([measured](targets.md#measured-on-an-smhub)).

HomeSM stands alone on an SMHUB as on any machine: its own address (a port of
the hub), its own sign-in, certificate and remote access. The hub's own
interface links to it. It needs nothing from the hub's manager, and the hub's
software needs nothing from HomeSM.

#### Updates of HomeSM itself

An installed HomeSM tells its administrators when a new version exists, and
installs it when one of them presses Update (A66). It is the same on every
machine.

- **Look.** The core reads the channel file of its channel 24 hours after the
  last look, and when the interface's page of updates is opened, from one
  address over HTTPS. An administrator can turn both off: HomeSM then looks
  only when one of them presses "Look for updates now", or chooses another
  channel. It takes files only from the releases of HomeSM's one
  repository on GitHub; a channel file that names anything else is refused
  whole ([update files](contracts/update-files.md)).
- **Tell.** An administrator sees "Version X is available": what is new, how
  much there is to download and about how many minutes it takes.
- **Update.** Nothing is downloaded or installed until an administrator
  presses Update. HomeSM then downloads the release, checks it against the
  SHA-512 and the length in the channel file, unpacks it into the data
  folder, backs up the home's data, and restarts into it (A78).

The program that was installed is never written. It is what the machine
starts, and at every start it gives way to a newer version in the data
folder. So the archive on Linux, macOS, Windows and in Termux, the container
image and the package on an SMHUB all update in one way. Only the Android app
cannot: Android starts no program from an app's data, so the button downloads
the new app, which Android asks about and installs over the old one, and the
home stays. HomeSM knows which of these it is from one word in a file beside
the program, written by the package or the image (A79).

A version that stores history in a new layout builds `stats.db` and the week's
files again at its first start, before it opens the home
([Inside a history file](#inside-a-history-file)): measured on a PC, quiet and
under load, the typical home takes 5 to 9 s and the stress load 30 to 60 s; an
SMHUB or a Raspberry Pi takes roughly ten times that, a slow SD card longer.

Three channels, `dev`, `beta` and `stable`, each a file: a merge to `main`
reaches `dev` as `1.0.0-dev.1`; a beta (`1.0.0-beta.1`) and a stable release
(`1.0.0`) are made only when somebody asks for one, and `beta` offers the
higher of the newest of both. Every release has a number of its own and is
built once under it, by the same command from its commit
([the numbers](development/ci.md#the-numbers)).

The files of a release are assets of its GitHub Release, and the channel files
are plain files on the branch `updates` of HomeSM's repository, which its
release workflow writes ([making a release](development/release.md)); no
computer of ours takes part. Every file of a release, the SMHUB's package
included, is named with its SHA-512 in the release document. The HomeSM OS
image updates the whole system, as A29 says.

A first install of any kind, and the Android app's new file, are as
trustworthy as their download. Whoever controls HomeSM's repository on GitHub
decides what homes are offered (A65).

Not built: the Windows installer and service, and the code-signing certificate
Windows asks for. What a release holds is in
[releases](development/release.md).

### 8. Hardware

One owner per device: a radio's serial port belongs to one module, the
Bluetooth adapter to BlueZ, the operating system's Bluetooth service, which the
Bluetooth module uses beside other programs. On an SMHUB whose Bluetooth proxy
holds the radio, the owner is the hub's `smhub-broker`, and the Bluetooth
module hears through it as through any ESPHome Bluetooth proxy. A radio may be
built into the machine, on a USB port, or a coordinator reached over the
network.

## The home model

```mermaid
flowchart LR
  home["Home"] --> floor["Floors"] --> room["Rooms"]
  room --> device["Devices"]
  device --> part["Parts (for example two sockets of one strip)"]
  part --> cap["Capabilities"]
  cap --> value["Values: number, state or text, with unit, time, quality"]
  cap --> cmd["Commands: typed, with an outcome"]
  cap --> ev["Events: button pressed"]
  people["People"] --> home
```

- **Homes.** An installation holds one home, or several of one family (a
  house and its garden flat): each a place of type `home` without a parent,
  with its own floors, rooms, devices, documents, screens, lists and
  history. The first run makes the first home, `p_home`; an administrator
  adds another in Settings › Homes. A device is in one home and a place's
  parent in the same home; a rule finds only its home's devices, places,
  routines and scenes. People, their rights and sign-ins and modules are
  the installation's: a person's right for the home covers every home, and
  a right for a home's place covers that home
  ([API](contracts/api.md#homes-of-this-installation)). A network serves
  every home, or the homes chosen for it, as a device belongs to its home:
  one set up in a home serves that home, and a home sees only the networks
  that serve it ([API](contracts/api.md#the-homes-a-network-serves)).
- **A building** is an installation whose use is `building`, chosen on
  purpose (A40): its homes are flats and common areas, a person's rights
  are a membership per home, and the building's administrators hold an
  installation right that opens the common areas and vacant flats and,
  of an occupied flat, only its devices' health and its alarms
  ([API](contracts/api.md#a-building)).
- **A capability** is the unit of meaning: on/off, level, colour, temperature
  measurement, occupancy, lock, cover position, energy meter, thermostat mode,
  and so on. Each defines its values, commands and events with types, units
  and ranges.
- **The catalogue of capabilities** is ours. Where Matter, the industry's
  common standard, defines a cluster or a device type, the catalogue takes its
  meaning and records the Matter identifier, so the Matter bridge and Matter
  devices map without loss. It does not take Matter's files or its encodings:
  the alliance's data-model files may not be published, and Matter stores
  levels as 1–254, colour temperature in mireds and many values in
  hundredths. The catalogue uses plain units (percent, kelvin, °C), and the
  Matter module converts at the edge.
- **The catalogue grows by addition, not by version numbers.** A published
  capability keeps its meaning for good. A change becomes a new capability;
  the old one is marked deprecated, with a date, and keeps working. A maker's
  special feature lives in a namespace of its own (`vendor.<maker>.<name>`)
  and still gets a generic control. (SmartThings numbers its capabilities;
  none of the 188 its own drivers use has moved past version 1.)
- **A value** is never bare text. It is a number, a boolean, one of a fixed
  list, a text or a time; a number has a unit; every value has the time it
  was observed and a quality: fresh, stale, unknown, unavailable.
- **A command** returns an operation that ends as confirmed by the device,
  sent, failed or unknown. "The lamp did not answer" is something a rule can
  react to.
- **A kind** (lamp, plug, thermostat, blind, lock, door sensor, leak sensor,
  …) is **declared** for every device and part: by its module, from what the
  device says about itself (a Matter device type, a model in a device
  description), or by the user. Capabilities only suggest a kind and never
  decide it, because devices that do different jobs often have the same
  capabilities: a lamp and a plug are both on/off; a leak sensor and a door
  sensor are both one true-or-false value. The kind decides how a device is
  shown, grouped and named in speech, and whether a command needs a
  confirmation (locks, alarms, garage doors).
- **Places and people:** a home, floors, rooms, and zones outside the home;
  people with the phones, tags, trackers and cars that locate them; and the
  home's zones for people on the map, circles with a name such as Work or
  School that a person comes into and leaves (A56, the UI's "places"). A person may sign in or
  not; each lives here or visits, and HomeSM follows whether they are home,
  asleep or away, from the hand and from their phones and tags, and works
  out the household from the people who live here (A39,
  [API](contracts/api.md#people-and-presence)).
- **Virtual devices:** a toggle, a number, a text, a choice, a date or a
  time of day (rules can start at it), a button on the screen (rules start
  from its press), a timer, a counter, a weekly schedule, whether today is a
  workday by the country's public holidays and the home's own days
  ([API](contracts/api.md#workdays-and-holidays)), a person's wake-up alarm
  that follows their calendar ([API](contracts/api.md#a-wake-up-alarm)),
  a load that draws its power all the time, for something HomeSM cannot
  see ([Energy](#energy)), the home's surplus manager, which switches loads
  in their order on the power the home has to spare, with a daily run time
  by a set hour ([API](contracts/api.md#the-surplus-manager)).
  They are devices like any other.
- **Groups:** several devices' parts of one kind (lamps, plugs and switches,
  blinds, fans) shown and commanded as one device. A group is on when any
  member is on, its level is the members' average, and a command to it goes
  to every member on the one command path, with the rights of whoever sent
  it. A group holds no group, and is not of its members' kind, so "every
  lamp in the Hall" does not command a lamp twice.
- **Derived values** are formulas over other values, recalculated when an
  input changes: a sum, an average, a threshold, a rate of change, energy from
  power, time spent in a state and a statistic of readings over a stretch of
  time ([API](contracts/api.md#helpers-over-a-stretch-of-time)), a meter per
  day or per tariff, or a formula
  of one's own, written in the rules' typed expressions and checked the same
  way ([rules.md, "A helper's formula"](contracts/rules.md#a-helpers-formula)).
  A formula reads values and counts of parts only, so it is worked out again
  when one of them changes and never polls. One concept covers what other
  systems need a dozen helper types for.
- **Calendars**: one stream of time items over the calendars kept in
  HomeSM, those synced with people's accounts or read from a link, and the
  holiday layers, read at each person's level (A90, A94). Each calendar is a
  device whose values and events (an event starts, ends, comes soon, reminds;
  is added, changed or removed) the core works out alike from one index, so
  rules start from them alike; HomeSM's own are served to phones over CalDAV
  (A93) ([API](contracts/api.md#calendars)).
- **Lists** of the home's own, of three kinds: shopping, things to do and
  the household's chores, one of each kind the default, the list meant
  when none is named (A55). An item has a text,
  a done mark, an optional due date or time, who added it and who ticked it
  off, its place in the list's order, and who it is for (anyone, one
  person, or several: on a to-do list or a list of chores each ticks their
  own share); to-do lists and chores add how it repeats in place,
  Important, an icon, a part of the day and a note kept on disk. Adding a text the list has ticked
  off or remembers brings that back rather than a second item. Ticked items
  fold away into what the list remembers after a week, and a tick, a
  removal and "Remove what is done" can be undone for 30 s. A shopping
  list's items have a quantity and are grouped by the list's own sections,
  which the household's earlier choices fill; "I'm going shopping" tells
  whom the shopper chooses and sends to the shopper alone what others add
  while they shop. With "More options" (A52), a person adds what everyone
  then sees: an item's steps, tags, "show it N days before it is due",
  stars for a chore, people taking turns at it, a price and a photo; a
  list's stores with their order of its sections, saved views, rewards for
  stars that someone who may configure it gives, and templates to fill a
  list from. Each list is a
  device, so it has a room and rights, shows as a tile, and rules add items,
  tick them off, remove them and hear when one is added, ticked off,
  removed or falls due, when someone goes shopping and comes back, and
  reminds the people an item concerns when it falls due. Lists has its
  place in the main menu: Today and Mine across every list, the lists the
  person sees by kind, with how many items are to do and due, and each list
  on a page of its own; the home screen has a Today card and a card of
  chores by person. The local MCP server reads a list with its tool
  `read_list`, and chats add with `/buy milk 2 l` and read with `/list`, the
  default list meant when none is named and named in every answer; a list
  is written out and brought in as plain text (shopping) or as iCalendar's
  to-dos (to-do lists and chores), never adding a text twice.
- **This machine:** the machine HomeSM runs on is a device the core reads
  itself, once a minute: processor, memory, free space of the data folder,
  temperatures, running time, and HomeSM's own memory.
- **Networks:** a device is reached over a network a radio makes (a
  Zigbee network, Bluetooth heard through the machine's adapter and
  ESPHome proxies, a Z-Wave, Thread or Matter network), over the home's own
  network (Wi-Fi or cable), or through an account or a service on the
  internet. A module reports its networks with what each runs on, its
  channel, whether devices join through a pairing window and which of its
  set-up conversations change it, and every device names the network it is
  on ([module protocol](contracts/module-protocol.md#networks)). A module
  also says how its devices connect and the brands people look for, so a
  person chooses "Zigbee" or "Shelly", never a module. **A network belongs
  to the home**, not to a room; **its radios may be placed**: a person puts
  each radio a network reports in a room ("SMHUB radio 1 · Living room"),
  and the core keeps that by module, network and radio, as it keeps a
  device's place. A radio's room stays while the radio or its network is
  away and goes when they are gone for good
  ([API](contracts/api.md#resources)).
- **Everything has a stable id.** Names are labels. Renaming a lamp or a room
  never breaks a rule or a page.
- **A device outlives its hardware** (A35). A device's id names the device in
  the home; its hardware is what its module says, linked by the core: the
  module and the device's id there, with its identifiers (a Zigbee address,
  a MAC address, a serial number). When a relay breaks, the person pairs a
  new one and puts it in the old one's place: the old id is linked to the
  new hardware, the new device's parts take the old part ids, and every rule,
  scene, card, right, helper and value keeps naming what it named, history
  and statistics included. Before, the core lists every use of the old
  device and whether the new one covers it; afterwards, a mark on its
  history says when, and the change is undone like any other
  ([API](contracts/api.md#replacing-a-device)). A device that came with a
  home from another installation or a backup, its hardware not here, waits
  for it under its id: rules keep naming it, and it is linked when the same
  hardware joins on its module or a new one is put in its place
  ([API](contracts/api.md#a-device-that-waits-for-its-hardware)).
- **Units** come from one table with conversions. Storage uses one unit per
  kind of quantity; the screen uses the person's preference.
- **Energy has a direction and a medium.** `energy_meter` counts the
  electricity into a part (`imported`) and out of it (`exported`) apart, and
  power is positive into the part, so a grid meter, a solar inverter, a home
  battery and a charger are described alike, a home battery's store with
  `energy_storage` beside them; what the home used is counted from
  `imported`, a home battery's aside (its charge is energy moved within
  the home), and a charger's energy charged ([Energy](#energy)). Gas,
  water and heat have a capability each (`gas_meter`, `water_meter`,
  `heat_meter`), so heat is never added to electricity and a medium is never
  only a word in a label ([capabilities](contracts/capabilities.md#energy-gas-water-and-heat)).

### Chat

Chat is a conversation between the people of a home, kept in HomeSM, in
which the home itself takes part: automations write into it, and what people
say to the home can start automations
([API](contracts/api.md#chat-kept-in-homesm); its trigger and step in
[rules.md, "Chat"](contracts/rules.md#chat)). It is part of the core
with no process of its own, as lists and calendars are; it is not a module
(A95). Nothing of it is paid and nothing in it asks about a licence: at home
it is whole and free, and from away it works wherever the home is
reachable, through Remote Link or a VPN.

- **Off until it is turned on.** Chat is off in every home until an
  administrator of that home turns it on in Settings › Chat. In a building
  each flat decides for itself; it cannot be turned on in a vacant flat or
  in the common areas, and a move-in starts with chat off and no chat file.
  A home that never turned it on has no chat file, no row in any file, no
  task, no timer and no topic: the ready-made groups' chat rights are what
  the core assumes while nothing is written. Turning it on asks nothing: it
  makes the home's chat file, Family, and one first message by the home,
  which alerts nobody and says that the home hears only @Home, that messages
  stay on the hub, that whoever holds the hub or its backups can read them,
  and that administrators cannot open conversations they are not in.
  Turning it off stops all of it and keeps the file, closed. Erasing the
  home's chat does not change the switch: with chat on the home starts anew
  at once, with a new file of a new epoch, Family and its first line; with
  chat off nothing is left. While chat is
  off its routes answer `409 chat_off`, except the home's settings, the
  names of the asker's conversations, saving them, erasing one's own
  messages, a person's own chat settings, erasing the home's chat and what
  removing a person does to their messages; the file is opened only for
  those, and by chat's one timer, which still runs the night's expiry and a
  coming erase until the file is empty or erased. Each step is judged on the
  writer, in the order of the step that turns chat off: one a route or the
  queue let in a moment before that reaches the writer after it is answered
  `chat_off` and writes nothing. A change of people,
  groups or rights made meanwhile is applied to the conversations when the
  file is next opened, before anything is served. Rules that use chat show
  the problem `chat_off` and are not changed. A message that waited to be
  sent is refused and stays "not sent". Turning chat on or off and the
  home's keeping times are changes of the home, kept in the record of
  changes and undone like any; undoing a turn-on turns chat off and keeps
  the file. A conversation's members and settings are not configuration:
  their history is the conversation's own lines.
- **Conversations.** A conversation belongs to exactly one home, in a
  household with several homes too, and is served on that home's
  connection only. Its kind is `home`, `direct` or `group`, an open set: an
  unknown kind is listed by its name and an older client does not open it.
  **Family** (`home`) is one per home: the home, everyone who lives here
  now (`residents`, as presence counts them) and the people and groups an
  administrator adds; someone who starts to live here joins from that day;
  an administrator may take a person out, and that holds when their role
  changes again; nobody leaves it, they mute it; the home's administrators
  who are members run it. **A direct conversation** is one for each pair, found again when
  either starts it; nobody runs it, and it never gains a third member (that
  is a new group). **A group conversation** has chosen people and groups of
  people, and the home if someone adds it, and a name of up to 40
  characters, else its members' first names; whoever made it runs it, and
  after them the person who has been a member longest, in their own name
  or through a group. Who runs a conversation
  (`admin`) names it, adds and takes out members and changes its settings;
  that is not the home's administrator.
- **Members.** A member is a person, a group of people (one member, its
  people worked out from the home's groups as rights are), `residents` or
  the home; members counted are the people in it, the home not counted. A
  new member reads from when they joined; whoever adds them by hand may
  show earlier messages, and the conversation then says so. Joining,
  leaving and being taken out (by hand, through a group, by losing a
  sign-in) are lines of the conversation ("Bob joined"); members who may
  see the group read "Bob joined through Guests". Whoever is out gets that
  as the last thing on the conversation's topic, and their client drops its
  copy, what waited to be sent there and its notifications for it. A person
  removed from the home is out of every conversation at once; their
  messages stay under their name, marked "no longer here", unless erased. A
  person without a sign-in has no chat.
- **Who may talk to whom** is part of a person's and a group's rights,
  `Rights.chat`, an object of two parts: `Rights.chat.level`, which is
  `full` (start conversations and be added to them), `invited` (take part
  where someone added them; start only a direct conversation with an
  administrator of the home) or `none`; and `Rights.chat.with`, the groups
  whose people they may be in a conversation with, a limit that any of
  their groups or their own rights may set. On a ready-made group,
  `Rights.chat` left out means the core's default for that group, and an
  empty object means that the group sets nothing. It is checked for every
  member: a conversation is never made or widened into one that holds two
  people who may not talk to each other, not by hand, not through a group,
  not by someone starting to live here, and a narrowing of rights takes out
  at once the one whom the other's list does not name. Everyone who has
  chat may start a direct conversation with an administrator of the home.
  One function decides every chat action ([Security](#security)).
- **The home as a member.** The home is in Family from the start, in a
  group only when who runs it adds it, and never in a direct conversation.
  It is shown as "Home" with the home's picture and mentioned as @Home. It
  hears only what is said to it, a message that mentions @Home or replies
  to one of its messages, unless who runs the conversation sets it to hear
  everything written there; the conversation's top always says which, a
  change writes a line into it, and the writing field shows the home's face
  before a message said to it is sent (A97). What the home hears can start
  a rule's trigger `message`; a rule writes as the home with the step
  `send_message`, with up to 3 buttons, a camera's still, and a wait of at
  most 7 days for an answer. The home's own messages start nothing, and a
  chain of runs stops after 8. A run that a message started has its writer
  as its person, and a person's words stay where they were written (A98).
  Under a message said to the home, everyone sees what became of it:
  "Done", "Home has nothing for this", "Not allowed" or "Came too late".
- **Messages.** Plain text of 1 to 4,000 characters, line breaks kept, as
  a list of typed parts: words, mentions stored by id (chosen after `@`,
  never found in text), values from automations shown in each reader's
  language and units, and links (`http` and `https` only, never fetched);
  no markup language. A part's kind is an open set, and each part has words
  to show where it cannot be drawn. A message may reply to one message of
  its conversation, carry one picture, gather reactions (one emoji from a
  person) and be pinned (5 in a conversation). Its writer edits it and
  removes it at any time, and an edit shows "edited"; who runs Family or a
  group removes any person's message in it. A removed message leaves a mark
  in its place ("Amy removed a message") with no words, no picture and no
  reactions, and its picture's file is deleted at once. A message by the
  home is removed for everyone only by an administrator of the home who is
  a member, or by the person whose words it holds; any member hides it for
  themselves. Only the home's messages have buttons. The few words the core
  itself writes in chat, where no page draws them (a part's `alt`, an
  alert, a saved file, its own notices), it says in the reader's language,
  as the interface names them: the home (@Home), everyone, a group the
  reader may not see, the ready-made groups nobody renamed (Hosts, Young
  ones, Inner circle, Guests), Family, the line for a picture and for a
  camera's still the reader may not see, what an outside channel is told
  and its notices to the members and the administrators.
- **Order and catching up.** Every conversation has one counter, `seq`, and
  every change in it takes the next number in the step that stores it: a
  message written, edited, removed, reacted to, answered, pinned or
  unpinned; a member joining or leaving; a setting changed. The core gives
  the order, never a phone's clock, and nothing that matters hangs on the
  hub's clock being right. A client that was away asks for what changed
  after its last number and is answered with the present state of every
  message changed since and the conversation's header whole; no log of
  changes is kept, so asking twice changes nothing. Live changes come in
  order and without holes; a client that sees one missing asks again from
  its last. One event goes on the core's bus for each change, of at most
  2 KiB, with its frames made once on the writer for each form its readers
  share: readers whom their rights and their words show the change alike
  get one frame, whatever their number of screens, and every connection
  sends that one text, never a copy of its own. A larger one goes there as
  its number and size, and its frames, made in the same way, wait beside the
  bus in the queue of each connection that holds the conversation until the
  number reaches it, so no connection reads the disk for a change it was
  told; one whose queue dropped the frame reads the change from the disk,
  as a client that missed a number is answered. A chat file has an id of
  its own, its epoch, made new when it
  is made and when it is restored, and what the keeping time took away is
  always the oldest places up to one (`expired_before`); a client whose
  number cannot be served from that is told to load again, never left with
  a silent gap. Every message a client sends carries a random key of 128
  bits, so a retry stores nothing twice; a page that loses its connection
  keeps what its person writes and sends it in order when the home answers
  again. What a stored message still needs (starting automations,
  alerting) is stored with it, and done at the next start for messages
  stored less than 10 minutes before the core stopped.
- **Writing marks, read marks and counts.** "Amy is writing…" and how far a
  person has read go only to the connections that hold the conversation,
  through a short queue of their own, never through the core's event bus;
  a writing mark is never stored, pushed or given to an automation. A
  person's read mark only moves forward; it reaches their other devices at
  once and is written at the core's minute, every mark that waits in one
  step, so a mark lost in a power cut is at most a minute old. A person's
  counts (unread, mentions, their last message) are worked out from the
  file when first needed after the file opened, kept with the open file
  while one of their connections holds the overview or the badge, and
  moved by each change: a new message is never counted again from the
  file.
  "Seen" faces show in conversations of at most 20 members, and a person
  who turns off showing what they write and read sees it of nobody. No
  receipt is kept per message and reader.
- **Alerts.** A chat message is never a notification: a person's message,
  a mention or a reply is never written to the notification inbox, so
  talk never pushes an alarm out of it. Each person sets for each
  conversation: alert for everything, only for mentions and replies to
  them, or nothing (mute, for an hour, until tomorrow morning or until
  turned back on). From the start: everything in direct conversations and
  groups; in Family everything when it has up to 6 members when the person
  joins, else mentions; a start value stays the person's as the
  conversation grows. A muted conversation alerts nobody, whatever the
  message; what must reach a person whatever they muted is a notification.
  During quiet hours chat alerts arrive silently, as notifications do. At
  home an alert reaches the person's open pages and the phone app's
  connection as a message of its own (`chat_alert`). In a building, where
  the number of open connections is limited, someone without one gets no
  alert at home; their counts wait for their next connection. The core's
  own notices about chat (a coming erase, the disk running short) are
  notifications that name no message and hold no words. A person may also have
  mentions and direct messages told to one of their outside channels,
  without the words ([messages](modules/messages.md#told-from-chat)), while
  no connection of theirs could show them: an event connection the core has
  heard nothing from for 120 s is pinged, and one that answers nothing 30 s
  after is closed and counts as none.
  Before every alert that leaves the home the core checks that the person
  may use HomeSM now.
- **Home, the first row.** With chat on, a person who has chat sees their
  notifications in Chat as its first row, Home: a page drawn as a
  conversation, each notification a message by the home with its title,
  words, buttons and its answer; Notifications then leaves that person's menu
  and their phone's bar. Notifications keep their own store, routes, live
  message and rules (how long they are kept, importance, quiet hours, the
  channels a person chose, buttons, answers and an automation's wait);
  nothing of them is written to the chat file, and chat's limits, keeping
  times, mute, erasing, a full disk's refusal and rights never touch them
  (A100). The row is always first; it cannot be muted, left or removed,
  nobody else is in it, and its alerts follow a notification's importance.
  A notification with buttons not yet answered stays on top until it is
  answered, dismissed or its automation stopped waiting, and the row and
  Chat's badge count those. Notifications from one automation with the
  same words, one after another, are drawn as one with how many and the
  last time. The row has no writing field: the home answers nothing typed
  there, and a field would promise that it does. It stores, holds and sends
  nothing more. With chat off, and for a person whose chat is `none`, the
  Notifications page is as it is.
- **On the wall.** The home-screen card Chat shows one conversation, only
  to its members, and never the row Home. A wall panel shows it with the
  session of the person signed in on that browser, who must be a member,
  and only on a panel the hub knows that has a PIN. There it offers only
  reading, writing, and changing or removing what was written at that panel
  in the last 5 minutes; it shows nothing else of that person's chat and
  moves none of their marks. What is written there asks who is writing and
  is stored as written at the panel (`via`) on that person's sign-in; the
  name chosen is a label, not a proof, so such a message gives nobody's
  rights, answers no button and starts no automation.

Chat holds to these rules, and every part of it is checked against them:

1. **Off costs nothing:** no task, no topic, no open file; and no file, row
   or timer at all in a home that never turned it on. A home that turned it
   off again keeps its file, and one timer for the night's expiry of what it
   keeps.
2. **The disk holds the messages.** No message's text is held in memory,
   except the words a run in progress works with. What is held: a
   conversation's members, settings, marks and counters while its home's
   file is open, and a person's counts while that file is open and one of
   their connections holds them.
3. **A conversation is its members' and nobody else's.** No administrator,
   operator or assistant reads, through HomeSM, a conversation they are not
   in.
4. **The home hears only what is said to it**, unless a conversation's
   members are shown otherwise.
5. **Words stay where they were written.** An automation may not carry a
   person's words elsewhere unless the conversation allows it.
6. **The core gives the order,** never a phone's clock, and nothing that
   matters hangs on the hub's clock being right.
7. **Nothing is lost and nothing doubles:** a retry repeats nothing; a
   client that was away catches up exactly or is told to load again.
8. **One check decides every right.** A person's hours and "home network
   only" hold in chat as everywhere.
9. **Few ideas.** A person learns conversations, @, reply, and that the
   home is one of the members.
10. **Open without a migration:** kinds, authors and origins are open sets
    from the start, so a value added to one changes nothing stored.
11. **Honest words** about what is not protected: whoever holds the hub or
    its backups can read, and an administrator can set a person's password
    (A99).

### Energy

What a home uses and what it costs is worked out by the core and stored
per closed day (A43, [API](contracts/api.md#energy)): per device part,
by each part's role in the home, for a day, a week, a month, a year or a chosen period in the home's time
zone.

Energy is a switch of each home, off until an administrator turns it on,
as a module is (`energy/switch.rs`, [API](contracts/api.md#energy-is-a-switch)):
a row of `energy_home` for each home with it on. Off, nothing of energy
runs for that home: no Energy device is made or kept up to date (one it
has keeps its history, its values unknown, so a rule that reads them
neither fires nor holds), no live state, no rollup or charging sessions,
no budget check, no forecast read, no alert, no weekly line or monthly
letter, no power hunt or power-down hour falling due, no calibration (one
that runs stops, its part put back); every
energy request answers `409 energy_off`. With no home on, none of energy's
tasks runs, not even a sleeping timer: the Energy device's, the live
state's and the forecast's tasks start when a home turns it on and end
when the last one turns it off, and the rollup, the budget check and the
shared timer's digest, hunt and power-down hour leave out the homes with it
off. The readings and their history are kept as always, so nothing is lost:
turned on again, the rollup makes the closed days missing since from the
hourly rows, by the path that makes a day again, and every answer is the
one it would have been, but for what only the 5-minute rows hold, which a
day closed more than 10 days before is made no longer has. The upgrade to
`home.db`'s format 12 leaves a mark, and the first load after it turns
energy on for each home that had energy data or a device in an energy role
(a part that counts energy, a price, a solar forecast), once.

Once every hour of a local day is written, the day is closed, and the
core stores its document for each home in `stats.db` (`energy_day`,
keyed by the day, then the home), beside the hourly rows it is made
from, with its format: each part's measured and estimated energy, cost,
the hours it counted in and statistics flags (each flag with the hours of
the day that hold it, so an hour flagged in several parts counts once),
the grid and home parts' own counts among them, the
home's figures hour by hour by its roles (drawn and returned, netted as
`GET /energy` nets them; produced, charged, discharged and home use;
their energy's cost, the credit and the price), the hours priced at a
fallback or not at all, the energy drawn by quarter hour, netted alike,
the grid's low-carbon share, the battery's mix at the
day's end, the day's standing charges (import and export), its peak hour
and quarter hour and
its lowest 5-minute power, with room for the flows, gas and water, the
morning's forecast and the quarter-hour energies; the home's 5-minute profile
per stream, in a table of its own (`energy_profile`), kept for ever; and
the day's summary (`energy_sum`, written with the document from the
document as it reads back): exactly what a period reads of a closed day,
each part's figures and flags keyed by its value id (no device, part or
role name but for a part with no value of its own), the home's figures
summed over the day, the hours priced at a fallback or not at all, the
low-carbon sums, the balance's figures with each part's, the shared
solar's sums, and in columns of their own what the capacity fee reads of
the day (its highest hour and quarter hour drawn, and the quarter hour its
document names its peak). Each closed local month has its summary too
(`energy_month`, written by the rollup when the month's last day is made,
from its days' summaries): what a period sums of those days, summed day
by day, keyed alike, with each day's masks and flags beside the parts
(an hour is counted once over the parts a person sees, day by day), and
in columns what the capacity fee reads of the month (its three highest
days' highest hours, its highest quarter hour, its highest peak quarter
hour). It is never older than its days: a day of the month made, a mark
to make days again from a day in it (a redo, a tariff, an estimate), a
time zone changed and a move-out take it away in the same call, and a
reader takes no month that holds a day at or after the mark; a month with
a day missing, of another format, without a summary or with a part
replaced in it has none, and is summed from its days. A period longer
than two days reads its closed days' summaries alone, through a read-only
connection off the database thread, one at a time, never every part's
hourly rows, never a document and never a profile, and keeps each day by
the places of its parts with no name; a period asked by month reads its
whole closed months' summaries instead of their days (a month in which a
part's replacement takes effect is read by its days, whose tree
changes), and its loose days (the running month, a cut start or end) from
theirs; by day it reads days, one point each. Every sum of a period is
added in one order, a month's days first and then the months (the hours
of the rows within their month), so a year from month summaries is the
year from its day summaries to the last bit. The capacity fee takes the
days and months that walk read, and the eleven months before a period
from the month summaries' columns, or the days' where a month has none;
what needs a whole document reads it (a day made again, a day cut at a
moment). So a year opens fast on the smallest hub: for 30 meters priced
by quarter hour, the year as the page asks it (by month) holds 0.7 MB at
its peak (697,985 B counted by an allocator on a PC; 2.4 MB from its
days, 3.3 MB by day, 40.6 MB from the hourly rows) and takes about 3.3 ms
in a test build on a PC and 226 ms on an SMHUB (RISC-V), the
month 1.8 ms and 138 ms, the running day's closed hours read from memory
(`energy/days/tests.rs`, the bench). A day's power profile, its peaks and what the battery held
outlive the 10 days of 5-minute rows. A day closes once none of its hours
waits in the history (a meter's running hour holds it for up to two hours
from the hour's start, a silent meter no longer), with the batch after
it, and a row written later into a closed day (a gap's share spread
back) makes that day again. A
document keeps each part's figures, and an answer adds those the person
may see. The hourly rows, kept for ever, stay the source: the running
day, a day being redone and a day cut at a moment are read from them,
and `GET /energy/export` reads them a month at a time through the same
connection. The running day's 5-minute rows are read once per hour: what
the rows of each of its closed hours (ended, none of its rows waiting in
the history) fold to is kept in memory per value, for the quarter-hour
prices (a meter's quarter hours' energy, a price or share device's
quarter hours' means) and for the balance (a balance part's 5-minute
steps each way), over the run of hours that reaches the newest closed one
(at most 26 hours, about 24 KB for 30 meters at the day's end), so an
answer reads from `stat_5min` only the hours closed since the last one
and the hour that runs (`energy/closed.rs`). A fold rests on its rows
alone, never on a tariff, a role, an estimate, who asks or the time zone,
which apply to it anew in each answer; a row the history writes into a
held hour (a row written late) takes that hour and those after it away,
and a move-out's deletion its values', so every answer is byte for byte
the one worked out from the rows. A core started anew keeps nothing and
reads the day's rows at its first answer. When what a day rests on changes (its tariff or billing day,
an estimate, the roles, an hour's fix, the time zone, the holiday area a
tariff takes holidays from, a device removed, the home restored from a
backup), its document
and every later one up to the last closed day are made again from those
rows, a month per database call, as the battery's contents carry from
day to day; what came from 5-minute rows is kept from the stored day
once those rows are gone. A home whose days are kept at another format,
or without their summary, has every day made again the same way. Every
answer is the same whether a day comes from its summary or from the
hourly rows (`energy/days.rs`).

- **Periods:** besides those, the electricity billing cycle from the
  home's billing day (a day past a month's end falls on its last day), by
  day or by local calendar month; and beside a period the same answer for
  the one before it or for the same dates a year before, cut while the
  period runs on the same day of the period at the same local clock time,
  so this month so far meets last month to the same day and minute,
  whatever the clocks did between them.
- **Measured:** each hour's sum of a part's energy meter (`energy_meter`),
  each way (`imported` into the part, `exported` out of it), the energy it
  counted in that hour by the rules for totals
  ([Totals](#totals)): a step back is no spike, a reset counts the new
  day, and an hour with no reading holds its share of a gap; and of an EV
  charger's energy charged (`ev_charger`), once for a charger with a meter
  of its own. A part that measures only power is counted by an
  energy-from-power helper, which names it and counts nothing across a
  silence of more than an hour. A helper on a part with a meter of its own
  counts the hours before the meter's first stored hour (found from the
  day `stat_run` names for it, [Inside `stats.db`](#inside-statsdb)), and
  the meter the hours from it, so each hour's energy is counted once: by the hour asked,
  never by what the meter says now, so a meter that starts to report later
  takes nothing from the hours before it. The hour the meter's first row
  falls in counts the meter alone, which loses what the helper counted in
  it before the meter's first reading. Asked for the helper alone, the
  helper counts every hour.
- **What the figures rest on:** the answer counts the hours of the period
  that have each flag, over the parts the figures come from (with the
  home's figures, the parts of its balance), so a page can say "2 hours
  hold energy spread across a gap" beside the totals; `spread` and `gap` mark only a silence
  with a cause ([Totals](#totals)).
- **Estimated:** a part that switches on and off with no meter can be given
  its typical power when on, by a person, who is offered a typical figure
  for its kind (8 W for an LED lamp, 80 W for a television). The core keeps
  how long each such part was on in each hour, and for a part with a level
  its mean level while on, from its state as it changes; the energy is
  that power times the time on, at the light's brightness. What is stored
  is the time on, never the energy, so an estimate set today counts for
  the hours kept before it, and a corrected one corrects them. Estimated
  energy is shown apart from measured energy everywhere ("measured
  12.3 kWh, estimated 2.1 kWh").
- **Constant power:** an estimate may say that a part draws its power all
  the time, on or off (a router, a NAS), with no switch needed; and a load
  helper is a device of its own for what HomeSM cannot see (a fridge, a
  boiler's pump), with a name, a room and its watts. Both count every hour
  since their device was added, as estimated energy, never as measured.
- **Always on:** what the home draws all the time, worked out when asked
  over the 7 closed days before the day asked: from the home's meter (its
  home part, or its grid parts in a home with no solar, no battery and no
  part waiting for a solar or battery question), the
  median of its days' lowest 5-minute means of power, or, for a meter
  of energy only, of its nights' quietest three hours; otherwise the sum of
  the parts' own figures, measured and estimated apart. It comes with its
  yearly energy and cost at the window's mean price, and the largest parts,
  so the rest the devices do not explain is shown too.
- **Usual:** what the home usually uses by a moment of a day: the median of
  the same weekday in each of the 6 weeks before, each from its midnight to
  the same local clock time (the hour that holds it pro rata, the same clock
  time on a day the clocks change), leaving out a day the home spent at
  least half of that time in Holiday or Away (by the record of the home's
  modes, A48) and a day with no data, on which no part counted for the
  person has an hourly row (a constant estimate never makes a day count);
  known from 2 such days. A period's usual is the sum of its begun days',
  up to 31 of them until the stored days carry it. It is worked out
  when asked from the figures `GET /energy` gives the same person
  (`energy/usual.rs`), so it is theirs, and the stored days speed it up
  without changing it. The days a usual by a clock time rests on are kept
  in memory for each person (`energy/usual_days.rs`): whether each has
  data, and what each of its hours adds to their figures, from the day's
  one answer from the rows (each part's energy and cost and whether it
  counts at the top, the first hour it gave energy out or had a part below
  it, and the home's use and cost by the balance), so the usual of any
  clock time is those hours summed in the answer's order and rounded as
  it rounds, the hour that holds the clock time pro rata: to the byte the
  figures `GET /energy` gives for those spans alone, with no read. A
  person's days go when what they rest on changes: a hash of everything
  the figures take from the model (the parts and how they count, whom
  they are shown and named to, the tariffs and price devices, the
  balance's plan, the time zone, the holidays), a row the history writes
  into a day or the week before it (whose battery levels it reads), the
  rollup making a day (the next one's mix starts from it), a day marked to
  be made again (rows brought in, a fix: read from the rows until it is
  made) and a move-out. A day is kept once closed: ended, none of its
  values' rows waiting in the history, its 5-minute rows read whole or not
  at all (they go after 10 days, and with them its quarter-hour pricing);
  Holiday and Away are read each time. At most 8 people, each the six days
  of the usual last asked, about 24 KB a day for 30 meters. The headline
  (`GET /energy/headline`) sets today so far against it: the energy and
  the energy's cost without the standing charges, "about" within 5 %, on a
  rise the named part most above its own usual (never one that heats,
  cools or makes hot water), and always on as the third figure until the
  sun's share takes its place in a home with solar. For 30 meters priced
  by quarter hour it takes 1.5 ms in a test build on a PC and 114 ms on an
  SMHUB, today read from its rows and the closed hours kept;
  the first of a person's day, which works its six days out, 11 ms and
  935 ms (`energy/days/tests.rs`, the bench).
- **The weekly line and the monthly letter:** each Monday at 08:00 and on
  the 1st at 09:00 home time, for the week or the month before, each
  person's own facts (`GET /energy/digest`, `energy/digest.rs`): money
  beside energy against the period's usual (the sum of its days'), a month
  also against the same month a year before, the days the home was away,
  the two named parts that changed it the most, always on at the period's
  end and one suggestion, never a comparison with other homes or between
  people. The line goes to the person's notifications only (Chat's Home
  row, A100), the letter to their outside channels too, in their language;
  both are on for everyone who lives in the home but Young ones, and each
  person's own switch. One task on the shared timer
  (`commands::deadlines`) works them out person by person, each distinct
  day's figures once a person: a month's letter is at most 68 computations
  of `GET /energy` (the 66 closed days its days' usuals rest on, the 6 weeks
  before the month and its first 24 days, then the month and the month a
  year before), a week's line 43 (its 42 days before, then the week).
  `state.db` keeps the
  last week and month sent for each home, so a start the same day sends
  what the hub missed, a later day skips it, and none goes twice.
- **Priced** hour by hour by the home's electricity tariff in force in
  that hour ([Tariffs](contracts/api.md#tariffs)): the one valid from the
  latest local day on or before the hour's. A fixed price; a time-of-use
  table of weekday and weekend bands on quarter hours, an hour taking the
  mean of its four quarter hours in local time, a public holiday of the
  home's holiday area taking the weekend's when the tariff says so; or a
  device's hourly price through a formula, (price × factor + surcharge) ×
  (1 + VAT), at the price it published ahead for an hour it gave none, or,
  for a source that reports its price when it changes, at its price
  before, and at the tariff's fallback price when there is none, which
  the answer counts. A price device in another currency than the home's
  is not used, and the answer says so: the online module converts the
  market's euros into the currency of the person's bill
  ([online](modules/online.md#electricity-prices-energy-charts)). An hour
  whose quarter hours' prices differ (a device's price now moves at each
  quarter hour, a band begins at half past) is priced by its quarter hours
  for a part with a meter while its 5-minute rows are kept: each quarter
  hour's energy, the sum of its three 5-minute rows, at that quarter hour's
  price (the device's mean price now in it through the formula, or the
  band in force), what the rows do not hold at the hour's price. The
  hour's energy stays its hourly row's and only its cost moves; estimates,
  an hour of one price and an hour older than its 5-minute rows are priced
  by the hour, and the answer counts the hours priced by quarter hours
  (`energy/quarters.rs`). The 5-minute rows are read inside the answer's
  one database call, the price device's for the kept hours of the period
  (at most 10 days) and each meter's only for the hours whose quarter
  hours' prices differ, one part at a time, each row folded as it is read:
  a part keeps, per such hour, the cost of its quarter hours and their
  energy, never its rows, so a month of 30 meters priced by quarter hours
  from the hourly rows holds 0.3 MB more than by the hour (261,714 B over
  4.14 MB at the peak, counted by an allocator on a PC); with its closed
  days from their documents, priced so when they closed, the month holds
  0.2 MB (224,517 B). Costs may be below zero at negative
  prices. What the home returns to the grid is
  credited at its export tariff's price (the `electricity_export` medium),
  a negative price giving a negative credit. A part's cost is its energy
  each hour at what the home paid per kWh that hour (the grid's at its
  import price, a battery's at its mix cost, the sun's free; the import
  price in a home with no balance, or with no solar and no battery), so
  the parts, the rest and the batteries' losses add up to what the home's
  use cost, which differs from the cost drawn by the change in the value
  the batteries hold and by their energy returned to the grid.
- **Roles:** each part that counts energy is `grid`, `solar`, `battery`,
  `charger`, `consumer`, `home` (a meter of the home's own use), `gas`,
  `water` or `heat`, and a role may have several parts. Grid, solar,
  battery and charger are asked once, one question per device and role,
  when a part that looks like one comes, by its kind or its capability,
  whatever it measures, and never set silently: until a
  person answers, the part is found, not used, and counted nowhere, since
  a grid meter counted as a consumer would count the home twice. Clearing
  the role of such a part is an answer too: it takes `consumer` and is
  never asked again. Gas, water and heat take their role by themselves,
  and so does the home's first home use meter (kind `home_meter`); a grid
  or home use meter beside the home's own waits, found, not used, for a
  person to give it a role; every other part that counts electricity
  takes `consumer`. A default role is not stored; it follows the part's
  capabilities until a person sets one. A part that measures power only
  may take any electricity role: its power counts live, its energy through
  an energy-from-power helper. The helper and the part it counts are one
  meter, set on the part: the helper has no settings of its own and is
  the one counted. A part that measures power only, with no kind of its
  own, on a device with exactly one other part that counts electricity is
  that meter's phase: no role by default, never asked, counted nowhere,
  its power the meter's phase power. Answers and
  meters replaced are recorded with each part's energy settings and undone
  by the core's own path.
- **The tree:** a part's parent is a part of the same home with the same
  role, or, for a consumer or a charger, a consumer part (a circuit), with
  no cycle and at most 8 levels, so a circuit and its plugs count once.
  Every level's rest is its energy less its children's, and the home's rest,
  "everything else", is home use less the top-level consumers and
  chargers; a rest below zero is shown as it is, with its reason
  (estimates high, timing, a missing source, meters disagree), never
  clamped, so a mis-set role shows. A part below a parent its viewer may
  not see counts as top-level for them, and the parent's own energy is
  inside "everything else".
- **The home's use:** with a grid part, each hour's drawn + produced +
  discharged + from the car − returned − charged; a home part beside it
  is compared with it ("meters disagree"); with a home part alone, that
  meter's count; with neither, the top-level consumers and chargers
  together. Several grid parts (three phases) are netted, each step's net
  energy added over them, by 5-minute step where 5-minute rows exist and
  by hour before, or counted apart, each way on its own, in a home that
  says its meters do not net. The whole-home
  figures go to anyone who may see a grid part; the devices they may not
  see are inside "everything else", without a name.
- **The balance** (`energy/balance.rs`): with a grid part, the home's
  streams step by step, each role by its top-level parts, a step 5 minutes
  where every stream with energy in the hour has 5-minute rows that hold it
  with a reading of its own in each of the hour's steps, and where the steps
  place at least as much as the hour as a whole and bring the home no more
  than its use and the timing threshold, else the hour; the steps are put to
  their hour's figures exactly, and each step's grid is netted by the hour's
  rule. The 5-minute rows are read a day at a time and kept only as each
  hour's steps, and a year's levels and intensities a month at a time.
  Each step is split into flows by fixed rules (returned from the sun
  first, then the battery; charging from the sun first, then the grid; the
  rest to the home), none below zero and those into the home never more
  than its use, what no source covers said apart; the same function splits
  the live topic's watts. The batteries' contents are carried from step to
  step by origin: a step's discharge takes the mix as it stands, then its
  charge adds the sun's energy free and the grid's at the hour's price and
  carbon intensity. The hour as a whole is the one rule `GET /energy` and
  a closed day's home figures use (`balance_hour`). The balance is worked
  out a day at a time and the mix carried from day to day: a closed day's
  document holds its day's balance (`DayDoc.balance`: streams, flows, the
  sun's and the batteries' figures, CO₂, the chargers' energy at what the
  home paid, the mix at its start and end), the next day starts from its
  end, and an answer sums its closed days' documents and works out its
  running days from their rows from the last closed day's mix, so a
  closed day answers as it did while it ran. Without a closed day before
  it, a period starts from what the batteries held at its start, of
  unknown origin, which counts as neither sun nor cost. With a
  capacity, each day's losses leave the mix at the day's end in
  proportion, each side of a swap its own; without, what it holds leaves
  at the bottom of each cycle (the level come down to the week's lowest, or
  the state turned empty), so it never holds more than one. A part replaced
  counts its energy and levels within its span. With a solar or a battery
  part, each consumer's and charger's energy, and the rest's, is priced
  each hour at what the home paid for what reached it (the grid's at the
  hour's import price, the batteries' at their mix's cost, the sun's at
  nothing), beside its share from the sun and its cost at the grid's
  import price; a closed day's document keeps each part's day. A battery
  whose device gives no capacity is offered one from its own history of
  the last 60 days, after its first week with two full cycles (10 % to
  90 % and back): the median energy moved per percent × 100. A day is
  worked out an hour at a time, keeping no hour, and its sums are pure
  functions over plain per-step streams, which the rollup and the answer
  share.

- **Directions:** `invert` swaps a part's `imported` and `exported`, and
  turns its power around, when they are read, never in what is stored. A
  net register is split by each step between readings into a rise
  (imported) and a fall (exported), and the part is labelled so wherever
  it is listed. A meter replaced hands its role, parent and invert to the
  new part, which names it (`replaces`), and the hours before the swap's
  hour are the old part's (`until`).
- **The grid's low-carbon share:** of what the home drew in the period,
  from a device with `grid_mix` (the online module's Electricity Maps
  device gives the fossil-free and the renewable share, its price device
  Energy-Charts' renewable one): each hour's share, its hourly mean,
  weighted by what was drawn in it, and each quarter hour's where both the
  grid part's 5-minute rows and the share's are kept and the share moved
  within the hour, read with the quarter hours' prices in the same call.
  One kind for the period, the one whose hours with a share hold more of
  the energy drawn, fossil-free on a tie; each kind's device the first by
  id of the installation's, any home's, as a share is the grid's like a
  price; the hours with energy drawn and no share counted apart, never as
  0 (`energy/low_carbon.rs`). It is the grid's figure, for someone who may
  see a grid part.
- **Live:** the topic `energy` carries the home's power now, by roles,
  each person getting what they may see. The core keeps one state of it
  for every home with energy on, in memory (`energy/live.rs`): each part's last
  power as stored with when its last reading came, each home battery's
  level, the grid's phases, and each estimated part's power now from its
  estimate and its state, as its hours are counted. It takes readings
  where they reach the model and device changes as the bus carries them,
  and the core's own readers (the home's Energy device) read it in place;
  each person's object is cut from it as they may see. A home's changes go
  out at most once a second: the first after a quiet second at once, later
  ones once at the end of that second with all that came meanwhile, so a
  reading is on the page within a second; a connection whose person's
  object did not change is sent nothing. A role
  part or a measured device that no reading reached for 60 s keeps its
  last value, marked stale, and a timer at the first such moment sends
  that change; an estimate is never stale. Each water and gas part keeps
  its last flow and volume readings and, by the 2-minute rule, its run
  (moments of flow at most 2 minutes apart), never stale. A reading
  stamped before the one held for its part is not taken. A volume's rise
  is a moment of flow (and, for a part with no `flow`, its flow) only over
  a reading at most 2 minutes older and at most 200 L/min, the limit of a
  total in litres ("Totals", Too fast): a meter that reports its volume
  every 5 minutes never runs, and one replaced shows no flow. A part new
  to the topic (after a restart, a device added) starts with no run: its
  first moment of flow starts one. A timer at the next moment the
  top-level parts' figures move by time alone (a water run's next whole
  minute, a water run ending, a gas run ending while its flow is its
  volume's rise, a flow reading turning 2 minutes old) sends that change,
  so water running moves the topic once a minute for each top-level run
  going on (whoever may see only one of those parts gets its minutes
  then); a sub-meter, and a gas run's end otherwise, send nothing by time
  alone. Today's totals are `GET
  /energy`'s own for the home's day, worked out once per home with every
  part and cut for each person: when the topic is first held for the home
  and every 5 minutes while it is held, never otherwise. The grid's
  low-carbon share now is its fossil-free share while that value is
  fresh, else the renewable one, else none, from the model alone
  (`energy/low_carbon.rs`), given with the grid. A reading of any device's
  share of the grid's mix, or a device change, that moves the share now is
  a change of every home with a grid part, sent as every other change; no
  timer is needed, since a share that is no longer fresh comes as a reading
  of its own (its quality).
- **Phases and the main fuse:** the home's main fuse (amps, phases and the
  voltage of a phase) sets its grid parts' limit for the rules for totals,
  1.6 × amps × volts × phases (a gG fuse's conventional fusing current),
  its home parts' that or 43 kW, whichever is higher, and each phase's
  load in the live topic, its current over the fuse's amps. The phases
  are the grid meters' phase parts, or two or three grid parts
  themselves, numbered by one rule ([API](contracts/api.md#energy),
  "Phases and the main fuse").
- **Standing charges:** each day of the period that has begun takes the
  standing charge of the tariff in force that day, per day, or a monthly
  fee over the days of the billing cycle that holds it (the calendar month
  where the home has no billing day), or a yearly fee over that year's
  days, so a whole cycle, and so a bill of it, sums to exactly its fee;
  shown apart from the energy's cost.
- **The capacity fee:** per local calendar month, a fee per kW of its peak
  of energy drawn from the grid: the mean of its three highest hours on
  different days, or its highest quarter hour, from 5-minute rows while
  they are kept and from each closed day's stored hours and quarter hour
  after, drawn as `GET /energy` nets it when the day closed, so a closed
  month's fee never shifts once those rows are pruned. It is spread
  over the calendar month's days, and while the
  month runs the hour running now is projected to its end against what it
  must stay under not to raise the bill, which an alert before a new peak
  reads (`energy/capacity.rs`).
- **Gas and water:** each a medium of its own, never added to electricity:
  its parts' volumes in litres, by the rules for totals and the roles'
  tree (a hot water meter inside the home's water meter); gas's energy
  from the meter's own kWh, else through the calorific value of the gas
  tariff in force that day; each priced by its medium's tariffs with its
  own standing charges, all in the net total; gas's CO₂ at a fixed
  official factor per kWh. A medium's figures are the sum of its
  top-level parts the person may see, with no everything else. Water runs
  while its moments of flow (a flow above 0, a volume that rose) come at
  most 2 minutes apart, and the minutes it has run are what a leak alert
  reads ([API](contracts/api.md#energy), "Gas and water").
- **Heat:** a medium of its own, never added to electricity: its parts'
  heat in Wh by the rules for totals and the roles' tree, priced by the
  heat tariffs per kWh with their standing charges, all in the net total.
  A heat part is paired with the electricity that made its heat, by its
  heat pump's device or by the part's `made_by`, and each day's COP is the
  heat its heat pumps gave over that electricity, the period's over the
  days that had both; the heat a heat pump made costs only its
  electricity ([API](contracts/api.md#energy), "Heat").
- **Charging sessions:** each charging of a car at a charger part, from
  its first moment of charging to the car unplugged (for a charger known by
  its power alone, above 100 W until 30 minutes below it), with its energy
  and, from the home's balance in each step it charged, its sun share,
  what the home paid per kWh and its CO₂. A session's row is written to
  `stats.db` when it starts (`energy_session`, by home, the charger's part
  and the start) and its figures when it ends, so they outlive a restart
  and the 5-minute rows, are made again with the days they fall in, go
  with a flat's statistics and travel in a home's package with its
  history (`energy/sessions.rs`).
- **Solar against the forecast:** the last 2 hours' production over what
  the home's solar forecasts gave for those hours (their hourly parts, or
  their power now through them), once at least 0.5 kWh was forecast, which
  the Energy device's alert reads (`energy/solar_check.rs`).
- **Per room** (`include=rooms`): the parts' figures grouped by their
  device's place and every place around it (`Model::place_chain`), so a
  floor holds its rooms and a room always agrees with its parts; the
  grid and home parts are in no room. A room given to one person (named in
  the own rights of exactly one person who lives in the home, and in no
  group's) names its parts only to that person and to administrators, in
  the answer's `parts` as in its rooms; others see them in every total and
  in a count of the parts not named (`energy/rooms.rs`).
- **Tariffs per home:** each home's, per medium (electricity, its export,
  gas, water, heat), each valid from a local day, with the home's currency
  and billing days, in `home.db` (`tariff`, `tariff_home`) and in memory
  from the start, replaced whole when a person sets them, so `GET /energy`
  reads no row of them. A home without its own uses the first home's, the
  installation's default, as a home's time zone falls back to the
  installation's. Every medium is priced from them: electricity with its
  standing charges and capacity fee, its export as the credit for energy
  returned, gas, water and heat.
- **Shared solar in a building:** the common areas' solar parts and their
  common use, shared among the flats by a key (by use, fixed shares or
  alike among the occupied flats), step by step for the sun, a flat never
  taking more than its meter drew, what they leave going to the common use
  and then the grid; each flat billed its sun and its share of the common
  use at the building's prices. A flat's meter stays its own: inside its
  balance the building's sun is sun and the rest the public grid's. Each
  closed day's shares are kept with the rollup, a flat's following its
  statistics; a flat sees only its own, the building's administrators
  each flat's ([API](contracts/api.md#shared-solar)).
- **Goals and budgets:** each home's budget in money (in the home's
  currency, as its tariffs give it) and goal in energy drawn from the grid
  per billing period (the electricity billing cycle from its tariffs'
  billing day, the calendar month without one), against what the asker's
  own `GET /energy` gives as spent, its net cost as the bill counts it, so
  every right and price carries over with no second sum; the projection
  adds the mean day of the last 7 closed days for each day left, each day
  the bill's day. The budget alert is a nudge
  to those who turn it on for themselves, checked once an hour with the
  hourly purge, never polled (`energy/budget.rs`,
  [API](contracts/api.md#goals-and-budgets)).
- **Correcting an hour:** a person who may configure a meter's device
  marks one written hour wrong, zeroes it, or spreads its energy over the
  hours around it (at most 7 days); the corrected figures are written into
  `stat_hour` itself, flagged `corrected`, and the fix (`energy_fix` in
  `home.db`) keeps each hour as it was, so it is undone exactly and every
  reader (history, the CSV, `GET /energy`, the day documents, made again
  from the first day changed) sees one figure. Only hours the history
  will not write again are fixed (before `History::open_hour`: never the
  running hour, one waiting for the batch, or the hour a total goes on
  from after a start), one fix to an hour, and the history's own write
  of an hour (`WRITE_HOUR`) leaves a corrected row as it is. A fix moves
  no pointer of `stat_run` but `h_first`, when it writes an hour before
  the meter's oldest (`energy/fixes.rs`, [API](contracts/api.md#energy)).
- **Checking a bill:** each home's bills as a person typed them, in
  `home.db` (`energy_bill`), each checked when asked against what the same
  answer as `GET /energy` gives for its days, so the check follows a later
  tariff or an hour's fix and no energy is summed a second way; kept for
  whoever may see the home's whole figures (`energy/bills.rs`,
  [API](contracts/api.md#energy)).
- **The power hunt:** a week's mission per home, started by a parent,
  against the always-on figure as the starter gets it: the team's number
  at the start, cards of the parts of it that switch (never a kind a home
  needs on, a meter, a source or a charger, nor what the mission's keep-on
  list keeps on), never led from a wall panel, the number now
  less the standby of the measured cards switched off, and at its end the
  figure of its own 7 days against it, which a parent may turn into the
  same stars for each child who took part; never a figure of one person
  (`energy/hunt.rs`). One document per home in `home.db`, ended by the
  deadlines' timer at the end of its 7th local day.
- **The home's Energy device:** one device of the core's own per home with
  energy on (module `energy`, kind `home_energy`, made when energy is
  turned on and at start, in the whole home and in no room, never removed,
  only hidden),
  whose values are the home's figures as a whole for rules, tiles and
  history: today's and the month's energy and cost, against usual, always
  on, the meters not heard, the price now and the active alerts. It is
  never counted in energy. Its
  task works them out from `GET /energy`'s and `GET /energy/always-on`'s
  own answers for the home as a whole: the month's closed days once at
  start and at each local midnight, always on once a day, above usual
  every 5 minutes from the headline's usual with its days' figures kept for
  the day (by the cost with a price, by the energy where the home has solar
  panels or a battery, whose sun moves the cost), and today so far, on the minute, only when something changed:
  a reading of what the figures read (a part that counts energy, a part
  with an estimate switched, a price, the grid's mix, a forecast; in a
  building that shares its solar, of any home of it, energy on there or
  not, which touches every home of it with energy on), a device (in both
  homes when it moves; a price device, changed or removed, every home), a
  place, a tariff, a time
  zone, the home's phases or main fuse, an hour's fix, rows brought in, its
  holiday area, a budget, the shared solar's setting or an alert's
  settings; a
  boundary that changes them (each hour and the local midnight where the
  home has a device in an energy role or a price that moves by the hour, a
  tariff that takes over, the 5-minute step of above usual while it has a
  usual and of the budget while it has one, 10:00, a meter turning silent,
  an alert's quiet ending, a value that waits for its 10 s); and every
  minute only while they move by time alone (a part with an estimate that
  counts, a load helper, water running, a capacity hour running, solar
  against its forecast, phases' loads, an alert's condition holding before
  it fires). A home with no device in an energy role does no periodic
  work. The task's sleep is a minute at most while a home has energy on,
  since its moments are the wall clock's and the clock may be set after a
  start; a wake that finds nothing due compares moments and reads nothing,
  and a clock set back past the last work makes the work due at once.
  A value that waits for its 10 s is written at its moment, the rest on
  the minute. A home turned off while its figures are worked out has none
  of them written or alerted: the switch is checked again before its alerts
  and, under the lock that energy turned off takes to make its values
  unknown, before its values are written. The values are those it would
  write if it worked them out every minute (`energy/switch_tests.rs`); a
  value is written on a move of 5 % at most every 10 s. Its figures being the
  home's as a whole, it is seen by an administrator, by someone who may see
  the home's grid or home part, and in a home with neither by someone who may
  see every part its figures count. It stays in its home and in no room, a
  package or a backup of the home brings its own onto it, and a flat's
  move-out starts it anew (`energy/device.rs`,
  [capabilities](contracts/capabilities.md#the-homes-energy-device)).
- **Ready-made alerts** are evaluated by that task each time it works the
  figures out, not stored
  as rules: one answer closing every copy, the household's recipients and
  "That's normal now" are not the rules engine's. Each reads the Energy
  device's values (or a part's own power for a part left on), so "Make it
  a rule" hands the same check to the rule editor as an ordinary rule. A
  table of one line each (left on and meter silent, protective; far above
  usual and price above, nudges); protective
  alerts reach everyone who lives in the home but Young ones and Guests,
  nudges only those who turn them on; settings in `home.db`
  (`energy_alert`), the quiet moments and open groups in `state.db`
  (`energy_alert_state`), the active alerts in memory
  (`energy/alerts.rs`, [API](contracts/api.md#the-energy-device-and-ready-made-alerts)).
- **Tonight's plan:** what the home's rules will run on the devices that
  use energy in the coming hours, and the best window to start the
  washing machine, the dishwasher and the dryer (the sunniest by the solar
  forecast, else the cheapest where the prices vary), built in the core
  from the rules engine's coming runs, worked out and kept as those are,
  with the runs that have begun and not ended, and the forecasts read when
  asked, so that a screen adds nothing up;
  "Not tonight" is the rule's skip. The price of a coming hour comes from
  one function: the home's electricity tariff in force then, as
  `GET /energy` prices an hour, an hour a device tariff's device has not
  published yet not known (`energy/plan.rs`,
  [API](contracts/api.md#tonights-plan)).
- **Calibration by switching:** on a person's request only, never by a
  rule, the core switches a part that can take an estimate off and on three
  times through the command path, with that person as the cause, and reads
  each step on the home's meter of its power (its grid or home parts that
  measure power, named by one function): the mean over 15 s with the part
  on less the mean with it off, the median of three offered as its
  estimate, never set by itself. It refuses when the meter reports too
  seldom, the steps disagree, the step is 2 W or less, or the noise is above
  20 % of the step. It never switches a device the home needs on (the power
  hunt's never-offered kinds, one list, `energy/keep_on.rs`). The part ends
  as it began and is back only when its report is heard, the switch back
  sent again when it is lost or refused, else the job says the part may
  still be in its other state; the core waits for that before the modules
  stop. A change by anyone else ends the job without another switch, and
  jobs live in memory only, so a restart switches nothing
  (`energy/calibrate.rs`, [API](contracts/api.md#calibration-by-switching)).
- **The power-down hour:** an hour (30 to 120 minutes) a parent sets for
  the home, against a baseline of its own: the median of the whole home's
  energy in the same local clock window on the latest 10 days of the same
  type (weekdays, or Saturday and Sunday), days away or with no readings
  left out, read from the 5-minute rows (the hourly ones where those are
  gone) as `GET /energy` counts the home for an administrator; while it
  runs, its energy so far against the baseline pro rata; at its end plus 10
  minutes, the saving with its money at the window's mean price, which the
  setter may turn into the same stars for each child who took part,
  through the power hunt's path. Everyone who lives in the home is told
  when it is set, 10 minutes before and of its result
  (`energy/power_down.rs`, [API](contracts/api.md#the-power-down-hour)). A
  row per hour in `home.db`, kept 13 months; the deadlines' timer fixes
  the baseline, tells and works out the result.

## Automations

A rule is a document with four parts. Shown here as an illustration, not in
its real notation ([rules](contracts/rules.md)):

```text
rule "Hall light at night"
  when   motion in Hall becomes detected
  if     illuminance in Hall < 30 lx  and  the sun is down
  then   turn on Hall lamps at 60 % over 2 s
         wait until motion in Hall is clear for 5 min   (at most 1 h)
         turn off Hall lamps
  mode   restart
```

| Part | What it can be |
|---|---|
| **When** (triggers) | a value changes, crosses a limit, or stays so for a time; an event (a button, a doorbell); a time, a schedule, sunrise or sunset with an offset; a person arrives or leaves; the home's mode changes (Home, Away, Night, Holiday); a webhook; the system starts, a module fails; an expression becomes true |
| **If** (conditions) | an expression |
| **Then** (actions) | a command to a device, or to "every lamp in the Hall"; wait for a time, for an expression, for an event, each with a limit; branch; repeat; run paths of steps side by side, going on when every one, the first or a number of them are done; set a variable; run a routine; apply a scene; notify a person; stop |
| **Mode** | what happens when it triggers while running: ignore, restart, queue, run alongside; each bounded |

Around rules:

- **Routines:** named lists of actions with typed parameters, callable from
  rules, the UI and the API.
- **Scenes:** a remembered set of values for a set of capabilities.
- **Recipes:** rules with typed blanks ("which motion sensor, which lamps, how
  long"), to share and reuse.
- **Lighting without rules:** lights that follow the sun's colour by
  themselves, and a room's lights run from its sensors
  ([below](#lighting-without-rules)).

What makes them better than a list of scripts:

- **Typed expressions,** not a template language. An expression is stored
  as a typed tree inside the rule document, exactly as the editor builds it:
  comparisons, arithmetic, boolean logic, units, durations, times and a fixed
  set of functions, with no loops and no side effects, so its cost is
  bounded. `illuminance(hall) < 30 lx` is checked for types and units when it
  is saved. The text view shows it in a small syntax of our own, defined with
  the rule format. No outside expression engine is used.
- **Checked when saved.** A rule that names a missing device, compares a
  temperature with a text, or sends a command the device does not have is
  refused in the editor, with the place marked.
- **Compiled to subscriptions.** A trigger on a value is an entry in an index;
  a time trigger is one timer; an expression is re-evaluated only when a value
  it reads changes. Nothing scans and nothing polls.
- **Every run explains itself:** what triggered it, which conditions held,
  what each step did and how each command ended. The last runs of every rule
  are kept.
- **Try before trusting:** a dry run against the live home that sends nothing;
  a replay against recorded history that shows when the rule, or a draft of
  it, would have run last week, which conditions held and what it would have
  sent, in an engine of its own that sends nothing
  ([rules.md, "Replay"](contracts/rules.md#replay)).
- **One editor of our own,** built for people who are not technical; see
  [The rule editor](#the-rule-editor).
- **Where it runs, and what it needs, is shown.** Every rule is marked with
  where it runs (this machine) and with anything it depends on beyond
  the home: a cloud connector, an online weather service, a phone. A rule with
  no such dependency is marked as working without the internet, and a
  settings page lists everything that would stop if the internet went down.
- **Hunches suggest rules from habits.** Once a night the core counts
  what people did in the history it keeps (the same command at about the
  same time, a command soon after coming home, a light usually off by a
  time) and offers the surest as rules ready to save, or, for a light
  still on, to turn it off now; no AI and nothing leaves the machine
  ([API, "Hunches"](contracts/api.md#hunches)).
- **AI may draft; a person decides.** A person's own AI assistant turns a
  sentence into a rule, a scene or a routine through the local MCP server,
  which is in testing, so the home runs no AI service of its own. The
  Assistant of HomeSM Remote Link, which would make the same drafts in the UI,
  is designed, not built. The person's assistant reads the rule format and the
  home's names, and the core checks its document like any rule, answering each
  problem in plain words and with its place until the document passes. It is
  stored as a draft: switched off, marked with the assistant and its one line
  on why, run only dry, and used by no document but other drafts, until a
  person approves it in the editor ([MCP, "Drafts"](contracts/mcp.md#drafts)).
  A page of the person's home screen is drafted the same way, and is added by
  them (A106).
  Commands to devices of the protected kinds (locks, alarms, garage doors)
  never come from an AI client without a person's confirmation.
- **A rule may ask an AI model.** The step `ask_ai` sends a question a person
  wrote, with values of the home where the rule puts them, to an AI model that
  is a device like any other: Claude or Gemini with the owner's own key
  through the online services module. A model of HomeSM Remote Link's in its
  place is designed, not built. Nothing else of the home is sent; the answer
  is a text for the steps after it, and every question is bounded and counted,
  as each one costs ([rules.md](contracts/rules.md#then-steps),
  [online services](modules/online.md#claude-an-ai-model)). The question may
  name MCP servers of the person's own, devices like any other, whose tools
  the model may call before it answers, within the rights of the person who
  asks or saved the rule
  ([MCP servers](modules/online.md#mcp-servers-tools-for-an-ai-model)).
- **No code to write.** There is no script language. Someone who wants to
  program writes a module with the module kit, in any language, outside the
  core.

### Lighting without rules

Some lighting a person wants is the same in every home and needs no rule
to write: it is set up on one page and run by the core, with exact timers.

**Adaptive Lighting** ([API](contracts/api.md#adaptive-lighting)): white
lights follow the sun's colour through the day by themselves, warm at
sunrise and in the evening and cooler at midday, and when chosen dimmer
through the evening, in the rooms and on the lights a person turns it on
for. The core works the colour of the day out from the sunrise and sunset
of the home's location, a half sine across the day, and sends it in small
steps at the moments they fall to the lights that are on, each within its
own range: the colour temperature of a white light, the white of it as a
colour for a light that has only colour. A light turned on through HomeSM
is sent the colour first, so it comes on in it; one turned on at its switch
gets it as soon as it reports. When a person, a rule, a scene or a mood
sets a light's colour, or the light's own remote does, the core leaves
that light alone until it is turned off. During quiet hours its colour is
no cooler than warm white and its level no brighter than the quiet level,
as a rule's would be.

**Room Lighting** ([API](contracts/api.md#room-lighting)): per room, which
motion and presence sensors and which lights, the level by time of day,
how long the room is empty before they go off, a light sensor that keeps
them off when the room is bright, and how long a change by hand holds
them, on one screen. The core runs it as a small automation of its own,
with one exact timer per room for the next thing it does: the lights
going off, a hold ending, a period of the day beginning. Each thing it
does is a run that says why (motion in the hall at 20:12, dark at 8 lx,
the evening's 60 %), listed on its screen like a rule's runs; its
commands carry the run as their cause, so a light's history names Room
Lighting and opens the run, and a device's uses list it. The Automations
page lists each room's beside the rules, and the room's page shows it.

### The rule editor

Rules are built in a visual editor of our own, and there is no script
language. The people HomeSM is for are not technical; for them, the editor is
the product.

**What it is like**

- **Sentences, not code.** A rule reads as plain language and is built from
  cards: "When motion in the Hall is detected, if it is dark, turn on the
  Hall lamps at 60 %". Each card is a sentence with blanks.
- **Every blank offers only what fits.** A temperature blank lists only
  temperature sensors and shows the unit; a "turn on" card lists only devices
  that can be turned on, grouped by room. An invalid rule cannot be built, so
  there is nothing to report later.
- **One editor that grows.** The simple level is "when, if, then". The
  advanced level adds waits, repeats, branches and steps side by side, as
  cards inside cards. Comparisons and calculations are built from drop-downs;
  expressions are never typed at these levels.
- **A text view** shows the same rule as text, for people who prefer it.
  Both views edit the same rule document.
- **Phone first.** Cards are added by tapping, not by dragging, and the
  editor works on a small screen.
- **Drafts open here.** A rule, routine or scene drafted by AI is listed
  first on the Automations page, with who drafted it, for whom and why, and
  opens in the editor under a note that says so: the person changes it, tries
  it with a dry run, and approves it (a rule is switched on) or deletes it.
- **Recipes open here too,** with their blanks marked.

**Why our own, not a ready-made block editor**

| | Blockly (Google's block editor, used by ioBroker, openHAB and Domoticz) | Our own editor |
|---|---|---|
| What it produces | program text (JavaScript, Python, Lua), which must then be run | the rule document itself: checked, traced and replayable like every rule |
| What people see | puzzle pieces that look like programming | sentences in plain words |
| Mistakes | possible; found when the program runs | cannot be built |
| Size as the machine sends it | 762 KB: 641 KB library, 72 KB blocks, 50 KB English texts (version 13.4, read from its published files) | loaded only when the editor is opened; every build reports its size |
| On the machine | a script engine to run what it produces | nothing new: the core runs rule documents anyway |

How it is judged with people who have never used a smart-home system is in the
[test set-up](development/test-setup.md#people-judge-the-two-screens).

## Storage

Everything the core stores is in SQLite files in one data folder. There is not
one database but six small kinds, because the data behaves differently: some
is precious and changes rarely, some is a stream that is written all day and
thrown away after ten days, and a home's chat grows with every message and
is a home's own to keep, save or erase. Kept apart, each can be written,
kept, backed up and deleted in the way that suits it.

| File | Holds | Written | Kept | A power cut loses |
|---|---|---|---|---|
| `home.db` | what the home *is*: rooms, people, devices and what they can do, rules, scenes, screens, accounts and rights, installed additions; and a record of every change to these | when someone changes something | for ever; the record of changes for a year | nothing: a change is on flash before it is confirmed |
| `secrets.db` | passwords and keys the core needs for modules and services; each person's second step for signing in (its secret, the hashes of its recovery codes); the calendar app passwords (`calendar_password`: each one's person, login name, device and the SHA-256 of its secret, when it was made and last used) and the calendars' feeds (`calendar_feed`: the SHA-256 of its secret, its level, who made it and when, when it was last read); readable only by the core's user | rarely | for ever | nothing |
| `state.db` | the last known reading of every value, and the newest report and change of one that a reading that came late took back in time; who is home; rule runs in progress and the traces of recent ones; the moments calendar triggers fired in the last 48 hours (`calendar_fired`, written in one transaction for each call of the rules before what its runs do goes out); the runs of rules people left out by hand, until their moment has passed (skips, a format-numbered record of each home in `automation_state`); the lights whose Adaptive Lighting is paused; each room's Room Lighting hold and its last runs; operations waiting for an answer; each home's changes of its mode (`mode_change`: the home, the moment, the mode); the last week and month each home's weekly line and monthly letter went out for (`energy_digest_sent`) | the last known readings in batches, every 2 minutes with history, only what changed; a run that waits or waited for an answer (a notification's, a message's), with the causes of values a person stood behind, at once and through to the disk when it begins to wait, leaves a wait for an answer, a delay or a `wait_for`, and when it ends; a run's trace when it ends; a home's skips at once, through to the disk, when one is made or taken back; a change of a home's mode when it happens; a week or month sent, before its lines go; every other run at an orderly stop | overwritten in place; the mode changes 400 days, deleted by the hourly purge but each home's newest older one, which says the mode at the start of the 400 days | up to the last 2 minutes of "last known", and up to about a minute more that Linux and F2FS had not yet written; devices report again; the traces of the last moments; the runs that never waited for an answer, which do not go on; a run that waited for an answer goes on from the last of those points, so that a step it passed since may run again |
| `history/2026-W45.db`, one file per week | readings of numeric values; changes of on/off-like values; the activity log: commands, events and rule runs with their causes | in batches, every 2 minutes, at once when the buffer fills, and at an orderly stop | 10 days by default; the oldest file is deleted, with its log, by the hourly purge. A file a reader holds open (a CSV being sent) is deleted at once on Linux, where the reader goes on reading it to its end; Windows deletes no open file, so it stays whole with its log, the log says so once, and the next purge after the reader let go of it deletes it | up to the last 2 minutes of a graph and of the activity log, and up to about a minute more that Linux and F2FS had not yet written (`synchronous=NORMAL` on F2FS) |
| `stats.db` | summaries per value for every 5 minutes and every hour, with the readings each counted and its flags; each home's energy document, its summary and 5-minute profile of each closed local day | a period when it ends, with the next batch of history; the periods that run at an orderly stop; a closed day's documents after the batch that wrote its last hour, a calendar month per call of the writer | hourly, the day documents, summaries and profiles for ever; 5-minute 10 days, as long as history, deleted by the hourly purge in batches | the summaries of the last 2 minutes, of up to about a minute more that Linux and F2FS had not yet written, and of the periods that ran; a total's next reading counts what the meter counted since its last stored row |
| `chat/<home>/`, one folder for each home that has chat, with the file `chat.db` and a folder `pictures/` in it | in `chat.db` the home's conversations, their members, settings, pins and read marks, their messages with reactions and answers; in `pictures/` the pictures as files; nothing of notifications | by the one writer, through a call that is waited for and never dropped; messages that wait together are stored together, at most 64 KiB of them in one step | messages 365 days, pictures from people 90 days, pictures from automations 30 days, or the home's own times; the folder is deleted with a flat's move-out; erasing the home's chat leaves nothing of it, and with chat on the home starts anew at once | nothing acknowledged: a message is on the disk before its writer is told; a read mark may be lost |

What is deliberately not in these files:

- **A module's own data** stays in the module's folder: a Zigbee network's
  keys, a Matter fabric, a paired device's interview. The core holds only what
  it needs to show and automate a device, and never a protocol's secrets.
- **Nothing that matters is kept in the browser.**
- **Where people are.** The positions a radar reports, the places of
  trackers, cars and people's own phones, and the zones people are in are
  held in memory, the latest of each: no file holds them (A50, A56).
- **Photos of lists' items** are files of the data folder (`list-photos/`,
  one per item, at most 64 KiB, 200 a home), written whole and read for
  each request: kept out of `home.db` so that it stays small and read at
  start, and in every backup beside it (A55).

### Inside `home.db`

Small (a few megabytes for a typical home), read into memory at start, written
rarely and with full durability.

| Group | Tables | Notes |
|---|---|---|
| The installation | `meta`, `home`, `membership`, `home_grant`, `home_limit`, `invitation`, `device_fixture`, `set_aside`, `move_out`, `home_time` | `meta` holds the format number, the installation's name (its first home's), time zone, location, units, whether it is set up, and its use (`household` when absent, or `building`). `home_time` holds a home's own time zone and location, a row only for a home other than the first that has one, in a household as in a building. In a building, `home` holds each home's kind (`residence` or `common`) and who paused its rules and when, `membership` each person's rights in each home they belong to and since when, and `home_grant` what the common areas share with each flat (a place, a device or its parts; the right; protected kinds; history); `home_limit` holds the devices and values a home may have, a row only where they were set for it; a person's installation right is `person.installation` (format 4). `invitation` holds the invitations waiting to move into a flat, each code as its SHA-256 hash only, with its name and expiry; `device_fixture` the devices that stay with their flat; `set_aside` a flat's documents set aside when its residents moved in, with whether each rule was on; `move_out` the move-out that waits for each flat, with its time, who started it and the devices left to the flat. A household has no rows in any |
| Places and people | `place` (homes, floor, room, zone outside; each with a parent and an order; a home has none), `person`, `person_picture`, `person_wish`, `person_group`, `group_member`, `person_presence`, `household`, `holiday_question`, `zones`, `person_menu`, `menu_everyone`, `menu_person`, `menu_preset`, `menu_given` | a person's own rights are a document on the person: the home, places, devices, protected kinds, the hours they apply, the home network only; a person without a sign-in has no user name or password (format 2); `person.region` is how HomeSM shows things to them (language, unit of temperatures, country, clock, first day of the week), a document of format 1, empty for who chose nothing (format 13); `person_picture` holds a person's picture; what the children of the home call a person is `person.kids_name`, empty for their name, and `person_wish` holds a child's four wishes in the Kids view, by person and slot, each an emoji and a text, none for the usual four (format 10); `person_group` holds the groups of people, each with its home (`p_home` for a household's, the installation's), which ready-made group it is, its name once renamed, its rights document (weekly hours only), its role and the group it sits inside (format 7), and `group_member` who is in which, by home, person and group (format 6); what a person has with their group is worked out when either changes and held in memory, never stored; `person_presence` holds each person's role, tracking, who sees their presence, sources, leave delay, whether their own phone says where they are and whether they show on the map (`position`, format 9), `household` the sensors that confirm the home is empty, a holiday (with the calendar's event it follows, when it came from one) and whether a trusted calendar may set it by itself (`holiday_from_calendars`, format 10), `holiday_question` the questions about the holiday that a calendar's event asked and nobody settled yet (one an event: what it asks, its days, its notifications, when it is asked once more the day before, and whether it was answered No), `zones` each home's zones for people (its own circle's radius and the others, a document with a format number, format 9), and `home_mode` what changes the home's mode by itself (a document with a format number), all by home and person, with the home's place id; `person_menu` holds each person's own menu (the items they hide and their order, for every screen and for each kind of screen given its own, whether it starts folded, and the two choices of how the UI meets them), `menu_everyone` the items each home's menus leave out for everyone (by home), `menu_person` the items its administrators turn on and off for one person (by home and person), `menu_preset` each home's menu presets (a name and what each hides) and `menu_given` the groups and people each is given to, each a document of format 1; none of them is a right, so an older program that has none of them shows everything and gives nobody more |
| Access | `token`, `second_step`, `oauth_client`, `oauth_grant` | tools' tokens and signed-in browsers, as SHA-256 hashes only, each with its rights, last use, expiry, the home it acts in (none for a signed-in browser) and whether its connections from outside agreed a post-quantum key exchange (`pq`: 0 from the first one that did not until it ends, written at once; 1 while every one did, written with the last use; null while it was never used from outside; format 11); whose second step is set and since when (the secret is in `secrets.db`); the assistants that asked to connect from away (`oauth_client`) and the connections people allowed (`oauth_grant`, a row beside the connection's own in `token`), of whose secrets only hashes are kept (A74) |
| Devices | `module`, `network_home`, `device`, `device_icon`, `device_waiting`, `value`, `radio_place`, `device_part_map`, `device_replacement` | `module` holds which modules are on; `network_home` the homes a module's network serves, with no row for a network that serves every home; `device` holds the device's home, the person's name, place, declared kind and part names, and what the module said about the device (identifiers, maker, model, parts and capabilities) as one document, and `device_icon` the icon a person chose for it. `value` is the list of everything that can have a reading; each gets a small number that history and statistics use instead of a name. `radio_place` is the room of a network's radio, by module, network and radio. A device replaced by new hardware has the parts whose module names them otherwise in `device_part_map` (core part to module part), and its last 20 replacements in `device_replacement`, each with what undoing it needs. A device that waits for its hardware has a placeholder for its id within its module (`waiting:<id>`, which no module gives) and since when and why in `device_waiting` |
| Automation | `automation`, `quiet_hours`, `adaptive_lighting`, `room_lighting`, `hunch_answer` | rules, routines, scenes and recipes, each stored as one document with a format number, keyed by home, type and id; each home's quiet hours and its Adaptive Lighting, each a document with a format number; each room's Room Lighting, a document with a format number keyed by the room, which goes with it; what people answered to hunches (not now until when, never, made a rule), by home and habit, at most 500 a home |
| Screens | `screen`, `screen_group`, `panel`, `screen_picture`, `panel_photo`, `card`, `shared_page`, `page_draft` | the home screen of each home and its arrangements by a person, for a group of people and for a wall panel, keyed by home and owner; whose group's arrangement a person follows, where an administrator chose; each wall panel: its name, the screen it starts on, its clock, and its PIN, hashed as a password is; the pictures behind a home's pages and on its picture cards, at most 60 a home, and the photos its wall panels show, at most 50; the cards people made, the file and the document in it, by their items' ids, at most 100; the pages made by others, their documents by their items' ids, at most 100; the pages AI assistants drafted, by home, person and id, each with its assistant and why, at most 10 a person |
| Plans | `floor_plan` | each floor's plan as the page drew it (rooms' shapes, walls, doors and windows, devices' places), keyed by the floor; it goes with its floor ([API](contracts/api.md#a-floors-plan)) |
| Notifications | `notification`, `person_channel`, `channel_command` | what was sent to whom, and how it was answered, kept for 7 days; the channels outside HomeSM each person's notifications go to, in order; the commands people gave their chat channels, each with its person and the routine it runs |
| Changes | `change`, `change_version` | one row per change: when, who, what, its home, and the subject's version before and after it, each a document with a format number; `change_version` keeps the versions' format and size and the change an undo undid. This is what "who changed this?" and "undo" read |
| Lists | `list`, `list_item`, `list_remembered` | each list's kind and whether it is chosen as its kind's default, and its other settings as one document (`more`: its own sections, a trip to the shops; with More options its stores, saved views, rewards, each person's stars, the rewards asked for and its templates, the templates read only when used); the items of every list: text, done, due date or time, when added and ticked off and by whom, its position, when it last changed, and its other fields as one document (`more`, with a note and steps that stay on disk), so that a field added later changes no table; what each list remembers, one row per text in any case (the text, its section and quantity, how many times it was ticked off and when last), at most 2,000 a home. A list itself is a row of `device` |
| Calendars | `calendar_event`, `calendar`, `calendar_settings`, `calendar_tombstone`, `calendar_view`, `calendar_synced`, `calendar_place`, `calendar_href`, `holiday_area` | the events of every calendar kept in HomeSM: title, start and end in its own time zone (`zone`, the home's when empty), a timed event's end in another zone (`end_zone`, a flight's), how it repeats with its holiday-aware option (`repeat_skip`), the occurrences left out (`skipped`) and those changed on their own (`overrides`, a document), notes, place with its point (`place_point`, 5 decimals) and the home's zone it is in, the people it is for, tags, colour, status, busy, private, reminders, attendees and organiser as read, when it was made and changed and by whom (`created_by`), its sequence, the rule that wrote it (`origin`, a cause), the synced calendars it has copies in (`copies`), its icon, star and up to 3 linked lists (`icon`, `star`, `lists`: HomeSM's own, never written to an account, a feed or CalDAV) and the counter of its last change (`change`); notes and overrides are read when asked for, never held in memory. Each calendar, kept in HomeSM or synced, has a row of `calendar`: the minutes before an event that `soon` happens, its owner (empty for the home, or a person with a sign-in), the people it is for (a child's calendar: the child), a synced one's minutes between reads (`every`, empty for 15), colour, levels and grants (documents), mark (`days_off`, `vacation`), whether an administrator trusts it, whether a linked CalDAV calendar is edited, what its owner shares (AI, speakers, the package), since when it is hidden (its owner left), its change counter and the oldest change its tombstones still cover. `calendar_tombstone` keeps the removed events of a calendar kept in HomeSM, by calendar, id and change, written with the removal, 30 days and at most 2,000 a calendar. `calendar_view` holds each person's calendar view in a home (their sets, last view and settings, a document with a format number), `calendar_settings` a home's own calendar settings, one document, and `holiday_area` the areas and kinds of holidays each home shows and whether it shows the schools' holidays, and those a person chose for themselves. `calendar_href` keeps the name a phone's calendar app gave a new event over CalDAV when it is not the event's UID and `.ics`, by calendar and name, until the event and its tombstone are gone. `calendar_place` keeps the places the home's events were given (the Where field's "used before"), by home, calendar and the text told apart without case, accents or dots, with the text, point, zone and when last used: the last 50 a home, never a private event's or a synced calendar's, each only while an event of its calendar that is not private has it; backups restore it, and the home's package brings it with the events that have those places. A synced calendar's events are its module's (`calsync`'s `private/calsync.db`), but for the people they are for, their colour, the point and zone a person found for their place (`place_point`, `place_zone`), icon, star and linked lists, which the core keeps in `calendar_synced` by calendar and event id, with when and by whom they were set. A calendar itself is a row of `device` |
| Energy | `energy_home`, `tariff`, `tariff_home` | the homes with energy on, a row each with since when (format 12; none for a home with it off, so a new home starts off); each home's tariffs, a row per home, medium and day it is valid from (`''` for from the start), each a document with a format number; each home's currency and billing days, a document with a format number. A home with no rows uses the first home's |
| Solar forecasts | `energy_forecast` | the morning's solar forecast of each home's day, a row per home and local day (days since 1970 in the home's time zone): a document with a format number holding each `solar_forecast` device read that morning, from 06:00 until 12:00, with when it was read, the energy expected in each hour it covered (by the hour's start) and its day's total; added within the format, kept for ever (a few hundred bytes a day). A home's package does not carry it, a flat's move-out leaves it with the flat, a restore of one home leaves it as it is, and a home removed takes it with it ([API](contracts/api.md#energy)) |
| Energy fixes | `energy_fix` | each home's hour fixes, a row per home and fix id (`ef_…`), each a document with a format number: the hour, the action, each changed hour's row as it was and as the fix wrote it (figures as exact decimal text, so an undo puts it back to the bit), who and when; at most 500 a home. Added within the format |
| Energy bills | `energy_bill` | each home's bills as typed, a row per home and bill id (`eb_…`), each a document with a format number, its check worked out when asked. Added within the format: `home.db`'s format number stays as it is |
| Energy budgets | `energy_budget`, `energy_budget_alert` | each home's budget and goal per billing period, a document with a format number, a row only while it has one; each person's own budget alert, by home and person, on or off (`active`), with what was sent in the period (its start, when each alert went and since when the projection is back under), kept while it is off so that a passing alerts once and saved before the alert goes, which goes with the person. Both tables are added within the format: `home.db`'s format number stays as it is |
| The weekly line and the monthly letter | `energy_digest` | each person's own switches for the weekly line and the monthly letter, by home and person, a row only once they chose (without one: on for those who live in the home but Young ones); it goes with the person, with a home removed, with a flat's move-out and with a flat that moves away, and a home's package does not carry it. Added within the format |
| Chat | `chat_home`, `chat_person` | each home's chat settings (on or off, its keeping times, a coming erase), a row only once chat was turned on there; a person's own chat settings (the marks they show, how their conversations are drawn, the outside channel for mentions and direct messages), a row only once that person changed one. Both tables are added within the format: `home.db`'s format number stays as it is. `Rights.chat` is part of the rights documents, written only where an administrator changed it. No message, member or mark is in `home.db`: they are in the home's chat file |
| The power hunt | `energy_hunt` | each home's power hunt, the one that runs or the last, one document with a format number keyed by home: its start and end, the team's number, its devices with their standby, the keep-on list, who took part, when it was last shown in chat, its result and the stars it gave; a backup carries it, a home's package does not, and it goes with its home |
| Marketplace | `marketplace_item` | what was installed from the marketplace, one document an item and home (a device description is the installation's and has no home): the item, its version and label, its files' checksums and what it became (A81) |
| Other homes | `multihome`, `home_link` | who turned Multihome on, and since when; each person's links to other homes: the other home's address, name and ids, when it was added and last reached (A36). A link's token is in `secrets.db` |
| Energy alerts | `energy_alert` | each home's ready-made energy alerts, one document with a format number keyed by home: each alert's on or off, its limits and its people, each person's own switch and limits for a nudge, and each `left_on` alert's part; a backup carries it, a home's package does not, and it goes with its home. What must outlast a restart of the alerts that fire (the quiet moments, the open group of notifications of each active alert, those answered "I'll look" while their condition holds) is in `state.db` (`energy_alert_state`, a document per home) |
| The power-down hour | `energy_power_down` | each home's power-down hours, a row per hour keyed by its id with its home and end, the rest a document with a format number: its start and length, who set it, its baseline, whether its reminder went, who took part, its result and the stars it gave; kept 13 months after its end; a backup carries it, a home's package does not, and it goes with its home, with a flat's move-out and with a flat that moves away. Added within the format |

Helpers (switches, choices, texts, dates, groups and values worked out from
others, of the home's own) are devices like any other, of a module named
`helpers` that has no process; their settings are a document with a format
number in `helper`. Lists (module `lists`), calendars (module `calendars`),
the machine HomeSM runs on (module `machine`) and each home's Energy device
(module `energy`, made by the core for every home with energy on) are devices of the same
kind. `state.db` also holds who is
at home: each tracked person's state, what decided it, a pending leave and
the household's with the home's mode (`presence_state`, `household_state`,
by home and person), so a restart moves nobody, each change of a home's
mode for 400 days (`mode_change`, for the energy's usual), each home's hunches of
the last night (`hunches`, a document with a format number), and the last week
and month each home's weekly line and monthly letter went out for
(`energy_digest_sent`, by home and kind), so that none goes twice. The format
of `home.db` is 14. A new file is made at it in one transaction: every table
and index of a file that went through every step, as SQLite keeps them
(`crates/homesm-core/src/db/home.sql`, which a test keeps equal to such a
file's schema). A program upgrades an older file in place when it starts,
one step after another:
from 1 to 2 a person may be without a sign-in, keeping every person and
what names them; from 2 to 3 every device, document, screen, tool's token
and change gets the first home, `p_home`, and the keys of `automation`,
`automation_draft` and `screen` take the home; from 3 to 4 come `home`,
`membership` and `person.installation`, empty; from 4 to 5 come
`person_group` and `group_member`, with nobody in a group, and a person's
rights mean their own besides their group's (an older program, which
would give a person in a group only their own, does not open it); from 5
to 6, `group_member` is keyed by home, person and group, so that a person
may be in several; from 6 to 7, `person_group` gets `parent`, every group
at the top (an older program, which would give the people of an inner
group only its own rights, does not open it); from 7 to 8, `list_item`
gets who added and ticked off each item, its position (in the order the
items were added) and when it last changed, and `list` and
`list_remembered` come, empty: the core gives each list its kind when it
starts, a shopping list when it is named like one, else a to-do list; from 8 to 9,
`person_presence` gets `position` (empty: their own phone says nothing,
and they show on the map) and `zones` comes, empty; from 9 to 10,
`calendar` gets its owner, the people it is for, its interval between
reads, colour, levels, grants, mark, trust, sharing and change counter,
`calendar_event` its zone, place with its point and zone, an end's own
zone, people, tags, colour, status, busy and private flags, reminders,
holiday-aware repeat, changed occurrences, attendees, who made it and
when it was made and changed, sequence, origin, copies, change, icon,
star and lists, and `calendar_tombstone`, `calendar_view`,
`calendar_place` and `calendar_synced` (with a place's point and zone,
icon, star and lists) come, empty: every calendar is the home's at `full`,
every event confirmed, busy, not private and in the home's time zone,
and `household` gets `holiday_from_calendars`, empty (calendars only
suggest a holiday), `person` gets `kids_name`, empty (the Kids view says
everyone's name), and `person_wish` comes, empty (each child has the
usual four wishes); an older program, which would show private events at
every level, does not open it; from 10 to 11, `token` gets `pq`, empty
(never used from outside); from 11 to 12, `energy_home` comes, empty, and a
mark in `meta` (`energy_decide`) by which the next start turns energy on for
each home that had it in use; from 12 to 13, `person` gets `region` in the
place of its `language`, with the first day of the week the person had
chosen in the calendar, in whichever home they chose it last, and a
language only where it is another than the home's (`meta`), which comes from
the first person who has one where a home had not kept its own. The core makes the four ready-made groups of a
home that has no Hosts when it starts, when a home
is added and when a household becomes a building or back. A file that
keeps the electricity price and daily charge in `meta` (`energy`,
`energy_daily`) and has no tariffs gets them, when it is opened, as
electricity tariffs valid from the start, priced as before: a home with a
device that gives the electricity price in that currency (the first by
id, its currency read in `state.db`) a `device` tariff by it, the old
price its fallback; any other home a fixed one; each with the old daily
charge. The first home's are the default, and another home gets its own
where they differ; the two keys go, in one transaction. A value, a
reading and a statistic belong to their device's home; an activity entry carries its home
(`activity.home`; empty in a week written before, which is the first
home's).

### The record of changes

Every change to the home's configuration is a row of `change`: places, devices
(helpers and lists included), devices replaced by new hardware (versions of
the hardware: module, id there, parts), helpers' settings, people's names,
colours, rights and groups, groups of people, menu presets and what menus
leave out for everyone and for one person, people's presence settings, the
household's settings (the sensors that confirm the home is empty, a holiday,
what changes the home's mode by itself), a home's quiet hours, its zones for
people and Adaptive Lighting, its energy (on or off, its settings, tariffs and
budget), its calendars' settings and its holidays, each room's Room Lighting,
the home's settings, chat turned on and off and its keeping times, modules
turned on and off, the rooms of networks' radios, home screens, rules,
routines, scenes and recipes. The writer thread reads the subject from
`home.db` before it writes and again after, and keeps both as small documents
of format 1 (`contracts/schemas/change.schema.json`); a password is never part
of one. Versions are read from `home.db` itself, not from the request, so a
version is exactly what the home had.

- **Undo** puts the version before back by sending the request a person would
  send for it through the core's own API, as the person who asks: the same
  rights, the same checks, the same events to every screen. A subject's latest
  change is the one undone; an undo is a change of its own and can be undone.
  A removed room comes back with its id, and a replaced device its hardware
  before, the new device its own id. A removed device or person, a password
  and the first run are not undone.
- **Limits:** a year of changes and at most 10,000 rows; the versions of the
  newest changes within 4 MiB together, so an older change stays listed but
  can no longer be undone; one version at most 64 KiB. Old rows go by
  deleting them in id order as each change is recorded, and versions by
  clearing the oldest.
- **What it writes,** measured with SQLite 3.54 by the core's test
  `what_a_change_writes`: renaming a room appends 4,152 bytes to
  `home.db`'s write-ahead log without its record and 12,392 with it, so the
  record adds two pages of 4 KiB; saving a rule of 2.5 KB appends 8,272 bytes
  without and 28,872 with it, five pages more. Each page is written once more
  when the log is copied into the file, so the record costs a change 16 to
  41 KB of flash. A home changed 50 times on a busy day writes about 2 MB for
  it; on most days nothing.

### Inside a history file

Three tables, each keyed by time first. A batch's rows then go to the few
pages of the current bucket, rather than to a page of every value, which a
key led by the value would write again at every batch: for the typical
home, history and statistics write about 134 MB a day
([How large](#how-large)). A value's range is still a short read: one seek
per 10 minutes (144 for a day), in the order of the key, so a graph is
never sorted before its limit applies. Nothing needs a second index but a
device's activity:

```sql
-- Readings of numeric values, in one fixed unit per kind of quantity.
CREATE TABLE sample (
  b        INTEGER NOT NULL,      -- t / 600000: the 10 minutes it is in
  value_id INTEGER NOT NULL,      -- the small number from home.db
  t        INTEGER NOT NULL,      -- time, UTC
  v        REAL,                  -- the reading; empty when the value became unknown
  PRIMARY KEY (b, value_id, t)
) WITHOUT ROWID;

-- Changes of values that are one of a few states: on/off, open/closed, a mode.
CREATE TABLE state_change (
  b        INTEGER NOT NULL,      -- t / 600000, as in sample
  value_id INTEGER NOT NULL,
  t        INTEGER NOT NULL,
  state    INTEGER NOT NULL,      -- position in that value's list of states
  activity INTEGER,               -- what caused it, when known
  PRIMARY KEY (b, value_id, t)
) WITHOUT ROWID;

-- What happened: a command, a change, a button press, a rule run, a sign-in, a fault.
CREATE TABLE activity (
  id         INTEGER PRIMARY KEY, -- in order of time: milliseconds * 1000 + a sequence
  t          INTEGER NOT NULL,
  what       TEXT NOT NULL,       -- command, change, event, rule_run, module, person
  device     TEXT, part TEXT, capability TEXT,
  value      TEXT,                -- the value, command, event or rule it is about
  data       TEXT,                -- small: the new value, a command's arguments and evidence
  outcome    TEXT,                -- confirmed, sent, failed, unknown
  cause_by   TEXT, cause_id TEXT, -- the person, rule or module behind it
  parent     TEXT,                -- the activity or run that led to this one
  text       TEXT,                -- a short English summary
  home       TEXT,                -- the home it happened in; empty: the first home
  h          INTEGER NOT NULL     -- t / 3600000: the hour it is in
);
-- A device's entries, hour by hour; within an hour by id, which is time.
CREATE INDEX activity_by_device ON activity (h, device);

CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);  -- format: 3
```

- A reading is stored when it differs from the last one, and otherwise at most
  once in a set interval, so a sensor that repeats "21.5" every ten seconds
  does not fill the file.
- **A fast value is thinned.** A numeric reading of a value with
  statistics (a measurement such as power, or a total such as energy), or
  of one the catalogue marks `changes: periodic` with or without them (a
  voltage, a current), is always counted in its 5-minute and hourly
  summaries where it has them and always passed on live, but stored here
  only when 10 seconds have passed since the value's last stored reading,
  or when it differs from that one by at least 5 % of it and by no less
  than the value's smallest step (by its decimals). A reading held back is
  stored with the next write, every 2 minutes or early when the buffer
  fills, unless a later one was stored, so the stored series always ends
  at the newest reading; a reading that cannot be had stores the one
  held back first, at its own time, then itself. A P1 meter's power,
  voltages and currents, a reading a second, are stored about every 10
  seconds, a kettle switched on at once, and the summaries are those of
  every reading. States, texts and other values are stored as above.
  Figures over stored readings (a rule's `history`, the statistics helper)
  are over the thinned ones; the statistics helper keeps the live readings
  of such a value as history keeps them, a short spike included.
- **A bucket is worked out by SQLite from the row's own time** in every
  write (`t / 600000`, `t / 3600000`), and readers work out their ranges
  with the same truncating division. The bucket columns have no default,
  so a program from before them fails to write to the file rather than
  putting rows in a bucket of its own.
- **A file holds only its own week's rows.** Every writer picks the file
  from the row's time; a read clips its buckets to each file's week and
  skips a file whose week the range misses. A file built again at start
  keeps the rows an older program put in it outside its week, and the
  start logs how many; they are never read.
- **The reading before a moment** (a graph's first point, a rule's figure,
  a state's start) is found by walking the buckets down from that moment,
  or from an hour after the value's last report as the model holds it
  (a state's last change) when that is earlier, so it is met within a
  bucket or two; the hour covers a write of `state.db` that a power cut
  lost. A reading that came late takes the model's time back while
  history keeps the newer rows, so the walk starts from the newest report
  and the newest change the value has had, which `state.db` keeps beside
  its last known reading (`ahead`) until the value is past them again.
  A replaced device's values keep in `ahead` the newest report and change
  of the hardware they had, whose rows their history holds, when the new
  hardware's are older. A `state.db` without `ahead` was written by a
  program that kept none, whose history may hold a value's rows after its
  last report and its last change (the empty readings stored while it kept
  its last one, a change that came late and took a state back): the start
  that makes the table gives every value of `last` the moment of that
  start as its newest report and its newest change, so each number's walk
  starts at the moment asked for until it reports again, and each state's
  until it changes again.
  For a value the model no longer holds, the walk
  starts at the moment, within each file's week. The newest file is read
  first, and the first row found ends the walk.
- **A device's activity** is read hour by hour, newest first; the activity
  of a home or a place goes back along `id`.
- **The format** is in `meta`. A file of an older format is built again in
  this layout when the core starts, once: beside itself
  (`<week>.db.upgrading`), in the order of the new keys, then put in its
  place, so a power cut at any moment leaves the old file whole or the new
  one complete, and a build left behind is deleted and made again at the
  next start. Once the new file has the old one's name it is upgraded: a
  folder that then cannot be synced is logged, and the start goes on. Weeks older than history is kept are deleted rather than
  built again. A week's file that cannot be built again (too little free
  space) is left as it is and logged, and so is one of a newer format: its
  week is neither read nor written, and the next start tries again. A
  flat's move-out and a person's presence delete delete from such a file
  in its own layout, so its upgrade brings none of it back; a file of a
  newer format they do not touch, and say so. A package's import writes
  none of its rows into such a file, and its operation names the file.
- A week's file is closed when the week ends and never written again, but
  to delete a flat's rows when its residents move out and when its format
  is upgraded. Old weeks are plain files: copying one is a backup,
  deleting one is the purge.
- **A flat's move-out** deletes a day of a week's file a call of the
  writer, each of the flat's values sought in each bucket, so that no
  other value's rows are read (its activity: every entry of the day's
  hours, for their home); then, in one more call, the flat's rows of the
  file outside its week, which a file built again at start keeps as it
  held them, never read: the buckets below the week and those above it,
  two seeks, normally of nothing. Then 30 days of hourly rows and a day of
  5-minute rows of `stats.db` a call. With keys led by time a flat's rows
  lie on most pages of each table, so a move-out writes most pages of
  every week's file and of `stats.db` again: about each file's size into
  its log, and as much again when the log is copied into the file.
- A home's readings as CSV (`GET /export/history.csv`) and its package are
  read a bucket of time at a time, and each bucket's rows are put in time
  order in memory: the CSV's lines, and the package's readings, changes and
  statistics, are in time order, oldest week first. Every value of the
  home is sought, in the readings, the changes and the statistics alike,
  whatever its kind and whatever the catalogue says of it: history stores
  a reading by the type it comes in (a module may send a number for an
  on/off), and a value the catalogue does not know, or treats as live, may
  hold rows that an import or an older version wrote. That is the set a
  move-out deletes, so the package carries everything its move-out takes
  away. When the home holds fewer than half of the installation's values
  (a flat in a building), each of its values is sought in each bucket, so
  that no other home's rows are read; when it holds at least half, every
  row of each bucket is read and those of the home's values kept: the
  other homes' rows are then fewer than the seeks would be. The package
  also reads each week's file's rows of the home outside its week, with
  the move-out's two seeks below the week and above it, normally of
  nothing; an import writes each row into its own week's file. Its
  activity entries are those its move-out deletes: the entries of its
  devices, whatever home they were in then, its own, and its commands to
  devices of another home. The CSV
  keeps to each file's week, as every other reader does. A call of the
  writer reads at least 20,000 rows of the CSV, each seek of a value in a
  bucket counted as one, so a call stays short on a home of many values
  and few rows; the CSV keeps a week's file open from one call to the
  next, on a connection with a cache of 64 KiB and no lookaside, and sends
  a call's lines in pieces of 64 KiB, two waiting at most, as the package
  does, beside the up to 408 KiB of them the HTTP server holds ahead of a
  slow reader.

### Inside `stats.db`

```sql
CREATE TABLE stat_5min (
  q        INTEGER NOT NULL,      -- start / 900000: the 15 minutes it is in
  value_id INTEGER NOT NULL,
  start    INTEGER NOT NULL,      -- start of the period, UTC
  mean REAL, min REAL, max REAL,  -- for measurements such as temperature or power
  sum REAL,                       -- for totals such as energy or water: what it counted in the period
  last REAL,                      -- the last reading taken; a gap's row: the level the spread gives at its end
  n INTEGER,                      -- readings in the period
  flags INTEGER NOT NULL DEFAULT 0, -- what happened in the period (below)
  high REAL,                      -- a total's high-water mark, when above last
  PRIMARY KEY (q, value_id, start)
) WITHOUT ROWID;

CREATE TABLE stat_hour (          -- the columns of stat_5min, by day
  d        INTEGER NOT NULL,      -- start / 86400000: the day it is in
  value_id INTEGER NOT NULL,
  start    INTEGER NOT NULL,
  mean REAL, min REAL, max REAL, sum REAL, last REAL,
  n INTEGER, flags INTEGER NOT NULL DEFAULT 0, high REAL,
  PRIMARY KEY (d, value_id, start)
) WITHOUT ROWID;

CREATE TABLE stat_run (           -- where each total's newest rows are
  value_id INTEGER PRIMARY KEY,
  start    INTEGER,               -- the start of its newest 5-minute row; empty: none
  run      TEXT,                  -- JSON, the run at that row's end: when its last reading came (seen) and
                                  -- its base's level was first read (at); a drop still low since (low_since),
                                  -- a step held as too fast (step), the level before a reset (before), when
                                  -- there are any; empty: none
  h_start  INTEGER,               -- the start of its newest hourly row; empty: none
  h_first  INTEGER                -- no later than the start of its oldest hourly row; empty: none
);

CREATE TABLE energy_day (         -- each home's closed local days (energy/days.rs)
  day  INTEGER NOT NULL,          -- the local day, days since 1970-01-01 in the home's time zone
  home TEXT NOT NULL,
  doc  BLOB NOT NULL,             -- the day's document, JSON with its format
  PRIMARY KEY (day, home)
) WITHOUT ROWID;

CREATE TABLE energy_sum (         -- each closed day's summary, beside its document (energy/days.rs)
  day             INTEGER NOT NULL,
  home            TEXT NOT NULL,
  format          INTEGER NOT NULL, -- its document's format; a day of another is made again
  top_hour        INTEGER,        -- the capacity fee's figures of the day: its highest hour drawn,
  top_hour_wh     REAL,           -- the earliest of equals, its start and Wh; empty: none
  top_quarter     INTEGER,        -- its highest quarter hour drawn, likewise
  top_quarter_wh  REAL,
  peak_quarter    INTEGER,        -- the quarter hour its document names its peak (above 0)
  peak_quarter_wh REAL,
  sum             BLOB NOT NULL,  -- what a period reads of the day, in a layout of its own (below)
  PRIMARY KEY (day, home)
) WITHOUT ROWID;

CREATE TABLE energy_month (       -- each closed local month's summary, from its days' (energy/days.rs)
  month           INTEGER NOT NULL, -- the local month, months since the year 0's first (year × 12 + month − 1)
  home            TEXT NOT NULL,
  format          INTEGER NOT NULL, -- its days' format; a month of another is not read
  top1            INTEGER,        -- the capacity fee's figures of the month: its three highest days'
  top1_wh         REAL,           -- highest hours drawn, the highest first, each its start and Wh;
  top2            INTEGER,        -- empty: none
  top2_wh         REAL,
  top3            INTEGER,
  top3_wh         REAL,
  top_quarter     INTEGER,        -- its highest quarter hour drawn, the earliest of equals
  top_quarter_wh  REAL,
  peak_quarter    INTEGER,        -- its days' highest peak quarter hour, the earliest of equals
  peak_quarter_wh REAL,
  sum             BLOB NOT NULL,  -- what a period reads of the month, in a layout of its own (below)
  PRIMARY KEY (month, home)
) WITHOUT ROWID;

CREATE TABLE energy_profile (     -- each home's closed days' 5-minute profile, kept for ever
  day  INTEGER NOT NULL,
  home TEXT NOT NULL,
  doc  BLOB NOT NULL,             -- JSON with its format: each stream's mean power per slot
  PRIMARY KEY (day, home)
) WITHOUT ROWID;

CREATE TABLE energy_redo (        -- a home's days that wait to be made again
  home     TEXT PRIMARY KEY,
  from_day INTEGER NOT NULL       -- the earliest local day asked; every later one too
) WITHOUT ROWID;

CREATE TABLE energy_import (      -- a meter's history brought in (energy/brought.rs); added within format 2
  value_id  INTEGER PRIMARY KEY,
  own_first INTEGER NOT NULL,     -- the first hour HomeSM counted itself, set at the first import, never moved
  doc       TEXT NOT NULL         -- JSON: hours brought in, the first's and the last's start, at, by
);

CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);  -- format: 2
```

Both tables of rows are keyed by time first, as history is: the 5-minute
rows by 15 minutes, so a batch writes the pages of the current quarter of
an hour; the hourly rows by day, so a year of one value is 366 seeks. A
bucket is worked out by SQLite from the row's own `start`, as the period
it was given sets it, and has no default.

Summaries are worked out in memory from the readings as they pass, and a
period is written with the next batch after it ends; the periods that
run are written at an orderly stop and before a backup. Each home's
closed local days have their energy document, its summary and the
5-minute profile beside the rows they are made from, keyed by the day,
then the home, and each closed month its summary, keyed by the month,
then the home, so that a year of energy by month reads twelve summaries,
by day 365 small ones ([Energy](#energy)); a period's other figures are
computed from the hourly rows when a screen asks for them.

A summary's `sum` is little-endian, each figure a whole `f64` as its
document reads back, so a period summed from summaries is the one summed
from the documents to the last bit: its format; the day's midnight;
whether a part was replaced in it (a day answered from its rows then);
the masks of the hours priced at a fallback and with no price; the
home's figures summed over the day (used, drawn, returned, the home
parts' count, cost, credit, produced, charged, discharged, and whether
any hour was netted); the low-carbon sums (kind, source, energy covered,
low-carbon, hours missing); each part's figures (measured, estimated,
out, cost, the masks of its hours and of those priced by quarter hours,
its flags with theirs), keyed by its value id, or by its device and part
for a part with none (a constant estimate); the balance's figures (its
streams, flows, the sun's and the batteries', CO₂, what reached the
home, the mix at the day's start and end, the losses, what they took
out of the mix), each consumer and charger part's at what the home paid
keyed alike; and in a building the shared solar's sums. Counts and
string lengths are 32-bit. A blob that cannot be read is no summary:
its day is read from the hourly rows. Its capacity figures are columns
before the blob, so the capacity fee reads them alone, with no blob.

A month's `sum` is laid out alike, from its days' summaries: its format;
its first midnight; its days, and each day's masks of the hours priced at
a fallback and with no price; the home's figures summed day by day; the
low-carbon sums by kind and source (in the order each was last met); each
part's figures summed day by day, keyed as a day's, with each day's masks
of its hours and of those priced by quarter hours (where it has any) and
each day's flags; the balance summed as an answer sums days, with what
each day moved (charged less discharged), each consumer and charger
part's at what the home paid with the day it was first met; and in a
building the shared solar's sums. A blob that cannot be read is no
summary: its month is read from its days.

`stat_run` is the index of each total's newest rows, which keys led by time
cannot find with a seek: every total that has rows has one, and nothing
else does. It is written with the rows, in the same transaction:

- a total's 5-minute row not older than `start` moves `start` to it, and
  `run` to the run at its end, or to none for a row without one (a gap's
  share written later, an imported row), so an older run never stands
  beside a newer row;
- a total's hourly row not older than `h_start` moves `h_start` to it, and
  one older than `h_first` moves `h_first` to it, so energy finds a
  meter's first stored hour with a seek of the day it names rather than a
  walk over every day the table holds;
- a pointer of a period after the clock (written while the clock ran
  ahead, and put right since) is moved by any row, which no row of now
  could otherwise replace.

The rows written while the clock ran ahead are removed once the system says
that its clock is right ([Totals](#totals)); where it does not say, they
stay at the times that clock gave them, until a row of the same period takes
their place. A restart goes on
from the rows the pointers name, the rows last written, so such a row
seeds nothing once real time has passed it.

A `stats.db` of an older layout (no `meta`) is built again in this one when
the core starts, as a week's file is ([Inside a history
file](#inside-a-history-file)), before any history file: `n`, `flags` and
`high` empty or 0 where it had none, the 5-minute rows older than they are
kept left out, and `stat_run` set from each total's oldest hourly row and
its newest rows, whatever the clock says (a run kept only where it goes
with the newest 5-minute row). A
`stats.db` that cannot be built again (too little free space) stops the
start, and so does a newer one ("install a newer HomeSM"). One of format 1
gets the energy tables added in place, in one transaction, and its days
their documents from the hourly rows once the core runs.

- **Kept:** hourly rows, the day documents and the profiles for ever;
  5-minute rows 10 days, as long as history (`KEEP_HISTORY_MS`). The hourly purge deletes the older ones, a
  15-minute bucket of every value a call of the writer, so other work goes
  on between the calls; a bucket partly older than that goes at the next
  purge. Whatever reads 5-minute rows further back reads the hourly
  rows there (`/history/samples` says so with `hourly_before`).
- **Flags**, a bit each, named by a word in the API:

  | Bit | Word | Meaning |
  |---|---|---|
  | 1 | `noise` | a small drop was ignored |
  | 2 | `rebased` | a drop that lasted 24 h moved the base to the new reading |
  | 4 | `reset` | the meter started again; the new reading counted |
  | 8 | `suspect` | a drop that is neither noise nor a reset (nothing counted, the new reading became the base), or a meter back at its level from before a reset (its climb back not counted) |
  | 16 | `too_fast` | a step faster than the part's limit was dropped |
  | 32 | `older` | a reading older than the running period, or a total's older than the reading before it, was dropped |
  | 64 | `spread` | this period holds a share of the energy of a gap whose silence had a cause |
  | 128 | `gap` | this period holds the energy of a gap longer than 7 days whose silence had a cause |
  | 256 | `no_power` | a power-only part was silent for more than an hour; nothing was counted for that time |
  | 512 | `restarted` | the core started in this period and went on from the stored row |
  | 1024 | `replaced` | a meter was replaced in this hour (in answers of `GET /energy` only): the old part counts the hours before it, the new one from it |
  | 2048 | `brought_in` | the hour was brought in from a file, from before the core counted the part (`POST /energy/import`) |
  | 4096 | `corrected` | a person corrected the hour (`POST /energy/fixes`): marked wrong, zeroed, or spread; the fix keeps the hour as it was |

- **A measurement** (`statistics: measurement`) has its mean, minimum
  and maximum and its last reading; a reading older than the period that
  runs is dropped from it (`older`) and opens no period.

An on and off value (`onoff`'s `on`) of a part that measures neither power
nor energy has hourly rows of its own, for estimated energy: `sum` is the
hours it was on in that hour (0 to 1), `mean` its mean level while on when
the part has `level`, the other columns empty. They are worked out from the
part's changes as they pass, an hour written when it ends or when the core
stops; the rest of an hour the core stopped in is added to that row when it
starts again. Only hours in which the part was on have a row, and no
5-minute rows are kept for them. A step of more than a day between two
moments counted is a clock that jumped, and is not counted.

### Totals

A total (`statistics: total`: energy used, water, a count) is judged
reading by reading against its *base*, the highest reading counted so far
(its high-water mark), in each of its accumulators, the 5 minutes' and
the hour's. Its row's `sum` is what it counted in the period, never the
meter's reading, so a meter that steps back, starts again or is replaced
is never counted twice. A net register (`statistics: net`: one register
that rises with what goes in and falls with what comes out) keeps the
signed change of each period, judged by these rules except the drop rules
(noise and its 24-hour base move, reset, back from a false reset,
suspect): a fall is what it gave out, counted. It keeps the rest: a step
too fast is dropped and flagged either way, so a net counter that starts
again at 0 from a large reading counts nothing; an older reading is
dropped, a gap is spread, and its period is a total's. The core splits it
by each step between readings into a rise, the part's `imported`, and a
fall, its `exported`.

- **Its period:** a total's reading is the meter's level at its moment,
  so what it adds was counted before it: it closes the period that ends at
  its moment. A reading stamped exactly on the start of 5 minutes or of an
  hour is the newest of the period before (its `last`), not the first of
  the next. A DSMR 4 gas meter's reading stamped 18:00 is the use up to
  18:00 and counts in the hour from 17:00, so a day's gas runs from
  midnight to midnight. Everything that takes a total's period from a
  reading's time follows this: the period a reading counts in, the older
  reading, a gap's hours, the stored run and the rows a restart goes on
  from. A measurement's reading is in the period that starts at or before
  it.
- **A rise** counts the step from the base, and the reading is the new
  base.
- **Noise:** a drop of at most 1 % of the base, or of a floor if that is
  more (100 Wh for energy, 10 L for a volume in litres, 0.01 m³ in m³, none
  for other units), counts nothing, and the base stays where it was, so
  the climb back is not counted twice (`noise`). A noise drop still there
  24 h later moves the base to the reading then (`rebased`).
- **Reset:** a reading at or below 10 % of the base is the meter starting
  again: the new reading counts in full (`reset`). A counter of the day
  or of the month falls to near zero and is caught by this rule.
- **Back from a false reset:** for a day after a reset, while the base
  stays at or below 10 % of the base before it, a reading back at that
  level (less its noise) shows the meter never started again (a read
  error, a reboot that showed 0): the base goes back to that level, the
  climb back counts nothing, and the reading counts what it rose above
  that level, less what was counted since the reset (`suspect`). A counter
  that starts again for real climbs back step by step, so its base leaves
  the 10 % on the way and every step counts.
- **Suspect:** any other drop counts nothing, and the new reading becomes
  the base, so the rises after it count (`suspect`).
- **Too fast:** a step whose mean power (or flow) is above the part's
  limit is not counted: 4 kW for a part of kind `plug` or a smart plug's
  part; for a grid part and its energy-from-power helper, 1.6 × the
  home's main fuse, amps × volts × phases (27.6 kW for 3 × 25 A at
  230 V), and for a home part and its helper that or 43 kW, whichever is
  higher; 43 kW for both while no fuse is set; 1 MW for other energy,
  200 L/min for litres, 12 m³/h; no limit for other units. A step is
  timed from the first reading of the level it starts from (a reading of
  the same level after it does not move that time, so a meter whose reading moves in
  steps, read every second, counts every step), and from no earlier than
  2 minutes before the reading before it (so a meter that stood still for
  hours does not make a spike slow). A step too fast is held, and the
  readings after it decide. One back below it: the step was a spike,
  dropped (`too_fast`), and the reading counts from the base. Readings
  that go on from it: the step counts as soon as the time since its
  base's first reading allows it (a meter's first step after its first
  reading); still too fast after 2 minutes of them, the meter's level
  moved (another scale, a new meter): the base goes to it, nothing of the
  jump counts and what came after it does (`too_fast`).
- **An older reading,** older than the period that runs, or older than
  the reading before it (one that came late), is dropped and opens no
  period (`older`): it tells nothing of what the meter counted since, and
  is no drop.
- **A repeat,** a reading at the time of the reading before with its
  value (a module sends its last readings again when it connects, to a
  core started again or after its own connection was lost), tells nothing
  new: it is no reading of the period, ends no silence, and takes up no
  stored period after a restart.
- **A reading from the future,** stamped after the core's clock (a
  device's clock that runs ahead), is taken as read now, for every value:
  no value, history or period of the future comes of it.
- **A gap:** when one or more whole hours passed with no reading (a
  reading on an hour's end is that hour's), what the
  next reading counts is spread evenly over the time since the reading
  before, up to 7 days: each hour and each 5 minutes its share, the period
  of the reading before included, the others written as rows of their own
  (`spread`, no readings), each with the level the spread gives the meter
  at its end as its `last`. A longer gap puts it in the first hour after.
  The hourly and the 5-minute rows take the same shares, so they give the
  same hours. The energy is spread whatever the silence's cause, as an
  even share is the best estimate for a meter that reports only when its
  value changes; its periods are marked `spread` (a longer gap's `gap`)
  only when the silence had a known cause: the device was offline (it
  could not be reached, its module no longer listed it, or the module's
  connection to the core was lost) or the value
  could not be had at some moment between the two readings, or the core
  was not running in between (a start falls in the gap, which every
  total's seeded rows say, its run or not). A cause holds until its last
  moment: the core's start, for a total that goes on from its stored rows;
  a minute before the core is told that the device is online again, or
  that its module's connection is back and its inventory lists the device
  online (a module stamps the reading it hears the device again with, then
  says so); the moment of a value that could not be had. A reading ends
  the cause only when it is stamped at or after that moment, the reading
  the device came back with among them; one stamped before (a reading the
  module had while the core or its connection was away, or one lost in a
  crash and sent again) leaves the cause for the silence after it. A device that
  stayed online and did not change gets its even share with no flag, so a
  home full of plugs that report on change is not told every day that its
  hours hold energy spread across a gap.
- **A restart:** at start, each total goes on from the rows its pointers
  in `stat_run` name, the rows last written (a pointer after the clock,
  left by a clock that ran ahead and was put right, names none of now: the
  newest rows that start by the clock are taken instead): the newest hour,
  the 5-minute rows of the newest one's hour up to the newest, and its run
  when it goes with the newest of those 5 minutes. The period that ran
  when the core stopped goes on from its row (`sum`, `n`, `last`, the base
  `high` or `last`), so the row written after the restart holds the whole
  period (`restarted`); after a longer stop the stored row is the period of
  the reading before a gap, which takes its share and is written again. With
  the run, the hourly and the 5-minute rows go on as they would have had
  the core not stopped: a step is timed from the last reading before the
  stop, a gap is spread from it, a reading older than it is dropped, a
  step held as too fast is still held, a drop still low still counts
  towards its day, and a meter back from a false reset still counts only
  what it rose. Without one (rows imported, or a gap's rows newer than
  the run), the time of the reading before is not known, so the spread
  starts at the end of the newest stored 5 minutes (of the hour, when its
  5-minute rows are gone), the latest that reading can have been, as it
  closed them, for the hourly and the 5-minute rows alike. An
  hour whose 5-minute rows go further than its hourly row (a power cut
  lost the hour that ran) is rebuilt from them and written when it ends;
  without 5-minute rows the hourly row stands for them. A power cut loses
  no energy: the next reading counts what the meter counted since the
  newest stored row, from its `last`, a gap's row's included.
- **A start before the machine's clock is set** (clock.rs): an SMHUB or a
  Raspberry Pi has no battery for its clock, and starts after a power cut
  with the time it last saved, days or weeks old, until NTP sets it. Linux
  says whether its clock was set since the machine started (`STA_UNSYNC`).
  While it was not:
  - the program's time goes on from the newest reading stored (`state.db`)
    when the machine's is behind it (`homesm_base::time::hold`), and a
    module's readings, stamped by the machine's clock, are taken by the
    program's (`by_ours`): nothing is stored or counted before what is
    stored. Once NTP has set the clock it is past that time, and what lies
    between is what it is after any stop. A home with no internet goes on
    from where it was;
  - in the first 10 minutes after the machine's start, readings of totals
    are shown and stored but not counted: the first one after the clock was
    set, or after those minutes, counts what the meter rose since the
    stored rows, over the time it took. Counted before, hours of use would
    come within a moment and be held as too fast.

  A clock that is set is used as it is. Other systems' machines have a
  battery for it, and count as set.
- **A clock that ran ahead** (`Core::clock_put_right`): once it is right
  again, it is behind what was stored by it, and every meter's and
  thermometer's period would wait until that time comes. When the clock is
  more than 5 minutes behind a time the program has used, at its start or
  while it runs, and Linux says that a time service set it, the statistics
  after now are removed, and each total goes on from its newest row before,
  as after a restart: its next reading counts what the meter rose since,
  once, and that step may have taken as much longer as the clock was ahead
  (one first seen by that clock has no row before, and starts again).
  Values last reported after now are of now. Lost is the time on, of lamps
  without a meter, that the clock counted days ahead. Readings and activity
  stay at the times the clock gave them. Where nothing says that the clock
  is right (one set by hand, Windows, a Mac), nothing is removed, as it may
  be the one set back by mistake: the rows after now stay until rows of
  their time take their place, and a meter waits for that time or the next
  start.
- **Energy from power** (an energy-from-power helper) counts the mean of
  two readings of the power for the time between them, never a negative
  power, and nothing across a silence of more than an hour: the period its
  total's next reading closes is marked `no_power`. Its total is read at
  the time of the power it was counted from, and read again as it was at
  least every 5 minutes while the power is read and nothing is used, so
  the hours a device is off hold nothing and are no gap. The total is
  shown to 0.1 Wh, and what a step counts beyond that is carried to the
  next step, so a low power read every second still counts.

### Inside a chat file

A home's chat is one folder, `chat/<home>/`, with the file `chat.db` and a
folder `pictures/` in it: one folder to back up, leave out, restore, delete
or leave behind. A home's chat is never read whole: a page of history, a
catching up, a saved file and a search each read a stretch of it
([Chat](#chat)).

- **Messages are one table, kept in the order of conversation and place**
  (the `seq` a message was written with), so a page of history is one read
  along the key. A second lookup, by `rev` (the `seq` of a message's last
  change), holds only the messages changed after they were written, so a
  message that is never changed costs it nothing. A message's key against a
  retry and what is still to do for it (starting automations, alerting) are
  kept in its own row, written in the same step as the message.
- **A conversation's counter** is worked out when the file is opened and
  held while it is open, never written for each message, and so is the
  time of its newest message, which a new message is never stored before.
  Its members, settings, marks and counters are held only while the file
  is open.
- **Mentions** are a small table of their own, written with the message, so
  that a person's mentions are counted without reading messages.
- **Opened when used, in the one writer.** Chat's files are opened in the
  core's one writer. At most 4 are open at once, a fifth closing the one
  used longest ago, and opening one takes at most 20 ms. A file nothing
  read or wrote for 5 minutes is closed at the core's minute's tick; an
  open subscription is not a use. A picture uploaded and not yet used in a
  message is deleted at the tick after its 10 minutes, and its file stays
  open until then; turning chat off deletes the unused ones at once.
- **Stored together.** Messages that wait together are stored together, at
  most 64 KiB of them in one step.
- **Read apart from the writer.** Pages of history, saved files and
  searches are read on a connection that only reads, never on the writer.
  At most 2 answers that read the disk are made at once in the
  installation, each on a reading connection of its own of 64 KiB that is
  closed when the answer is done; the others wait.
- **No task of its own.** Chat's one timer is one more of the deadlines
  the core already keeps, and is not set while chat has nothing due.
- **Kept and taken away once a night.** Expiry and the limits run once a
  night, at 03:00 in the home's time zone, in steps of at most 500 messages
  with the writer free in between, always taking a conversation's oldest
  places; a night missed while the core was stopped runs when it starts,
  and the time of the last is kept in the file. Taking places away is a
  change with its own number, kept with the conversation, so that its
  counter never goes back; so is a change of its members that writes no
  line (a group added whose people are all in it already), which every
  page holding it then applies. Expiry does not run on a night when the
  hub's clock was never set or moved by more than a day since the last
  night; it writes an activity entry instead. A shorter keeping time takes
  away what was written before the change only after 7 days, and its
  members are told and can save theirs until then. A home's message that
  holds a person's words keeps the place of that person's message, with a
  lookup of its own, and goes with it when it is removed or erased.
- **What it writes,** measured by the core's test `what_a_message_writes`
  as `what_a_change_writes` measures a change: the targets are at most 3
  pages added to the write-ahead log for a message of under 1 KiB without a
  picture, and one page more when it mentions someone
  ([targets.md](targets.md#chat)).

### Rules that hold in every file

1. **Everything has a stable id; names are labels.** Renaming never touches
   history, rules or screens.
2. **A number is stored in one unit per kind of quantity** (°C, W, Wh, lx, %).
   The person's preferred unit is applied when it is shown, so changing a
   preference never rewrites data.
3. **A fact that does not change is stored once.** A value's name, unit and
   kind are in `home.db`, never beside each reading.
4. **One writer.** One thread owns all writing; screens read through separate
   read-only connections that are closed when idle. The caches of all files
   together stay within 3 MiB. Chat's share is 64 KiB for each open chat
   file's writing connection and 64 KiB for each of chat's reading
   connections, at most 2, each opened for one answer: at most 384 KiB,
   which with the 2,624 KiB of the core's other files stays inside the
   3 MiB. Chat's connections are opened without SQLite's lookaside, the
   pool of small blocks every connection otherwise holds (48,000 B), so
   that a chat file's connection holds only its cache, its schema and its
   prepared statements. So is the connection a CSV of history being sent
   keeps to a week's file from one call of the writer to the next, with a
   cache of 64 KiB: while it waits for its reader it holds about 114 KB of
   SQLite's memory, where a week's reader opened with the default cache
   and lookaside holds about 607 KB (the test
   `a_csv_in_flight_holds_a_small_cache`). Beside it, the CSV holds the
   rows of its call of the writer, 32 bytes each, and the home's values with
   their fields, while their lines are sent in pieces of 64 KiB: two
   waiting, one waiting to go in, and those the HTTP server takes ahead of
   a reader slower than the CSV while it holds less than its buffer of
   408 KiB (hyper's own size, which the core keeps), seven. For the typical
   home's 21,000 rows a call that is about 1.5 MB in all
   (`a_csv_in_flight_holds_its_connection_a_call_s_rows_and_ten_pieces`).
   The core's other files keep
   SQLite's default. The
   statements run for every message and every change are prepared once and
   kept: `home.db`'s connection and each chat file's writing connection keep
   16 each, where a plain change of the home runs 12, a message 9 and a
   person's overview read between two messages 5 or 6 more; with its pages
   and its schema a chat file's writing connection then holds about
   150 KB. A
   message acknowledged to its writer is on the disk: chat is
   written by the one writer, through a call that is waited for and never
   dropped.
5. **Each file knows its format number.** `home.db` is upgraded in place by
   steps shipped with the program and tested on real old files. `stats.db`
   and the history files are built again in a new layout when the core
   starts, each beside itself, then put in its place
   ([Inside a history file](#inside-a-history-file)). A newer `home.db` or
   `stats.db` stops the start; a newer week's file is left unread.
6. **A backup is a consistent copy of the files, complete and free.** It
   holds the home, the history, the statistics, the photos of lists' items,
   the chat files and their pictures, and every module's own data,
   including the radios' networks and keys, so a home can be restored on a new
   machine without pairing devices again: one tar file, each database copied by
   SQLite itself (`VACUUM INTO`), each running module's data written by the
   module on request, and a manifest with every file's SHA-256 hash; files
   are read in streams, never whole into memory. It is
   kept in the data folder, where the same protection as the data itself
   applies; a backup that leaves the machine is to be protected by a
   password, which comes with the `secrets.db` that holds passwords for
   outside services. No part of a backup depends on a subscription.
   Restoring checks the file, stops the core, and puts the restored home in
   place before anything opens it at the next start, keeping the home that
   was there beside it. A backup is complete with one exception, a
   building's chat: a flat's chat is never in the installation's backup and is never restored by the
   building's administrators, which the page that turns chat on in a flat
   says. In a household the page that turns chat on says that a backup
   holds the messages. A restore leaves the chat files that exist as they
   are, and brings chat back from the backup only where there is none or
   where the home's chat was erased first; a home's chat settings go with
   its chat file, so that a kept file keeps the home's own and a restored
   one comes with the backup's. Each backup holds all of chat, so those
   kept beyond the newest take together at most chat's own cap of the disk.
   A restore marks a restored chat
   file, and chat, when it opens that file, gives it a new epoch and tells
   its members. The chat of a home the restored `home.db` does not have is
   kept aside with the home that was there.
7. **Only the core owns these files.** Nodes and modules never open them.

### How large

For a typical home. The bytes per row were measured by the core's test
`what_history_writes`, in the SQLite the core is built with (3.54; the file
format is the same on every machine), with readings that are not whole
numbers; how many readings a real home stores per day is an assumption, not
measured in a real home.

| File | Size | From |
|---|---|---|
| `home.db` | under 10 MB (estimate) | a few thousand rows; a year of changes, at most 10,000 rows with at most 4 MiB of versions |
| History, 10 days | about 65 MB | measured: 30 bytes per reading in the file, its bucket included. Assumed: 150 numeric values with one stored reading a minute, which is 216,000 rows and 6.5 MB a day |
| `stats.db` | about 84 MB a year, and 29 MB that stays for the 5-minute rows; the day documents about 2.2 MB a year and the profiles about 1.3 MB | measured: 64 bytes per hourly row and 66 per 5-minute row in the file, with their bucket, `n`, `flags` and `high`; a day's document of 30 meters 6.1 KB of JSON (`a_year_of_thirty_meters_from_documents_holds_under_4_mib`), each estimated part about 0.1 KB more, and a profile of two streams of 288 slots 3.5 KB. Assumed: 150 values, each with 8,760 hourly rows a year and the 2,880 5-minute rows of 10 days |

What SQLite writes a day, measured by the same test for the typical
home (450 values with statistics, 30 of them totals; 150 changing at every
report and the rest repeating, stored every 5 minutes; 5 on/off changes a
minute; written every 2 minutes, with the hourly purge of 5-minute rows):
each frame appended to a file's write-ahead log, and each page copied into
the file when the log reaches 256 frames.

| File | Written a day | Of it |
|---|---|---|
| The week's history file | 69 MB | readings 47 MB, state changes 7 MB, activity 13 MB of which its index by device 8 MB, the file's first page 3 MB; 720 writes of about 18 pages |
| `stats.db` | 64 MB | 5-minute rows 48 MB, of which 17 MB is the hourly purge of those older than 10 days (96 calls of about 28 pages); hourly rows 12 MB, `stat_run` 1 MB, the file's first page 2 MB, its free list 1 MB; 288 writes of about 26 pages |
| `state.db`'s last known readings | 18 MB | 720 writes of 6 pages |

That is about 134 MB a day for history and statistics, and 152 MB with the
last known readings. Where the 100 on/off parts count their time on (parts
with no meter whose energy is estimated), `stats.db` writes 2.2 MB a day
more, measured apart by the same test. The `-shm` index each file keeps
beside it, F2FS and the flash itself come on top, and are not measured.

The small board has about 5 GB free for programs and data. Hourly summaries
are the only part that grows without limit; nothing thins them.

### Moving to another hub

One core per installation is one point of failure. The answer is a fast move rather
than a second core: a backup restored on a spare or new machine brings back
the home, its history and its radio networks in minutes.

- **Zigbee and Thread** networks move with their keys and identity, so the
  devices follow the new machine without being paired again, provided the new
  machine's radio is of a type the module can restore to.
- **Z-Wave and Matter** keep part of their network in the controller; how far
  a move works without re-pairing is tested and published per module.
- **A target:** a typical home restored on a new machine in under ten minutes
  ([targets.md](targets.md#targets)).
- **One home of several** moves as its package (A42): downloaded here,
  brought in on the other machine, then removed here. Its devices leave the
  networks here and are paired again there, where each takes its place by
  its address. The first home moves only with the installation, by its
  backup ([API](contracts/api.md#moving-a-home)). A home's package holds no
  chat. Moving a home away is refused while the home keeps chat, until its
  chat is erased, which tells every member and gives them 7 days to save
  theirs.

### An external database

Two different wishes hide in this question, and they get different answers.

| Wish | Answer | How |
|---|---|---|
| "Also send my readings and statistics to a database of my own", for detail kept for years or for tools such as Grafana | **Yes** | an export module that reads values and statistics through the API and writes them to the database: the module `influxdb` for InfluxDB 1, 2 and 3 ([InfluxDB export](modules/influxdb.md)); PostgreSQL, a Prometheus-style collector or MQTT the same way. The built-in history stays as it is |
| "Use my database *instead of* the built-in files" | **No, by design** | see below |

How the export behaves:

- The API offers readings as they happen (the event connection) and from
  the built-in history from any time on (`/history/samples`); the export
  keeps how far it has written, so it can stop and continue without a gap.
- When the outside database cannot be reached, the export module waits and
  then catches up from the built-in history. With ten days kept, an outage of
  up to ten days leaves no hole.
- It is a module like any other: its own process, the rights of the token
  it reads with (what that person may see), and no effect on the home if it
  fails.

Why the outside database does not replace the built-in store:

- The home's own screens and rules would depend on another machine and on the
  network between them. A database that is restarting would blank every graph
  and stall every rule that looks at the past.
- The core would need a client for each database engine, with its memory and
  its encryption, on a small board where every megabyte is counted.
- Every change to a table would have to be made and tested for each engine.

On most installations of home automation systems the built-in store is kept,
and copying data to an outside database is at least as common as replacing
the store with one.

Three things make an outside database less necessary in HomeSM:

1. **The built-in history can simply be kept longer.** At the measured row
   size, a whole year of readings is about 1.8 GB under the assumption above,
   against about 5 GB free on the small board and far more on a server.
2. **Hourly summaries are kept for ever anyway,** so graphs over years work
   without any outside database.
3. **On a larger machine the same files live on its disk.** Running the core
   on a server is the way to give the history more room.

## The marketplace

People add functions by installing things, from one place in the UI. What is
installed is where a system that can be extended is weakest: code installed
into the system runs with access to the home, its data and the system
underneath, whether or not anyone has tested or audited it.

HomeSM has one marketplace, with one rule: **nothing installed from it
ever runs inside the core, and everything says who made it and what it needs
before it is installed.** It is a public repository and one list of its
items, the catalogue, published as static files, so it needs no server and
no account of its own. HomeSM itself, the program with its built-in modules and
its updates, does not come from it
([Updates of HomeSM itself](#updates-of-homesm-itself)).

### What can be installed

A home installs recipes, device descriptions, cards, pages and apps. The
holidays of a country are no item: they come with HomeSM and are chosen in
Settings › Calendar ([holidays](contracts/holidays.md)). Looks are designed,
not built: the app offers none of them
([what the app installs](contracts/marketplace.md#what-the-app-installs)).

| Kind | What it is | How it is accepted | Where it runs | What it can reach |
|---|---|---|---|---|
| **Recipes** | rules with blanks to fill in ("light follows motion") | the automatic check | in the core, as ordinary checked rules | only the devices the user puts in the blanks |
| **Device descriptions** | a file that describes a device: what a Zigbee or Matter model really does, or a simple HTTP, MQTT or Modbus device | the automatic check | read as data by the module for that protocol; no code runs | the device it describes, at the address the person enters or one the install screen names |
| **Looks** (not built) | themes, icon sets, languages | the automatic check | the browser, as data | nothing |
| **Pages** | a page of the home screen with blanks to fill in | the automatic check | the browser, as data: its cards are HomeSM's own, or cards installed here | what the person puts in the blanks, with the rights of whoever looks; a web page on it is loaded from its site, which the install question names ([shared pages](contracts/pages.md#what-holds-a-page)) |
| **Cards** | a new card for the home screen | the automatic check | the browser, in a frame of its own, through the versioned card interface | the devices a person chose for it, and their commands where the card says so, with the rights of whoever uses it ([cards](contracts/cards.md#what-holds-a-card)) |
| **Apps** | a module from someone else: support for a kind of device or an online service | its repository's link is added to the list once; the automatic check looks at every release | a process apart from the core, as every module | what HomeSM's own user may on the machine, as the install question says ([apps](contracts/apps.md)) |

Recipes, device descriptions, looks and pages are data: no code of theirs runs. A device description still
tells a module which addresses to ask and where a password goes, so a
description from the marketplace is held to rules of its own
([How it is delivered](#how-it-is-delivered)). A card is code that the
browser holds in a frame. Apps are programs, and need the two mechanisms
below.

What each kind costs in memory on the machine, with HomeSM's own modules
beside them for comparison:

| Kind | Memory on the machine |
|---|---|
| Recipes, device descriptions, looks | none beyond a few kilobytes of data: no program runs |
| Cards | none: they run in the browser |
| HomeSM's own modules, built into its executable | 0.14 MiB each (measured) plus their working data |
| HomeSM's own modules with a program file of their own | the same, plus their own code: 0.4 to about 4 MiB |
| Apps | one shared host process, which runs only while an app is on, plus each app's working memory, at most what its manifest names ([what it costs](#how-a-program-from-someone-else-is-contained)) |

The install screen shows the figure for each item, so the cost is known before
it is paid.

### Who made an item

Every item of the catalogue carries one of two labels, an app installed from
a link a third, and what a person made at home a fourth. A label says who made an item. It does not say that
someone else tested it.

| Label | What the app shows | Whose items |
|---|---|---|
| Official | "Official · made and maintained by HomeSM"; on the item's page also a line "Tested with: …", where the catalogue names what the item was tried on | HomeSM's own |
| Community | "Community · by *author* · not made or tested by HomeSM", with the author's name | everyone else's; the author is the GitHub account that shared the item, and for an app the account that owns its repository |
| Not listed | "Not listed · from *repository* · checked by nobody" | an app an administrator installed from its repository's link |
| Yours | "Yours" | what was made or imported in this home: a description written in the description editor, a recipe saved here. It is in no catalogue |

- **The label comes from the catalogue, never from the item,** so an author
  cannot write one. The app draws it as an element of its own, before any
  text an author wrote and never built from that text: in the list, on the
  item's page and in the install and update dialogs.
- **There is nothing between the two.** No level says that a publisher was
  "verified": nobody here checks identities. The Marketplace shows neither
  the word "signed" nor the word "verified".
- **Official is believed only from HomeSM's own address.** A catalogue
  fetched from any address but the one built into the program shows no item
  as Official: every item of it is shown as "From another source · *host* ·
  not made or tested by HomeSM", with the host the home was given, and no
  author's name of that catalogue's is in a label
  ([How it is delivered](#how-it-is-delivered)).
- **The home makes the label.** The name in a community item's label is one
  a label may show: letters and digits of ASCII, spaces, dots, hyphens and
  underscores, without the words official, homesm, verified, tested
  and certified. An item whose catalogue names nobody a label may show is
  passed over.

### A manifest, and who publishes

Every item carries a manifest: its publisher, its version, the machines it
runs on and the memory it needs. It lists no permissions for an app: nothing
would hold a program to them, so the install question says instead what is
true, that the app can do on this machine whatever HomeSM can.

How an item gets into the catalogue:

- **Submitting is one form.** The marketplace is a public repository,
  `homesm-marketplace`. A recipe or a description is shared from the app,
  which opens the repository's form filled in: one tick box and Submit. An
  app is added once, by the link of its author's repository in a second
  form. Nobody copies a repository, writes a list entry or a checksum.
- **The check decides.** The repository's automatic check holds the item to
  the contracts of this repository ([manifest](contracts/marketplace.md)):
  the manifest's schema, and for a device description or a recipe its own
  schema and the capability catalogue. It reads a submission as data,
  installs and runs nothing from it, and the part that reads it holds no
  secret and cannot write. What passes is published; what does not is
  answered in the form's own thread, in words that say what to change.
  Only what is published as HomeSM's own waits for a person: the project's
  items and the list of its own apps are pull requests that the owner or a
  maintainer merges.
- **An app stays where its author keeps it.** The list names the repository,
  with the permanent numbers GitHub gives it and its owner, and the file of
  each release with its SHA-256 and size. A robot looks for new releases
  every six hours. It takes none from a repository whose number or owner
  changed, and none whose file is another one than the one it published
  under that version.
- **Taking back.** A maintainer withdraws a version, or blocks an item or a
  repository, with one entry in a file. Homes warn about a withdrawn item,
  and stop an app.
- **Publishing.** The repository builds each data item's file and the
  catalogue and publishes them as static files
  ([How it is delivered](#how-it-is-delivered)).

**The author of an item is a GitHub account:** the account that sent the
form, and only that account changes the item later. The app of a person's
repository is added by that account, an organisation's app by anyone. The
marketplace therefore holds no account, no password and no personal data of
its own, and browsing and installing need no account at all. The project's
own items go the same way and carry the label Official.

**Sharing takes one tick.** A contributor states with one tick box that they
may share the item, and every contributed data item carries the repository's
one licence; an app carries its author's own. A description or a recipe made
in the app is checked there first, so that what is sent passes
([marketplace](contracts/marketplace.md#sharing-from-the-app)). There are no
paid items.

### Data before code

Most of what people share for a home is data, and data runs no code. So
support for a new device is first a [device
description](contracts/device-descriptions.md), written and tried in the
app's own editor, for devices that speak HTTP, MQTT or Modbus. A Zigbee or a
Matter model is described in the same format; no module reads such a
description, and the app refuses one.

### How a program from someone else is contained

- **HomeSM's own modules** (those built into its executable, and the
  subsystems its packages carry: Zigbee, Z-Wave, Matter, Thread, Tailscale)
  are not items of the marketplace: they arrive in HomeSM's own release.
  They run as processes apart from the core and under the same unprivileged
  user as the core (`homesm` where a package installed HomeSM); no module has
  a user of its own.
- **A program of the administrator's own** is no item of the marketplace
  either (A8). Whoever administers the machine may attach a module program of
  their own to their own home, by a start option on that machine: never from a
  page of HomeSM and never from the marketplace. The
  core connects to a program that person started and never starts it; it
  accepts from it only that module's own devices, values, events,
  operations and set-up conversations; it does not attach it in safe mode;
  and once an administrator turned it off, only its own switch attaches it
  again. Nothing protects the machine from such a program, and HomeSM says
  so: while one is attached every page shows "Developer mode: a program of
  your own is set up as a module", the module is labelled "Your own program, checked
  by nobody" wherever it or its words are shown, and its page says that the
  program can read everything on this machine. Its id is named where no
  update of HomeSM writes (a start option, or a line in a file of the data
  folder) and is none of HomeSM's own, and it is never shown under a name
  of HomeSM's own; its socket lives in a folder apart from the sockets of
  HomeSM's own modules, made by the core for the one user the program runs
  as; under a user of its own it finds nothing of HomeSM's to read, since
  the core keeps its data folder for its own user; at most four are
  attached
  ([module protocol](contracts/module-protocol.md#a-developer-module),
  [running](running.md#a-program-of-your-own-as-a-module)). The template
  repository holds a working module of this kind, with its manifest and
  tests; released on GitHub with its workflow, the same module is an app
  ([a module of your own](development/own-module.md)).
- **An app is an ordinary module** ([apps](contracts/apps.md)): a program its
  author built for each kind of machine, started by the core as a process of
  its own, under the core's user, with its manifest's memory cap. When it
  ends, nothing else ends with it. No sandbox holds it, so it can read and do
  on the machine whatever HomeSM can. What stands between a home and a
  harmful app is who may install it (an administrator), what that person is
  told before (who made it, that HomeSM did not make or test it, and that it
  can do whatever HomeSM can), the list with its checksums, that no
  new version installs itself, that a repository with a new owner is not
  followed, and the block list, which stops an app in every home that has it.
- **Why no sandbox.** A WebAssembly sandbox makes the program for an SMHUB
  7.7 MB larger, 71.5 to 79.2 MB (measured), for a home without a single app
  too; it needs a compiler, a second way to write a module and a list of
  permissions people are asked to judge; and an app could use neither the
  module kit nor a library that opens a socket. The operating system gives no
  other on a small board: an SMHUB's kernel has no control groups, no
  namespaces and no Landlock (read from its configuration).

### How it is delivered

- **One catalogue**: every item's manifest, its label and its author, its
  kind, the machines it supports, its versions, and for each version the
  file's address, SHA-256 and size, with a list of withdrawn versions. It
  is one plain file, `catalogue.json`, on the branch `published` of the
  marketplace's repository on GitHub, with the data items' files beside it
  ([the catalogue](contracts/marketplace.md#the-catalogue)).
- **The core fetches it** over HTTPS and serves the Marketplace page from
  it; a browser of the home loads nothing from the internet. It reads the
  catalogue when the page is opened, when an administrator asks, and once a
  day on an exact timer; it keeps the file as it was fetched, records when
  that was, and reads it from there every time it uses it. A catalogue whose
  own time is more than a day ahead of the home's clock is refused;
  otherwise the newest one fetched is the one held (A80).
- **The host is what is trusted for the catalogue,** so the label Official
  is believed only from the address built into the program. The address is
  an option of the program (`--catalogue`), for a test environment or a
  catalogue of one's own; a catalogue from another address shows no item as
  Official.
- **An app's file comes from its author's repository.** In HomeSM's own
  catalogue an app is taken only when every file of it is a release of the
  repository the catalogue names for it; one with a file elsewhere is not
  listed (A18).
- **An item is one file**, checked against the SHA-256 and the size the
  catalogue names before anything of it is used: a plain tar archive of its
  manifest and the files the manifest lists (A81).
- **Each kind goes through the check that exists for it**: device
  descriptions through the check of the module that reads them, recipes
  through the check every rule document passes, and an app through its start:
  one that does not start is not kept. A look and a card are not installable (A80).
- **A description from the marketplace is held to rules of its own,** in
  the module for described devices: an address, a host or a topic comes
  from what the person typed, or is shown by name on the install and update
  screens ("this item contacts: …"); the machine's own and loopback addresses
  are refused; a setting of the password type is sent only to the address
  the person entered, and nothing a person entered is sent to a host the
  description names itself; a description that takes the place of another
  keeps its passwords as passwords; only an Official item's description
  takes the place of one built into the program, which devices a person
  added long ago use; and an update that changes an address, or where a
  secret goes, says so before it is installed. What is installed is the
  file the person was shown. The marketplace's check
  refuses a submission that breaks these rules, and the home holds to them
  whatever a catalogue offers.
- **What was installed is recorded**, item, version and files, with the
  label and the address it came under, so that it
  can be updated and removed; it is shown as what it was, whatever a
  catalogue read later says of its id; a withdrawal the home has seen stays
  until the version is replaced; what a person changed after it was
  installed is theirs, and is neither replaced nor removed (A81).
- **A catalogue belongs to the address it was fetched from.** One kept from
  another address than the one the program reads now is dropped, so that
  nothing of it is shown under this address's labels.
- Each item shows whether it runs on a small board on its own, and what it
  costs in memory there.
- Updates are offered, never forced; an update that fails goes back to the
  previous version.
- An item can also be installed from a file. The file is accepted when the
  catalogue the home holds names it with that checksum, so a home without
  the internet installs items from files only while it holds a catalogue. A
  description or a recipe that no catalogue names is not an item: a person
  imports it in the description editor or among the recipes, and it is the
  home's own ("Yours").
- An item can be withdrawn: the catalogue carries a list of withdrawn versions
  and of blocked items and repositories; the home warns about an installed
  one, and stops an app.
- **An app that is not in the list can be installed from its repository's
  link,** by an administrator, after one warning. It is held to the same
  block list, and carries the label "Not listed".
- **An abandoned item can be adopted.** When its author stops maintaining
  it, another author can publish an item of their own that names it in
  `replaces`, after review. An item's id never passes to another account.
  (Homey users report that Athom does not allow a hand-over.)

## The main decisions

| # | Decision | Because (priority) | Rejected |
|---|---|---|---|
| A1 | A new system on its own terms, on foundations of its own | a system's costs come from its foundations, and compatibility with another system would import that system's (1–3) | a port, a fork, a compatible clone |
| A2 | One program with roles; the same software on every machine | a small board alone must be enough, and must not be the limit (4) | a hub edition and a server edition |
| A3 | One core per installation, one or more homes in it; modules as separate processes behind one versioned contract, on the core's machine (on another one: designed, not built). A home is a place of type `home` at the top of the places tree and a boundary inside the core: its devices, documents (with ids of their own), screens, lists and history are its own, each home's documents run in an engine of their own that finds only that home's devices, and a request is for one home (plain paths, or `/homes/{id}/api`); the installation keeps what the homes share: modules, people and their sign-ins, backups, and the time zone and location of every home without its own (a home other than the first may have its own, which its engine, hours and screens follow; the first home's are the installation's); a network serves every home or the homes chosen for it, and one set up in a home serves that home alone, kept as a row only for a network that does not serve every home. One installation with one home is the system as it is for most people, at no cost | fault isolation and least privilege (1); pay for what is used (2); parts can move to another machine (4); a family's second home on the same machine shares its radios instead of needing a machine of its own, and a building's flats share one network (4); a holiday flat's own network does not crowd the house's Networks page, and a flat's people see nothing of a network that is not theirs (4); a home that lies in another zone, or has a sun of its own, keeps its own times, kept as a row only for a home that has them (2, 4); nothing of it shows, runs or is stored for a home that is alone (2, 3) | in-process plug-ins; one process per feature; a core per home on one machine (a process, a database and a radio's share each, for a boundary the core already keeps); homes as a label on devices, with one engine and one id space for every home's documents |
| A4 | A capability catalogue of our own, mapped to Matter's meanings and identifiers, in plain units; it grows by addition and deprecation, not by version numbers | the industry's shared description of devices; a clean bridge to the big ecosystems (1, 4); Matter's files may not be published | one fixed "entity type" per device function; text states; Matter's encodings; numbered capability versions |
| A5 | Typed values with unit, time and quality; commands with outcomes | errors are caught when saved, not at night (1); less memory and CPU per change (2, 3) | values as strings |
| A6 | Rules are data in a when-if-then form, with typed expressions stored as trees; checked when saved | understandable and bounded (1, 3); nothing to interpret at run time (2) | a template language; a general scripting language |
| A7 | Every change carries its cause; every run is traced; rules can be replayed | the user's trust is the product | logging as an afterthought |
| A8 | No third-party code inside the core. Code from someone else runs in a frame of the browser (a card) or in a process apart from the core (an app, which an administrator installs from the marketplace's list or from its repository's link, after a warning: A18). HomeSM's own release comes from its one repository and is installed as A66 says. A program of the administrator's own is a third way: whoever administers the machine may attach a module program of their own to their own home, by a start option on that machine. The core connects to a program that person started and never starts it, accepts from it only that module's own devices, values and events, and does not attach it in safe mode; while one is attached every page says so, and no page of HomeSM attaches one ([how a program is contained](#how-a-program-from-someone-else-is-contained)) | security and stability (1); a release of HomeSM itself is not foreign code, and a home must be able to receive a security fix however it was installed (security); whoever administers a machine can already run any program on it, so a module of their own that they start themselves and attach at their own word takes nothing they did not have, and it gives a developer a real home to work in (4) | a plug-in loader; updates from an address that a file names; code fetched and run without a person's consent; a switch in the web page that attaches a program of one's own |
| A9 | SQLite everywhere, as six small kinds of file: the home, secrets, last known state, history split by week, statistics, and a chat folder for each home that has chat (A96). Configuration as versioned rows, statistics from live values, batched writes | proven (1); small memory and little flash wear (2, 3, 5) | a row per change with many indexes; a special time-series engine; an outside database as the system's own store |
| A10 | One API contract, used by our own UI first | both sides checked against one description (1, 4) | an internal API and a public one |
| A11 | The UI is generated from the home's structure and customised on request | works for people who never configure anything | dashboards that start empty |
| A12 | Rust, Tokio, axum, rusqlite; Preact for the UI; one [dependency policy](development/dependencies.md): the stack of the SMHUB's own software | one skill set (1, 4) | a second stack |
| A13 | Every device module is our own Rust program, the radio stacks too: Zigbee through zeesm, Thread through thsm, Matter through mtsm, Z-Wave through zwsm | one stack and small memory (2, 3); no dependence on other programs' runtimes (1) | wrapping other people's servers, such as the Node.js servers for Z-Wave and Matter |
| A14 | A plain Linux daemon with a thin host layer; on an SMHUB an optional package; its own updates are HomeSM's to look after on every host, not left to whatever installed it (A66) | runs on a small board, a server or a container (4); costs nothing when unused (2); a home hears of a security fix however it was installed (security) | building it into the hub's manager; updates left to the host alone |
| A15 | Other systems are reached through standards (Matter, MQTT, API, MCP) | no dependence on another product's private formats (1, 4) | imitating another product's API |
| A16 | One machine is the base design, and a small board with 512 MB of memory is the yardstick every target is measured on; [more machines](#more-than-one-machine) are designed, not built | the product must be complete on one small machine (2, 3); the option costs little because modules are already separate (4) | a design that needs a server; a design that cannot use one |
| A17 | The core and the modules written for it are one executable in several roles | code loaded once for all processes (2, 5) | a binary per module |
| A18 | One marketplace for recipes, device descriptions, looks, cards, pages and apps, built as a public repository and one catalogue. What is data is kept in the repository; an app stays in its author's own GitHub repository, and the list holds the link, the file of each release and its checksum. An item is shared with one filled-in form, and an automatic check decides: it reads the submission as data, and the job that reads it holds no secret and cannot write. What passes is published, and only what appears as HomeSM's own (its items and the list of its own apps) is merged by a person. A version can be withdrawn and an item or a repository blocked; homes warn, and stop an app. An app of HomeSM's own catalogue is taken only with files from the releases of the repository the catalogue names for it. Every item carries one of two labels, which come from the catalogue: Official (made and maintained by HomeSM) or Community (by its author, a GitHub account; not made or tested by HomeSM); an app installed from a link is Not listed, and what was made or imported in a home is Yours. No level lies between them, and the Marketplace shows neither "signed" nor "verified". One tick box states that the contributor may share the item, and contributed data items carry the repository's one licence. Browsing and installing need no account. Code from the marketplace runs in a frame of the browser (cards) or as a module of its own, in a process apart from the core (apps) | people can add functions without the core ever running foreign code (1); works the same on a small board and a server (4); one form and no waiting is what makes people share, and a new version of an app is its author's release and nobody else's work (4); a data item brings no code, is installed only by an administrator and is taken only with the SHA-256 and size its catalogue names, and the home holds a description to its own rules whatever a catalogue says, so a bad one that passes the check misleads and is withdrawn, and can do no more (security); an app is a program with HomeSM's own rights on the machine, which the install question says in one sentence: nobody could read the code of every release, and a list of permissions that nothing enforces would promise what is not so (security); an app's file has to come from the very repository a person reads before installing it, so the list cannot send a home elsewhere for it (security); two labels say what is true and can be checked, who made an item, and promise no review that nobody carries out (1); static files need no server to run or patch and no account to keep, so the marketplace holds no personal data (1, security) | installing community code into the main process; a person who merges every submission (days of waiting for a recipe, and a review of an app's every release that nobody can keep up); apps built from their source by the marketplace (each language's tools to run on strangers' code, for a program that is no safer for it); items signed by each publisher with a key of their own (a register of publishers' identities and keys to keep, and a signature that says who uploaded a file, not what it is); a level for "verified" publishers (nobody checks identities); a mark "signed" or "not signed" on items (people learn to pass over it); removing a harmful app by itself (its devices and settings would go with it); a marketplace server with accounts of its own |
| A19 | Every device and part has a declared kind; capabilities only suggest it | devices with the same capabilities do different jobs (Matter); Apple, Google and Alexa all store a type (1) | a kind worked out from capabilities |
| A20 | The host supervises every module the same way: a memory cap from its manifest, memory and restarts shown, a restart limit, a safe mode; each module is a process of its own | memory is what breaks small hubs, and a person should see which module uses it (1, 2) | unlimited modules; slowdowns nobody can explain |
| A21 | Rules are built in a visual editor of our own, from plain-language cards, with a simple and an advanced level and a text view; there is no script language, and code is written as a module | the people HomeSM is for are not technical; a ready-made block editor is 762 KB and looks like programming (2, 5); no script engine to run (2, 3) | Blockly; a script language (JavaScript, Python or Lua) |
| A22 | Data before code: support for a device is first a device description, then an app. The marketplace holds device descriptions, recipes, cards, pages and apps; looks are designed, not built | most shared work is data, and data runs no code (1); a description still names addresses and says where a password goes, so one from the marketplace is held in the home to rules on addresses and secrets (A80, security); an app is for what a description cannot say, and warns of what it may do (security) | code as the first way to add devices |
| A23 | Nothing switches the home off: no licence, subscription or account stops a local function; complete local backups, radios included, are free; a home moves to a new machine in minutes | the home is the user's (1); other products lost trust this way | licence checks at start; paid radio backups |
| A24 | Phones: the web interface in the phone's browser, and thin apps that wrap it and add pairing at home without Remote Link, notifications with buttons, arriving and leaving, widgets and quick controls. The app for Android is built ([what is built of it](#on-a-phone)); the web interface installed on the home screen (with a licence) and the app for iOS are designed, not built | most people control their home from a phone; one interface to build (1, 4) | a second, fully native phone interface |
| A25 | Remote access is off until an administrator turns it on, and there are several ways: HomeSM's own Tailscale and WireGuard clients, a name kept up to date by Dynamic DNS, and HomeSM Remote Link, whose relay cannot read the traffic. With Remote Link a home has its own address and a certificate whose key never leaves it, the home connects outward, and sign-in stays in the home ([remote access](remote-access/README.md)) | people reach their home from anywhere without router set-up, and nobody on the way can see inside it (1) | a relay that reads the traffic; one way in for everyone |
| A26 | Everything HomeSM does in a home is free and unlimited, Multihome, software and security updates and the marketplace catalogue included: no limit is set to be lifted by paying. What is paid is HomeSM Remote Link, a service on the internet that no home needs | a home's own functions cost HomeSM nothing, and a service on the internet costs money to run; principle 10 keeps the home free of licence checks; security updates must be free | a home that needs a licence to work; limits on devices or features sold to be lifted |
| A27 | The core, the web UI, the module kit and the contracts are open source under Apache-2.0; the five subsystems, programs of their own, are under GPL-3.0 or later; the module contract, the capability catalogue, the device description format and the protocol between a home and Remote Link are published; the server side of Remote Link is private, in repositories of its own, and no secret is kept in any repository | anyone may build on HomeSM, and a module or an app keeps the licence its author gives it; a changed subsystem that is passed on stays open source, and as a program of its own it asks nothing of HomeSM's licence, as long as no crate of one is built into HomeSM; others can extend HomeSM only against open contracts (4); anyone can check what a home sends to Remote Link and that the relay cannot read the traffic; keeping server code private is reasonable, but it is not the protection: the design stays safe if that code leaks (security); the project is paid for by Remote Link, not by its code | a closed core; a private protocol between the home and Remote Link; a secret in a repository, private or not |
| A28 | On an SMHUB HomeSM stands alone: its own interface, address, sign-in, certificate and remote access; the hub's own pages link to it | the same system on every machine (4); no coupling to the hub's software (1) | one interface inside the hub's pages, which would need five additions to the hub's manager and tie the two together |
| A29 | A Raspberry Pi or an x86-64 PC gets the HomeSM OS (designed, not built): an image built like the SMHUB's OS (Buildroot, read-only system, A/B updates with RAUC), with HomeSM as its only application | a non-technical household flashes it and forgets it, with signed updates that undo themselves (1); hardware without containers in between (1, 2); the tooling SMLIGHT already keeps for the SMHUB (1) | an app platform that runs other programs and containers; a general-purpose distribution the household has to look after |
| A30 | Bluetooth devices heard through ESPHome's Bluetooth proxies, the SMHUB's own included, belong to the Bluetooth module, which keeps a session with each proxy itself; the ESPHome module keeps the proxies' own entities; the decoders are a library of their own | a Bluetooth device is added the same way whichever radio hears it, and is one device when BlueZ and several proxies hear it (1); the formats are read in one place (4); a proxy's advertisements cost one more session per proxy and nothing in the ESPHome module (2, 3) | the devices in the ESPHome module, which holds the proxies' sessions already (two ways to add one thermometer, and the same thermometer twice when BlueZ hears it too); passing advertisements from the ESPHome module to the Bluetooth module (the module protocol has no way between modules) |
| A31 | An app is an ordinary module: a program its author built for each kind of machine (64-bit RISC-V, ARM and x86 Linux), written with the module kit and started as a process under the core's user, with no sandbox ([why](#how-a-program-from-someone-else-is-contained)) | the machinery every module has already, and nothing added to HomeSM's program for homes without an app (1, 2, 5); one way to write a module, for one's own home and to share (4); a small board's kernel has nothing to hold a program with | a WebAssembly sandbox (7.7 MB more in every home's program, measured, with a compiler, a second way to write a module and permissions to judge); containers (the small board's kernel cannot run them) |
| A32 | A person's access may be narrowed to hours (dates, or days and times of the week) and to the home network; a second sign-in step is TOTP with recovery codes, its secret in `secrets.db`; Tailscale's addresses (100.64.0.0/10, fd7a:115c:a1e0::/48) and every visitor through a tunnel module count as away (A84); the home always keeps one administrator without hours | guests and helpers who come at set times, as Apple Home has for locks, without a separate kind of person (4); a copy of `home.db` alone gives no second step away (security); 100.64.0.0/10 is a way in from outside and the range providers use too, so treating it as home would let anyone on it in (security); a home that locks out every administrator cannot be repaired from the UI (1) | roles with fixed rights (rights per place and device already cover them); a second step by SMS or e-mail (needs a service and leaks the code to it); Tailscale as home, or a switch for it |
| A33 | People add devices by how they connect, and see networks as things of their own: a module says in `hello` how its devices connect (`connects`) and the brands people look for; its health reports its networks with their kind, radios, channel and devices, whether devices join through a pairing window and which set-up conversations change them; a device names its network. The modules are a technical page under Settings › Advanced | a person knows that a sensor is Zigbee or that a plug is a Shelly on the Wi-Fi, not which program connects it (1); everything comes from what modules already report, so nothing new runs (2, 3); Thread, Matter and Z-Wave are more kinds of the same fields, with no new version of the protocol and no redesign of the pages (4) | a list of modules and their conversations as the way to add devices; networks as a detail of a module's page; a service in the core that finds devices itself |
| A34 | The home screen is a grid of typed cards that flows (2 columns on a phone, 4 to 6 on a wide screen, small cards filling gaps), sized in grid units (1×1, 2×1, 2×2, the whole width); a card draws what the width it really has holds (CSS container queries, no table per size), and its sheet offers only the sizes that draw its type differently; the screen document names cards with typed, bounded options and leaves every device it does not name to its automatic card, as a layer that holds only its changes (A51), the home's, a person's, a group's or a wall panel's, with a layout per kind of screen where one is chosen (A53); a filter card is the tiles of the devices of a kind in a place in a state, filled in the browser as they come and go; cards are changed by tapping, in a sheet per card and a gallery with suggestions, and dragged by touch or mouse, with Undo, in an editor of two depths (A52); favourites take a card of any type at any size; every card type but a device's tile is loaded when first shown, energy, the clock and what happened each on its own (A54) | people who never configure anything keep a screen that builds itself, and those who want more get a wide range of cards without writing configuration or managing a free-form grid (4); a small board sends the rest only to those who use it (5); a document that is checked when saved keeps every screen within its limits (1); a size that changes nothing is not offered, and a card's width, not a guess, decides how much it shows, so what is chosen is what is seen (4); the same form takes the marketplace's cards later (4) | dashboards that start empty; free placement on a fixed grid, where people manage gaps; a card's configuration as free text or YAML; a second screen document beside the first |
| A35 | A device keeps its id when its hardware is replaced: the person puts a new device in a broken one's place, the core links the old id to the new hardware (module, its id there, identifiers) and maps the new parts to the old part ids; it lists every use first, with what the new one does not cover, keeps the name, room, kinds, rights, arrangements and history, and records it as a change that is undone; a module may carry over its own state for a device of its own (`device.replaced`, offered in `hello`) | a relay used by many rules and cards breaks, and nothing should need editing (1); one id that every document already names keeps everything consistent, where rewriting every rule, scene, card, helper, right and history file would be many changes that can half fail (1, 3); Zigbee groups and bindings belong to the radio's module, which alone can move them (4) | rewriting the documents that name the old id to the new one; replacement as a module's own feature (works only within one module, and leaves the core's uses to the person); merging two devices' histories |
| A36 | Several homes are linked core to core, opt-in per person (Multihome): a one-time code made by an administrator of the other home gives a link that acts with one of its people's rights narrowed to seeing and controlling; this core passes the other home's API and event connection on for the person, so the browser stays on one address and only this core reaches the other; chosen devices of a linked home become devices of this one through the module `homes`, which runs only while there are links; it is free, as everything a home does for itself (A26) | one person looks after several homes without learning anything new inside a home (4); a link never administers the other home and is cut at once from either side (security); nothing runs, listens or is shown for a home or a person that does not use it (2, 3); rules, cards and AI assistants work across homes with no new kind of rule (4); a later relay carries the same links (4) | the browser talking to each home itself (an address and a sign-in per home, each reachable from wherever the browser is); one core for homes on several machines (A3: one core per installation, whose radios reach its own homes); a link with its creator's full rights; copying devices' states between homes by rules |
| A37 | A device's firmware, and an update its module found, are part of the device's inventory entry, not a capability; the core asks modules to look when a person asks and 24 hours after the last look (A66); a person who may configure the device chooses each update, with the right for protected kinds for a lock or an alarm; progress is the device's, for everyone who sees it ([module protocol](contracts/module-protocol.md#firmware-updates), [API](contracts/api.md#firmware-updates)) | the inventory already carries versions, is pushed and kept, so nothing new carries it (1, 4); an update is not a value rules read or a command anyone who may switch a lamp sends, it takes minutes to hours and may make a device leave its network (1); one exact timer, no polling (3); updates found while nobody looks, installed only when someone chooses (1) | an update capability with values and commands; updates installed by themselves; each module looking on a timer of its own |
| A38 | An AI assistant in the cloud reaches the home's own MCP server from away through the home's public address and the relay that cannot read, signed in with OAuth on the home's machine, with the person's rights narrowed to seeing or controlling. This is in testing: it is checked with test clients, no assistant has been connected to a home, and it is offered to nobody ([MCP](contracts/mcp.md#from-anywhere)) | an assistant in the cloud needs nothing running at home but the home's machine (4); the AI is the person's own, so Remote Link carries only the connection; the home's own sign-in and rights decide, as for every connection (security) | an MCP server at Remote Link that holds the homes' data or tokens; an AI of Remote Link's acting on homes by itself; a paid extra for AI connections |
| A39 | People are the one concept for who lives in and visits a home, signing in or not (a child with a tag is a person without a sign-in); each has a role in presence, resident or visitor, and a tracking switch that is theirs; presence comes from the hand and from sources, device parts with `presence` (a phone on the home network, a Bluetooth tag), combined by one rule a person can follow: home at once when any source sees them, away when every source that knows has lost them for their leave delay, the later of the hand and the sources wins, sources that know nothing freeze the state, a first state is not a change; the household (someone home, everyone asleep, nobody home) is worked out from the residents, may wait for chosen sensors to be quiet before it counts as empty, and is never a second truth, only a holiday is set by hand; a source is its person's device; an unlock, a disarm or an opening in a run an arrival started waits for the arriving person's confirmation; presence is kept by home and person ([API](contracts/api.md#people-and-presence), [rules](contracts/rules.md#when-triggers)) | "the last one left" must not wait for a cleaner, an installer or someone never seen, as in other systems (1); arrive fast and leave slowly is what works everywhere, and a delay a person can read on the page is trusted (1); one state with its cause, pushed, costs a timer per person and a few rows a day (2, 3); an address on the Wi-Fi can be copied and a tag taken, so an arrival is not proof of who stands at the door (security); presence history says when a person is out, so it is theirs and the administrators', kept as long as history, deletable, never a place (privacy, A56); keyed by home so that several homes can share one installation without moving data (4) | every account counting as home; a person as an account of a vendor; a home mode set apart from presence (the home's mode follows presence, A48); weighing sources by probability; activity making anyone home; unlocking on arrival without a person deciding; places kept with presence |
| A40 | A building is an installation whose use is `building`, chosen on purpose at the first run or in Settings › Advanced, never by adding homes: its homes are flats (`residence`) and common areas (`common`); a person signs in once and has a membership per home with that home's rights, resolved once per request; the building's administrators hold an installation right (`see`, `configure`, `administer`) that runs the installation and opens the common areas and vacant flats, and of an occupied flat gives only its devices as hardware, their health and its water, smoke and carbon monoxide alarms. A household never pays for it: no rows, no checks | the residents of a flat keep their home private from the operator and the neighbours, as the property platforms promise (1); the same core and the same pages serve a house and a building (4); resolving the rights once per request keeps every check where it is (2, 3) | a core per flat on one machine; a flag on each device instead of a membership per home; the operator seeing everything, as administrators of a household do |
| A41 | A Tailscale node of our own, tssm, is the Tailscale module: started by the core it has its own network stack and passes HomeSM's web page to the core's tunnel door, each connection after a PROXY line naming its tailnet address, every one of them away (A84); run by the service manager with `CAP_NET_ADMIN` it puts the whole machine on the tailnet through a tun device | technical users reach their home's machine through the tailnet they have, in 3.2 MB of resident memory on an SMHUB (Tailscale's app held 89 and 94 MB on two of them, 30 December 2026), with no right in the usual way (2, 3); "at home only" holds for people who come in through it (security) | Tailscale's app on the machine (its memory); the module's connections seen as this machine's (anyone on the tailnet would be at home); a tun device as the only way (needs a right, and collides with Tailscale's app on the same machine) |
| A42 | A home moves between installations as its package (`GET /package`, format 2): everything the home is, a line each, streamed both ways, with its history when asked and no secret in it, beside `/export` rather than in its place. Bringing one in matches devices by their hardware (the same module, and its id there or an address that names the hardware anywhere: a Zigbee address, a MAC address, a serial number) among the free devices here, keeps the package's ids where they are free and translates the others as it reads, brings people without a sign-in (matched by user name), and writes the home in one transaction of `home.db`, after which the core restarts to load it. A device whose hardware is not here waits for it under its id (A35) and is linked when the same hardware joins or a new one is put in its place. One home is restored from a backup by the backup's `home.db` alone, history never rewound, other homes untouched; of an occupied flat only its fixtures. The first home moves only with the whole installation, by its backup ([API](contracts/api.md#moving-a-home)) | a family's garden flat gets a machine of its own and a resident takes their flat to their new house with no rule edited (4); one format and one reader are less to keep right than two (1); read and written a line at a time, a home with years of statistics moves through a machine with little memory (2); the home is loaded by the code that loads every home at every start, so nothing is half applied in memory (1); radio networks are the installation's, so a home's devices are paired again on the new machine and found there by their address (4) | a backup cut to one home (a backup carries every home and the radios' keys); `/export` grown into a package (it is held whole and would change what its format 1 means); rewriting every document to ids made here; applying the home to every part of the running core as it is read; rewinding a home's history from a backup (it would lose what happened since) |
| A43 | Energy use and its cost are worked out by the core, per device part, by each part's role in the home (grid, solar, battery and charger asked once and never set silently; gas, water and heat and every other consumer by their capabilities), measured and estimated apart, and stored per closed local day of each home (a document per day with its summary, and the home's 5-minute profile, beside the hourly statistics they are made from, and made again from them when what a day rests on changes); the running day is worked out from the hourly statistics when asked, its closed hours' 5-minute rows read once and kept in memory folded; an estimate is a person's typical power for a part with no meter, applied to the hours it was on, which the core keeps per hour from its changes; each hour is priced by the home's tariff in force then (fixed, time-of-use, or a device's hourly price through a formula), and a standing charge is spread per local day ([Energy](#energy)) | one answer for every page and every client, with no second copy of the arithmetic in the UI (4); a year reads 365 small summaries rather than every part's hourly rows, so it opens fast on the smallest hub, and a day's profile and peaks outlive the 10 days of 5-minute rows, while the hourly rows, kept without limit, stay what a day is made from (2, 3); keeping the time on rather than energy lets an estimate set or corrected later count for the past, and a varying price needs energy per hour (4); a part's time on costs a small accumulator in memory and a row only for the hours it was on, worked out from changes that are recorded anyway, with no polling (2, 3); estimates mixed with measurements would be trusted as measurements (1); a role guessed in silence (a grid meter counted as a consumer) doubles a home's total, where one question settles it (1) | the costs added up in the UI from each meter's series; a year summed from every part's hourly rows on each request; estimated energy written as a value of its own (it could not be corrected afterwards); an estimate for every lamp turned on by itself; a timer per lamp to count its energy |
| A44 | A spoken clip reaches the home's speakers through the core: the module whose voice made it serves it on this machine's loopback address, as a camera serves a still picture, and the core gives each clip an address of its own on its listener (`/clips/<token>.mp3`, 160 bits, for 10 minutes, answered only to the home network), passes a speaker's request on to the module's address as it is read, byte ranges included, and gives the players that address | the network keeps one way in, the core's (security); modules keep listening on local sockets only, so no module needs a port or a right on the home network (security, 1); the core holds no clip, only its address, and passes at most four on at once (2); a speaker fetches with plain HTTP and ranges, which the module's server answers (4) | the module serving clips on the home network (a listener and a right for every module that speaks); clips sent in frames of the module protocol (a frame is at most 1 MiB, and the core would hold them); the core fetching and keeping each clip (its memory, for up to 2 MiB a clip) |
| A45 | A group of people sits inside one other group of its home at most, four levels deep at most, as a tree: a person in a group is in every group around it as well, and what they have is worked out from all the groups they are in, directly or through an inner one, by the rules for several groups (the widest right, protected kinds when any gives them, weekly hours and the home network only when every group has them, living here when any says so); a group made inside another starts with the weekly hours, the home network only and the role that hold there. Moving a group, inside another or out to the top, is a change of the group, checked by the core: never inside itself or a group inside it, never deeper than four levels, the home keeping an administrator at all hours and Hosts someone in it. Removing a group puts its own people in the group around it with its rights as their own, and moves the groups inside it up a level with its rights and its living here added to theirs, so that nobody gains or loses anything ([API](contracts/api.md#groups-of-people)) | a household's groups follow how people speak of them (the children, among them the teenagers who may open the garage) without the same rights repeated in every group (4); one rule for several groups and for groups inside groups, so that anyone can follow why they may do something, and nothing inside takes a right away (security, 1); what a person has is still worked out when a group changes, never per request, and a chain is at most four steps (2, 3); a group removed never takes anything from anyone, as before nesting (1) | a group inside several others (a net in place of a tree, with people coming in by several ways); an inner group that takes rights away (the result would depend on the order); the limits of the groups around holding for an inner group whatever it says (it could never give more, as a second group can); any depth; the groups inside a removed group going with it |
| A46 | Each person's main menu is theirs, kept by the core so that it follows them to every browser: the items they hide, their order, and whether it starts folded to the side, which its fold button sets; a computer, a tablet and a phone, told apart by the browser's width, share one menu until the person gives a kind of screen its own items and order. Administrators decide what each menu may hold: items left out for everyone in a home, administrators too; menu presets, which hide main menu items, Settings sections and the home screen's Edit and "More options" and are given to groups and people of a home, a group's for everyone in it and in the groups inside it; and items turned on or off for one person. The most specific wins: what is set for one person over presets and everyone's setting. The person's own choice only hides more and orders. Settings and its Menu section always show. The ids are the web UI's, checked only for their shape. None of it is a right: nothing is refused because a menu leaves it out, and a page left out opens from its address ([API](contracts/api.md#menus-and-presets)) | a household's menu fits each person (a child the home and the plan, a wall tablet no Settings) without a second set of rights to keep apart from the first (1, 4); each person puts first what they use most, and a phone's few places hold what they use on a phone (1); chosen once, it follows the person to every browser and every screen (1); an administrator leaves an item out for everyone at once and turns it on for the one person who needs it, without a preset for each exception (1, 4); one rule anyone can follow, with nothing to weigh (1); the core keeps only short lists of ids, pushed when they change (2, 3); a new page of the UI needs no change of the core (4) | a person's choice that shows what a preset hides (a preset would be only a default); a person bringing back what administrators leave out; a preset that shows what a person hid; hiding as a right, with addresses refused (the rights already say what anyone may do); the menu kept in each browser (set up again on every screen); the kind of screen chosen by a setting in each browser (set again in every browser, and wrong once a window is resized); administrators turning an item on for a group (a second way to what a preset does, with groups to weigh against each other); administrators' choices for each kind of screen (four lists to keep for each choice, for little); one preset per person (each of their groups may bring one) |
| A47 | Lighting that every home wants alike is the core's, not a rule's. Adaptive Lighting is one setting per home naming the places and lights that follow; the colour of the day is a half sine from the home's sunrise to its sunset (the level, when chosen, one across the night), sent in steps of 100 K and 5 % at the exact moments they fall, at least 60 s apart, only to lights that are on; on the one command path a light being turned on is sent the colour first, and a colour (or followed level) from anything else pauses that light until it is turned off; its colour and level keep to quiet hours as a rule's do; its pauses are in `state.db`; its steps are not in the activity log. Room Lighting is an automation of its own kind, one per room, set on one screen and run by the core: sensors that turn the lights on or only keep them on, lights, a level per period of the day or none, an off time, a light level, a hold; one exact timer per room for the next of the lights going off, a hold ending and a period beginning; a change by hand (a person, a document a person ran by hand, the light's own switch) holds it at least the hold time and then until the room has been empty for the off time; each thing it does is a run with why, kept with the hold in `state.db`, and its commands carry the run as their cause | it has to act before a light comes on, which only the command path can (1); one timer per home whatever the number of lights, and nothing at all when none follows (2, 3); a pause that ends when the light is turned off needs no setting and is what people know from Apple Home (1); a log line per light every few minutes would bury what people did (2); a hold across runs and an off time over several sensors make a rule nobody reads, and its story would explain the rule's machinery rather than the room (1, 4); one timer and a few readings per room, nothing between changes (2, 3) | a rule or a recipe (it cannot act before a light comes on, and would run once per light and step); waking every minute to look at the sun; a pause for a set time; a log entry for every step; for Room Lighting, rules made from a recipe (no blank takes a list of sensors or a light sensor that may be left out, and a hold needs state across runs) and a timer that looks at the sensors every minute |
| A48 | The home has one mode at a time, Home, Away, Night or Holiday, that every rule can use: a trigger when it changes, `home_mode()` in any expression, and a step that sets it. HomeSM works it out by itself from what it knows (Holiday while the home is on holiday; Away while nobody who lives here is home; Night while everyone at home is asleep, or in quiet hours; Home otherwise, each source switchable); a person chooses it on the home screen, and a rule's step sets it. The later change wins: a mode chosen by hand or by a rule holds until the mode HomeSM works out by itself next changes, then the home follows that one again; Holiday is the holiday itself, set with its days, and while it lasts nothing else changes the mode; a person sets the holiday, a calendar's event of at least one night for every resident suggests it to those who may configure the home, and a home that opts in lets such an event on a trusted calendar set it by itself, with a notice that undoes it; the holiday then follows its event, and a rule never sets it. The four are fixed; a later format may add one, and a home's own states are helpers. The settings go with the household's, the mode is kept in `state.db` beside it, and each change for 400 days (`mode_change`: the home, the moment, the new mode; the hourly purge keeps each home's newest older row, which says the mode at the start of the 400 days; a home with no row yet gets one from its mode's own start when the core starts, so a holiday under way counts), so the energy's usual leaves out the days a home spent in Holiday or Away; a moment before a home's first row counts as neither ([API](contracts/api.md#the-homes-mode), [rules](contracts/rules.md#when-triggers)) | one switch reads better than five conditions on presence, holidays and quiet hours in every rule, and people know it from other systems (1); it is worked out from presence, never a second truth, so a home whose people are followed needs no rule to set it (1); "the later change wins" is the rule presence already follows, and a hand-set mode that never ended would leave the home in Night all day (1); one value in the household's state and the timers presence already keeps, pushed, nothing polled (2, 3); a mode changes a few times a day, so its record is at most a few thousand small rows a home, written once a change, and costs the flash nothing (2, 3); four fixed modes keep rules and recipes portable between homes (4); a family trip is already in the family's calendar, and one question when it is saved is the holiday people forget to set (1) | modes a person names and adds (rules and recipes would not carry between homes; helpers hold a home's own states); a mode set only by hand or only by rules (it would be wrong whenever a person forgets); a hand-set mode that holds until set again; Holiday as a mode apart from the holiday (two truths of one thing); the holiday set by any calendar's event or by a rule (whoever may write an event, in an account too, would empty the home) |
| A49 | Hunches: rules suggested from the home's habits, found by counting in the activity history the core keeps, with no AI: the same command by a person at about the same time on most days, a command soon after a person comes home (after dark, or at any time), a light usually off by a time at night that is still on 30 minutes after it. They are worked out once a night at 03:30 home time on the writer thread, from at most the last 14 days and 100,000 entries, with every threshold written down (5 days or 4 arrivals at least, 70 % of them; a light off by its time on 80 % of 5 evenings); the surest 20 are kept per home; a light's is looked at once, at its time, by an exact timer. The same read counts what each person uses most at each part of the day for the home screen's "Often used now" (A54). A person who may configure the home sees them on the home screen and above the rules, and turns a light off now, makes a rule (the editor opens with it ready to save), says not now (7 days) or never for this one, kept by the habit so that it holds from night to night. Only what people did counts, never what rules did, and locks, alarms and the protected kinds are never suggested. Nothing leaves the machine ([API](contracts/api.md#hunches)) | a rule a person would write anyway, offered at the moment it matters, is the gentlest way into automation (1); counting needs no model, no internet and no account, and its reasons can be said in one line ("9 of 10 evenings") (1); once a night from files that are written anyway costs a few seconds of one thread and nothing in between, and a light's watch is one timer (2, 3); habits stay in the home's own files (privacy) | an AI model looking at the history (a cost, the internet and someone else's servers for what counting does); working it out as things happen (it would hold the history in memory, 2); suggesting what a rule already does, or locks and alarms; acting on a habit without a person deciding |
| A50 | Where people are in a room comes from sensors that follow them, such as a mmWave radar (the HLK-LD2450), as one part per person with `target_position`: across and ahead of the sensor, the speed, and the sensor's field and range; a floor's plan puts them in the room from the sensor's place and the way it faces. Positions are live only (`live` in the catalogue): a module sends a device's at most every 200 ms and the core passes them to each screen at the same pace, the latest of each value; they stay in memory, are never written to history, the activity log, `state.db` or a backup, and no rule names them; zones on the plan, true while someone is in them and worked out by the core for rules, are designed, not built ([capabilities](contracts/capabilities.md#peoples-positions)) | a dot that moves on the plan is what people asked for, and five positions a second, which the page eases between, look smooth (4); a radar reports ten times a second for each of three people, which would put dozens of rows a second into the history file and the activity log (2, 3, 5); where someone walked in their own home is theirs: no file that is kept or leaves the machine says it (privacy); a bound in the module kit and one in the core hold whatever a module sends (1) | positions kept in history like any reading (every walk stored: 54,000 rows an hour for one person at five positions a second); a value for each target on one part (a fixed number of targets); positions in rules (a rule started many times a second, with nothing kept to replay it); the module's own pace only (a module that sends faster would reach every screen at its pace) |
| A51 | The home screen is made of layers, one `Screen` document (format 2) each, merged in the browser: the generated screen, then the home's layer, then the person's. A layer holds only what it changes over the ones below: favourites, the status lines and the badges (each replacing the layers' below), cards added (each with an id of its own, kept wherever it moves), cards changed by their id (a device's card by the device's), cards hidden and shown again, and moves, each of a card, room, floor or page right after another or first; a move whose anchor has gone is passed over, so what it moves keeps its automatic place, and a device that comes takes its place by name among what nobody moved. Editing writes the fewest moves that give the order shown. The document does not depend on its owner (`home`, `person:<id>`, `group:<id>`, `panel:<id>`, A53), so a stack holds more owners in the same form. The core checks a layer when it is saved and never merges layers; it converts format 1 (a whole arrangement per person or home) when it starts, and one sent or brought in, keeping only what differs from the screen below: the fewest moves where it is sure every browser orders the list as it does and the owner sees every device, else what the old order named first, so the screen shows as it did ([API](contracts/api.md#the-home-screen)) | a person who moves one tile keeps a room that arranges itself and the home's later changes, and nothing copies the home's screen without a word (1); "Back to automatic" and "Use the home's" are dropping a part of a layer, and Undo is the layer before (1); the core keeps and checks small documents and does no work per view (2, 3); new owners and per-screen layouts are additions to the same document (4) | a whole arrangement per person (the first change freezes the room and copies the home's); merging layers in the core for every view; moves by position (a new device or a removed card shifts every one after it); a second document for groups or panels beside the screen |
| A52 | The home screen's editor has two depths of one editor, chosen with one switch, "More options", beside Undo in its bar: off until the person turns it on, and theirs, kept by the core with their menu (`Menu.more_options`) so that it follows them to every browser. On, two cues say so (the switch and "Editing with more options") and the editor offers more: conditions that combine (all of, any of; one inside another at most, 5 tests in all) with the time and days, the home's mode, the person or a group looking and the kind of screen, for cards and for a room's or floor's section, a page and each badge; the filter card, with "Make it fixed"; what a tap and a hold do; a place's status line; a graph of up to 4 values of one quantity; the filter card in the gallery. It changes only what the editor offers, never what a screen shows or what anyone may do. Each card's sheet ends with "More options for this card", which turns it on and scrolls to the card's extra group; while it is off, everything set up with it is said in one sentence where it is, and a change made without it keeps it. The browser works out conditions and filters from the live model it has, a time by one timer set to the next moment one changes; the core checks the document when it is saved. A feature goes into More options when it affects other people or screens, combines conditions, makes the layout fill itself, or needs words such as "filter" or "screen type"; anything else is simple. Technical details are a choice of their own, "Show technical details", per person beside the menu, and the home screen never reads it ([API](contracts/api.md#the-home-screen), [web UI](development/ui.md#the-home-screen)) | named by what it adds and scoped to one editor, the switch has none of the traits that made a global Advanced mode fail elsewhere: hidden in a profile, set per device, named after the person's skill, gating unrelated features, used in place of rights (1); most edits need none of it, so the simple sheet stays short and a household member is never shown conditions and filters (1); a sentence and a kept setting mean a card made with more options stays editable by anyone (1); conditions and filters worked out in the browser, and one timer for the time, leave the core no work per view and nothing polls (2, 3); every later feature goes into one of the two depths by one test (4); the parts it adds load only while it is on (5) | a global Advanced mode for the whole UI; a switch kept per browser; a switch that changes what the screen draws or what anyone may do; settings that exist only with the switch and are lost by a simple edit; separate simple and advanced editors; conditions worked out in the core; conditions as free expressions or text |
| A53 | Screens for others and for wall panels, for administrators in the editor with more options. A layer may be the home's, a person's, a group's (`group:<id>`) or a wall panel's (`panel:<id>`), the same document whoever owns it. A person's screen is the generated screen, the home's layer, the layer of one group, and their own: the group an administrator chose for them (on their page, "Follows the screen of …", or none), else the first of their groups, in the home's order of groups, that has a layer; group layers are never merged with each other, and a choice goes when the person leaves its group or the group is removed with its layers. A wall panel the core knows is the generated screen, the home's layer and its own; it has a name, a start (the home screen, a page, the Plan page, the Calendar tab, the Energy page), a clock shown large once nobody has touched it for two minutes (small over the home's photos, when it has some; faint red on black at night, when the screen is dimmed), and may have a PIN of 4 to 8 digits, kept hashed as passwords are, which leaves panel mode on that browser only, signs no one in and gives no right; five wrong ones in a row and the panel waits a minute; holding the lock and signing in always works. The panel mode kept in a browser stays the way in; a panel follows changes to itself and its layers through the topic `screens`, and what a card's tap or hold opens shows over the panel's screen, closed by Back or a tap outside. A layer may hold a layout of its own per kind of screen (phone, wide, panel), which that kind uses in place of the rest, made by "Use its own layout here" as a copy and the same as the others until then. "Edit the screen for…" a person, a group, a panel or everyone, and "Copy from…" another's layout as one step of Undo; ready-made pages are built from filter cards (a floor, security, energy, batteries). Moving a home out and in, restoring it from a backup, the record of changes and its undo, removing a group or a panel and replacing a device know every owner. The core answers every layer a screen needs at once and never merges them ([API](contracts/api.md#the-home-screen), [wall panels](contracts/api.md#wall-panels), [web UI](development/ui.md#the-home-screen)) | an administrator builds a child's, a group's or a hallway's screen from their own phone, and a household that does not configure anything still gets screens made for it, which is where other systems lose most of their household (1); one group's layer at most and a chosen order keep what anyone sees predictable (1); a wall panel needs no account of its own and no password to leave, and a PIN that only leaves panel mode can be told to a household without giving a right (1, security); a layout per kind of screen keeps a phone's and a panel's muscle memory apart without a second document (1, 4); layers are kept and checked, and merged in the browser, so the core does no work per view (2, 3); every owner is the same document, so moving, restoring, undo and replacing devices need only know its name (4) | merging the layers of several groups; a wall panel as a person with an account; a PIN that signs someone in or gives rights; a second screen document for groups, panels or kinds of screen; a layout kept per browser; layouts that differ by kind of screen from the start (people would arrange each one twice) |
| A54 | The home screen at a glance. **An alerts strip** above the home's status line, shown only while something is wrong, at two levels: an Alert for an alarm going off, water, smoke or carbon monoxide; a Warning for a device that does not answer once it has not been heard for 10 minutes (with since when it was last heard), one that left its network, a low battery, a module that stopped, and, for someone who may configure the home, a rule that keeps failing (rule health: it no longer checks, or most of its last runs, two at least, ended in an error or with problems); each item opens what it is about; the badge `alerts` turns it on or off. **Cards** of energy (the power now; wide, today's energy and cost; large, each of the last 24 hours, one `/energy` read when shown and again when the next hour begins), the clock and date (the home's, or up to 8 places, each with a label of one's own such as "ZH:", how far ahead or behind the home it is and on which day, day or night from the sun at the zone's main place), and what happened (the activity log's last entries, then its topic). **Often used now**: a row after the favourites of what the person uses most at this part of the day (morning, afternoon, evening, night), up to 4 on a phone and 6 on a wide screen, the favourites left out and never moved; worked out once a night in the hunches' read of the history (A49), per person, kept in `state.db`; off by default, and offered once when the person has 14 days of activity. **Rooms as cards**: each room a room card that opens its page, offered once in a home of more than 12 rooms and never switched by itself. An offer's answer, yes or no, is kept in the person's own layer (`often_used`, `room_cards`), so it is asked once ([API](contracts/api.md#the-home-screen)) | "is something broken?" and "what is the energy doing?" are what a household asks the screen first, and a strip that is there only when something is wrong is seen without being stared at (1); a device dropping out for a moment, or one heard an hour ago, is no alarm, and 10 minutes said with since when is (1); counting once a night from a read the hunches make anyway costs nothing by day and keeps no model of anyone, and the row's choices come from the home's own files (2, 3, privacy); people find what they pinned where they left it, and a layout that changes by itself loses their trust, so a row of its own beside fixed favourites, and a change of layout that is offered, never made (1); each card loads when first shown and the strip, the row and the offers load only when they show, so the first load grows by 3.4 KB (5) | an alerts badge among the others (it hides what matters among what does not); an alert the moment a device misses an answer; counting use as it happens or with a learned model (memory, CPU, and a profile of each person); favourites that reorder themselves by use; rooms switched to cards when a home grows past a number |
| A55 | Lists are what a household opens first, so they are built on trust before features. A list has a kind, `shopping`, `todo` or `chores`, chosen when it is added and changed on its page, which chooses its view; each home has one default list per kind, the one chosen or else the first added of that kind, which rules, assistants and chats use when no list is named, and they answer with its name. Every item keeps who added it and who ticked it off: a person, a wall panel the core knows by its name, or a rule, routine or scene, shown small. Adding never makes a second item of a text (trimmed, in any case): adding one the list holds to do changes nothing, one ticked off is put back to do in its place, one it remembers comes back as a new item. What it remembers is a table on disk, one row per text with its section, its last quantity, how many times it was ticked off and when last; an item ticked off folds into it after 7 days, or at once at "Remove what is done" or when removed, at most 2,000 rows a home, the least recently used going first, and the 500 items of a list count only what is not folded away. A tick, a removal and "Remove what is done" answer an undo the core keeps for 30 s, 64 at most, with all it needs: the item before the tick, the items removed in their places, the remembered rows before. Items have a manual order, positions with gaps (a move writes one item; the list is numbered again only when a gap runs out); open items are shown by it, done ones below with who and when. A change carries when it was made, so one sent late applies cleanly: a tick always counts, an older change to the text or due date does not undo a newer one. The phone app keeps a copy of the lists its person may see, with or without a licence: refreshed each time it reaches the home's machine, read and changed in the shop without a connection, its changes sent with when they were made once the home's machine answers again; with a licence the lists stay live away from home too. To-do lists and chores add to an item a repeat in place (an RRULE that `homesm_ical` reads, from the item's due date, or a time after it was done: a tick records who and when and moves the due date to the first one after both the old one and today, never copying the item), Important, an icon or emoji and a part of the day, all in the item's document, and a note of 500 characters on disk only; who an item is for is one field of every kind of list: anyone, the first tick counting; one person; or several, who on a to-do list or a list of chores each tick off their own share of one item, while on a shopping list it is bought once. When an item falls due (a date at 09:00), a reminder goes to the people it is for, else to whoever may change the list, one per person and list in each person's language, silent during quiet hours as a rule's are. Today and Mine across lists come once from the core and then from each item that changes, which the browser sorts; a list of chores shows today's by part of the day with each person's progress, celebrates a person's last chore of the day, and on a wall panel asks who did it. Rules have `add`, `mark_done`, `reopen`, `remove` and `clear_done`, and the events `item_added`, `item_done`, `item_removed` and `item_due` with the text and who. A shopping list groups its items by sections of its own, in the order of a walk through the shop, each with an icon and a colour, never two of one name; until it changes them a list has the usual twelve, kept as nothing and named by the UI in each reader's language. The section and quantity an item gets come from what the household chose before (the remembered row), else from a starter word list of the person's language in the browser, else none ("Other"); quantities, dates and people are read out of what is typed in the browser and shown as chips before saving. "I'm going shopping" is a trip of one shopper per list, kept with the list: the people the shopper chooses are told once, and what others add until it ends (by the shopper, at the last item ticked off, after 3 hours) is told to the shopper alone, with `trip_started` and `trip_ended` for rules. "More options" (A52) adds what a household that looks for depth sets up and everyone sees: an item's steps (one level, 20 at most, on disk, memory holding how many and how many are done; a repeat starts them again), tags, "show it N days before it is due" (to do and counted all along, out of the list's view and Mine until then), stars for a chore that whoever ticks it off earns (and loses with the tick), people taking turns at it, by the calendar (a day, week or month each, passed at the home's midnight on the lists' one timer) or each time it is done, whose turn it is being who it is for, a price in the home's currency with the list's running total, and a photo made in the browser as a person's picture is, a file of the data folder, 200 a home, which goes once its item has left and its undo has passed; a list's stores, each with its order of the list's sections, one chosen when a trip starts; saved views of the list, by whom an item is for, its tags and when it is due, worked out in the browser; rewards for the list's stars, asked for by those who have them and given or not by someone who may configure the list, each told in their language, each person reading their own stars and requests and someone who may configure the list everyone's; and templates kept with the list on disk, a packing list or a week's cleaning, which fill a list as the add field does, never twice and bringing back what is ticked off, the UI adding a few of its own in each language. A Simple sheet says in one sentence what was set with them, and a Simple edit sends only what it changes ([API](contracts/api.md#lists-kept-in-homesm), [capabilities](contracts/capabilities.md#lists-and-this-machine)) | items that vanish, duplicates and deletes that cannot be undone are what make households give up on a shared list, and a ticked item that comes back when typed again settles duplicates for good (1); who did it is what a core that knows its people can show and phone apps cannot (1); open items in memory and what is done and folded away on disk keep the core's memory to what is in use, and the add field reads what is remembered once, in the browser, so typing costs the core nothing (2, 3); an undo in memory for 30 s is a few items, never a history to keep (2); positions with gaps write one row per move (3, 5); a kind and a default per kind are what assistants and chats need to put "milk" on the right list and say which (1, 4); fields that later phases add go into the item's document, so they change no table (4); a repeat in place and one item for several people keep the list as long as the household's jobs, not their history, and a repeat is the calendars' tested reader, not new code (1, 2); a note on disk costs memory only when read, the to-do fields only for the items that have them (one pointer otherwise) (2); the browser works out words, Today and Mine and the celebration, so the core adds one look per reminder moment to the timer it has (3); reminders to the person concerned, in their language, are what make a chore list work without nagging everyone (1); sections held per list in the core can never be made twice by two phones, and the household's own choice beats any word list (1); an item's shopping fields in one box cost an item without them a pointer, the usual sections cost nothing, and reading what is typed happens in the browser (2, 3); a notification only on a deliberate "I'm going shopping", never on every edit (1); More options' fields are in the item's document, one pointer for an item without them, steps and photos on disk and read when asked for, templates read only when used, so depth costs memory only where it is set up (2, 4); a photo as a file keeps `home.db`, which is read at start, as small as before and costs the core nothing until a page asks (2, 5); rewards a parent gives and turns that pass by themselves are what chore charts sell, here on the machine the household already has (1); a child who reads only their own stars is never invited to compare them with a brother's or sister's, while the parent who gives the rewards reads them all (1); store orders keep one list for every shop rather than a list per shop (1); the shopping list is used in the shop while HomeSM is free at home, so the phone's copy works there without a licence, and what a licence adds is the list kept live, an item added at home showing up in the aisle (1) | duplicates allowed; a permanent "Remove completed"; ticked items kept for ever in memory, or removed with nothing remembered; a history of every change to undo from; renumbering every item on each move; one list for everyone; the kind as the device's kind (it would change the device's tiles and rights); guessing a person's list from the words they type; a copy of an item per repeat or per person; repeats counted (COUNT), which an item repeating from its own last time cannot keep; notes held in memory; a reminder at midnight for a date; reminders to everyone for an item that is someone's; sections made by each phone, or a home-wide catalogue of products; telling everyone of every item added; steps and photos in memory; photos in `home.db`; a list per shop; stars counted from a history of ticks; templates as lists of their own that would be devices, tiles and memory; saved views across lists, which would need a home-wide store that a list's document is not; lists away from home only with a licence |
| A56 | Where people and things are, for the moment only. **Places** come from device parts that know where they are (`location`: a tracker, a mower; a car's `vehicle`), live as a radar's positions (A50), so a car keeps no trip history, and from a person's own phone: the web UI while it is open, on a secure page, once the person lets their phone say where they are (`own_location`, theirs alone) and the browser was allowed, after 50 m, at most every 30 s and every 5 minutes while it stays; the phone app sends the same request (`PUT /people/{id}/location`) at a zone's edge. The core holds the latest place of each in memory, never in history, the activity log, `state.db`, the record of changes or a backup; a person's own place counts for 15 minutes. **Zones** (the UI's "places") are circles with a name, an icon and a radius, the home's own around its place and up to 32 more, one document of the home in `home.db`; they are the home's, set by those who may configure it, and a person has none of their own; a place is in the smallest circle that holds it and that it is accurate enough for, and stays in one until it is out of it by its accuracy, 30 m at least. **Presence**: a place source is home in the home's circle and away out of it, with the other sources by A39's rule; a person's zone while they are not home is their latest place's ("At Work since 8:02"); coming into a zone and leaving it fire the `presence` triggers of that zone, first and last counted among those known, and `person_at` reads it, in the rule editor's words in every language; neither is written, and a first zone after a restart is not a change. **Who sees what**: whoever sees a person's presence sees them on the map while their `on_map` is on (theirs, as tracking is), which it is by default, as nothing shows until a source with a place is linked or their phone shares; a device with a place, whoever may see it, a person's source as the person; the zones, those who live here. **The map** is under People (People › Map), not in the main menu, for everyone who signs in, with what they may see: the circles, the people as their avatars and the things by their icons, and beside it on a wide screen, under it on a phone, the people and things in words and the places; those who may configure the home add and change places there, the exact size and the coordinates with More options (A52). It uses the tiles the core fetches ([maps](maps.md#people-and-places-on-the-map), [API](contracts/api.md#zones-and-the-map)) | where someone is belongs to them, and "At Work" or a rule needs a place of the moment only, so nothing kept says where anyone went, and a backup or a disk holds no trail (privacy); a car's or a tracker's place reported now and then would fill history with a trail, so it is live as a radar's (2, 5); one capability for any device with a place and one request for any phone, so the phone app, a tracker's module and a mower are additions with nothing new in the core (4); a place is worked out once when it comes, against a few circles, with a margin at the edge: no polling, no timer, a few bytes a place (2, 3); circles with names are what households know from their phones' apps, and "At Work since 8:02" reads better than coordinates (1); only a browser that was allowed, on a secure page, while it is open, so a laptop at home never says where its owner is (1, security); zones reuse presence's rule and triggers, so a zone is one more place a person arrives at (1, 4) | places kept in history like any reading (a trail of every journey); the phone working out "arrived" and "left" itself (the core could not draw the map or add a zone without every phone learning it; the phone's geofencing only wakes the app at an edge); zones as places of the home's tree (they would hold devices, rights and rooms' pages); a map server or a map file of the home's own; places of a person's own; the map as an item of the main menu; being on the map off by default (nothing shows before a source or the phone gives a place, and each person turns it off); a leave delay for zones (the margin does it); zones in the presence history; a browser following its person while hidden or in the background |
| A57 | The rain radar is a national weather service's own radar pictures, passed on by the core as they came: a WMS that draws them in Web Mercator for any area (DWD, NOAA's NCEP, ECCC's GeoMet), or a picture of a known area with a list of the last ones (ARSO). Each home takes the first source whose area in a table holds its place, unless a setting chooses one or turns it off; a place no source covers has no radar, and its forecast stands in. One picture of the home's area (about 440 km across) per radar picture, the last two hours one for each 5 minutes, fetched only while a browser shows it or a rain radar device reads it, kept in `map-radar/` (8 MiB, 3 hours) and in the browser, its address naming its source and area; the browser plays them over the map. Rules see rain through a rain radar device a person adds (one a home): with each new picture the core reads the pixels of a 64 × 64 picture of the 50 km around the home, row by row, and sends whether it rains within 2 km and how far the nearest rain is, up to 25 km ([maps](maps.md#rain-radar)) | pictures need no decoding, projecting or new library in the core: the core passes bytes on and keeps them on disk, as it does map tiles (1, 2, 3); one picture of one area per radar picture, fetched only while someone looks or a rule needs it and shared by every browser of the home, costs the service and the home's line little and the core nothing while unused (2, 3); national weather services keep their open data running and allow its use in a product (1, 4); another source is a row in a table (4); a 64 × 64 picture once a radar picture is the cheapest way for rules to see rain arrive (2, 3) | RainViewer (for personal use only); a radar server of our own to host, such as LibreWXR, or one in HomeSM Remote Link, also as a paid service for the places only raw data covers (no private map option; a cost per home); EUMETNET OPERA's and national services' raw HDF5 decoded and projected in the core (4.4 MB to fetch and 67 MB as numbers a picture; the HDF5 library); tiles per zoom (dozens of requests per picture and a gap at every zoom); browsers reaching the services themselves (the home's browsers reach only the core); a rain radar device in every home unasked (fetching around the clock for no one); RADOLAN's binary and its nowcast decoded for "rain in N minutes" (the nearest rain's distance says it without) |
| A58 | A home's own web server keeps search engines and other crawlers out, always, with no setting: every answer the core gives a request carries `X-Robots-Tag: noindex, nofollow, noarchive, nosnippet, noimageindex`, added in one place, where an answer leaves the core, after every route; `GET /robots.txt` answers anyone `User-agent: *` and `Disallow: /`, and the same to the crawlers that collect pages to train AI models (`User-agent: __usage_ai-training`), from the core itself and never from a file; the pages carry the same in `<meta name="robots">`; a request that arrives through the relay and whose user agent names a known search or AI crawler (the list `contracts/crawlers.txt`, built into the program) is answered `403`, except `/robots.txt` and the endpoints for AI assistants; every answer carries `Referrer-Policy: no-referrer`; a path that is neither a file of the web UI nor a page its router draws (the core's list of them, which a test compares with the router) answers `404` ([API](contracts/api.md#search-engines)) | the name of a home's public address is no secret, as every certificate is published in public logs, so crawlers reach it, and a home that a search engine lists is found by people who look for homes to attack (security); a page that asks for a password, and what lies behind it, is nobody's to list, keep or show (privacy); one place that every answer leaves through means a route added later cannot forget the header (1, 4); a constant header per answer and one small route keep nothing and work nothing out (2, 3); nobody wants their home in a search engine, so a setting could only ever be turned on by mistake (1); a crawler that says who it is and fetches all the same is refused by the home, the only place that can: the relay passes bytes it cannot read (security); a link that leads out of a home's pages tells no other site the home's address (privacy); an address the home does not have answers `404`, so a scanner that tries addresses learns nothing from the answers and no invented address shows the home's page (security) | a setting that lets search engines in; refusing crawlers on the home's own listener too (nothing on the home network is a crawler, and a tool of the person's own could carry such a name); the header added route by route; a `robots.txt` among the web UI's files (missing where the UI is not installed, and replaced with them); `robots.txt` alone (it only asks crawlers not to fetch: what fetches an address anyway, an archive or a link preview, reads the header); the header alone (every crawler then fetches the pages to read it); the web UI's page at every path that is no file (every address under a home's name would answer `200`) |
| A59 | A public demo is the real program in a mode of its own, `homesm --demo`: a simulated home that anyone opens without signing in and no one changes. **The door** (`demo/door.rs`) stands in front of all of it, outside every other layer of the core's service but the one that puts the headers on: a request without a pass is given nothing, whatever its path, and what is open is named one by one (`/robots.txt`, the health address, the door's own). A pass is a signed cookie for a browser that solved a challenge: numbers whose SHA-256 with it start with zero bits, about a million hashes, found by a page of the core's own. With `--demo-password` the door also wants a password: two words and a number, another every week, worked out from a random key that the server made and nobody knows; a demo whose key cannot be read does not start. The demo's website (`--demo-site`) shows it: a visitor's browser asks the demo for it, for the same work, and no other site's page is answered. The door's page names the version that runs, and says whether it is the newest by a file that whatever keeps the server up to date writes (`--demo-newest`, `demo/door/newest.rs`): the demo asks no service, and says nothing of it when nobody has looked lately. It is there unless `--demo-open` takes it away, and in no other home. The signing key is made at every start; with a password the passes' own is worked out from that key, so that they outlive a restart and end with it. **The guest.** Every request is a guest's, answered as the demo home's first resident, an administrator, so that every page is shown; no credential is read. In a story's home a cookie names another of the people the story offers, and the answers are that person's, by their rights; hours in them are judged at the next moment they open. **One rule** (`demo.rs`) says what the demo refuses, with one problem code, `not_in_demo`: every request that is not a read, on every route, and the few reads that would hand out the machine's network addresses or the home's data as a file. It is asked where requests come in, before any right is looked at: by a layer over every route of the core's listener, which covers a route added later without naming it, and by the MCP server before a tool runs, since its transport is one `POST`; a tool runs only when its definition marks it as reading. The event connection carries no request that changes anything. The MCP transport, and the rule editor's check of a document and, in a story's home, its trial on the days before pass because they keep nothing. **What may be tried** (`demo/tried.rs`), in a story's home: commands of a short list to simulated devices of a short list of kinds, one by one, by room or by group, and scenes that hold nothing else. No text passes, and what goes on to the route is written anew from what was judged; the person's rights are judged there as ever. The home is put back a while after the last thing that was tried, and at the latest ten minutes after the first, by the story's scene and by the simulated module, whose devices go back to their plans. What a person or a scene did leaves the activity after ten minutes, so that a day of visitors adds little to a folder that a public demo keeps in memory. **Nothing but the simulation.** Only the simulated module starts; the others are listed as not available. The core reaches nothing outside its machine but, where `--demo-map` names it, the one service its map's tiles come from, which a public demo asks through its own server's proxy: the address search and the rain radar are closed where they are sent, and no link to another home exists or can be made. The machine it runs on is a device as in a home, with its load, memory, storage and temperatures, but nothing says which machine it is: not its name, its model or the version of its system. **The home** is made when the data folder is empty, as the API's own requests: from a story, a folder of files shipped beside the program, or, where there is none, from a small description inside it (the first run, the rooms, the simulated module's demo home, people, rules, a scene), with its history written for the two days before; an emptied folder comes back the same. **A story** is told moment after moment: the program opens its core in the past and sets its one clock (`homesm-base`, `time.rs`) forward from each moment to the next, once nothing is under way, so that everything it writes has the time it happened at, and each request is one of the household's people. The rules start by themselves only on chat meanwhile; a run the story tells starts as its trigger would have, through a function that no route leads to, with the simulated devices put at that moment. The clock is the machine's again before the listener answers anything but that the home is not there yet, also when the making failed. The past the devices would have written, a year of energy and ten days of readings, is written at the end (`demo/past.rs`). **The folder** is marked in `home.db`, and the mark is the first thing a demo writes there, as a `home.db` put in place whole: `--demo` starts only on an empty folder or a marked one, and a marked one starts only with `--demo`. The mark says that the home is being made until it is finished; a start that finds it so (HomeSM was stopped, or could not start) empties the folder and makes the home again. A story's home whose folder grew past 100 MB is marked in the same way, at a quiet moment or at 150 MB at the latest, and the program starts itself again as after a restore (`demo/anew.rs`): it is made anew, and whoever is there is told to wait. A demo takes its port before it touches the folder, and has no safe mode: failed starts are not counted towards one, and `--safe-mode` is refused with `--demo`. **Other languages.** The home and everything the core says of it are English; the story's folder may hold its texts in other languages (`demo/texts.rs`), which the core only hands out, by language, behind the door. The web app puts them in the place of the English where answers and events come in, by the field they stand in, and the English back into what it sends; it loads that part only in a demo whose story has the language shown ([UI](development/ui.md#a-demo-told-in-another-language)). **The visitor's city.** The home is in London for the core; a visitor may choose another city, and their own browser shows the home there, with that country's money, temperatures and public holidays. The core only searches the list in the story's folder (`demo/cities.rs`), before the door too, because its page asks; the choice stays in the browser, and the clock stays London's, since the story is told by it ([API](contracts/api.md#the-visitors-city)). **Limits** are for all visitors together: event connections, requests a second, and commands a second; each visitor has a part of the last, told apart by the last address the proxy before the demo named, which is believed for nothing else ([running](running.md#a-public-demo), [API](contracts/api.md#a-demo)) | a demo that is the real build cannot drift from the product and shows every merge in public (1, 4); a refusal in one place before routing cannot be forgotten by a new route and reads no rights, so a mistake in rights opens no change (1); the guest as an administrator shows every page without a second set of screens, and controls stay where they are (4, 5); a home made through the API is checked by the same code as a person's home and needs no second way to write one (1, 4); the mark in the home's own file travels with it, so a real home put into the folder is never opened to everyone (1); a mark written before anything else means the folder never holds a demo's home without it, so a start that failed, whenever it stopped, can be made again with nothing of a real home at risk, and a service manager's restart brings the demo back with nobody emptying the folder (1); the port taken first means a second start beside a demo that is still making its home empties nothing under it (1); safe mode stops the simulated module and can only be left by a change, which a demo refuses (1); a public server's kernel and model tell an attacker what to try (security); limits for all visitors together, because behind a proxy every visitor comes from the proxy's address (2, 3); a door inside the program closes every route by one layer, also one added later, tells its page's code apart from the app's, needs no second program to keep up to date and is the same on every machine (1, 2); refusing first and naming what is open means a mistake closes too much, not too little (1); work that a browser does unseen keeps out what reads the web in bulk without asking a visitor anything (4); a password that changes by itself and is told only by the demo needs no one's hand, and stands in no page that is read in bulk (1, 4); a home that has been lived in shows what the product is for, which a lamp and a room do not, and told through the API at the times things happened it is checked like a person's home and has a past in every part of it (1, 4); what may be tried is a list of what passes, by capability and by kind, so that a capability added later is closed until someone opens it (1); one home for all languages is made once, stays the same for everyone who looks at it together, and costs a language one file of texts (2, 3); words put in place where answers come in reach every page without a change to any, and a home that is no demo has none of that code (1, 4); a list of cities in the demo's own folder needs no address service and tells no one where a visitor is (security) | a fake backend in the browser (drifts from the product and is maintained by hand); a home for each language (28 of them to make, keep in memory and make anew); texts translated in the core as it answers (a second way through every answer of the real program, for a demo alone); an address search for the visitor's city (another service that learns what each visitor types); looking for a newer version from the demo itself (a public server's program reaching outside its machine); a guest whose rights only see (the UI hides controls by rights, and routes that ask no sign-in are not covered); a check in each route (one forgotten is a hole); a setting or an environment variable (turned on by accident for a real home); a sign-in that visitors share (a secret in public, and sessions to keep); a name and password that someone chooses and hands out (a person has to change them, and a website that shows them holds them in its pages, where robots read); a proof-of-work program in front, such as Anubis (it shows its maker's mascot to every visitor, and is a second foreign program to update); HTTP Basic authentication at the proxy (Safari does not send it with a WebSocket connection); a check of the browser by another company (it sees every visitor); limits per address alone (every visitor has the proxy's, and a forwarded header can be made up by who reaches the demo without one); a home copied from a prepared data folder (stale with every change of a format); dates written into the files' rows after they are made (a second way to write every table); refusing a folder whose home was not finished until someone empties it (a restart loop on a server nobody watches); a mark written once the core has opened its files (a stop in between leaves a home that looks like a real one); the machine's device left out (the demo would show less than the product) |
| A60 | The server side of Remote Link is a system of its own, apart from HomeSM: its design, its servers and its operation are kept in its own private repositories. What every home needs from the internet does not depend on it: HomeSM's update files are on GitHub, the channel files at an address of ours and the files of a release as GitHub Releases (A66), and the marketplace catalogue is published by the hosting of the marketplace's own repository, at an address of ours (A18) | a home's updates and catalogue must work without an account and without Remote Link (1); a release's files are served from where they are built (4); a catalogue published where it is merged needs no secret in a repository that takes strangers' pull requests, and its address is ours, so the host can change (security, 4) | updates or the catalogue served by Remote Link's servers |
| A61 | How Remote Link's servers are deployed is decided with them, in their own repositories (A60) | it changes nothing in a home | |
| A62 | Homes' addresses are under a domain of their own, `myhome-sm.com`, apart from the website and the account pages at `home-sm.com`; the examples in `contracts/` write `mybrand.example` and `brand.example` for them. No program has an address compiled in as its only choice | a home's page can never touch the cookies of the account pages (security); a report of abuse against one home cannot block the main site (1); a change of brand is one replacement of two names (4) | one domain for both; addresses compiled into the programs |
| A63 | A home gets the certificate of its Remote Link address itself, from a public authority, over the connection it opened outward; the key is made in the home and never leaves it ([the protocol](contracts/remote-access-protocol.md)) | who holds the key can read the traffic, so nobody but the home holds it (security); a home needs no right to change DNS (1, security) | a certificate made for homes by a server |
| A64 | A home knows a relay of Remote Link by the relay's own key, named to it in a signed answer, and speaks with no other ([the protocol](contracts/remote-access-protocol.md)); how the relays are run is decided with them (A60) | the home's connection depends on no public certificate authority, and a relay holds no key that opens a home's traffic (security) | trusting a relay by its public certificate |
| A65 | An update of HomeSM counts by where it comes from and by arriving whole. The program holds one constant, the releases of its one repository on GitHub, and takes a release's files from nowhere else, over HTTPS, each with the SHA-512 and the length its channel file names ([update files](contracts/update-files.md)). HomeSM signs nothing itself and holds no key for its releases; only the Android app carries a signature, which Android asks for. The channel files are written by the last job of the workflow that makes the release, to a branch of the same repository. The marketplace's catalogue is published by its own repository in the same way (A18). So whoever controls HomeSM's repository decides what homes are offered; a home still asks before it installs, and takes a backup first (A66) ([security process](development/security.md#homesms-own-updates)) | one place to look after and to protect, the repository and the accounts that may change it (1); no key to make, keep, replace or lose, and no service of ours that a release waits for (1, 4); a program that fixes when it is built where it takes updates from cannot be sent elsewhere by a file it reads (security) | release keys of our own with a service that signs; an address for updates that can be changed in a running home; a list of mirrors in the channel file |
| A66 | HomeSM looks after its own updates. The core reads its channel's file 24 hours after the last look, whoever asked for that one, and when the page of updates is opened, unless an administrator turned that off; it tells administrators that a version is available, with what is new, its size and about how many minutes it takes, and downloads and installs nothing until one of them presses Update; then it checks the file against the channel file, unpacks it, backs up the home's data and restarts into the new version (A78). Nothing installs an update by itself. The time of the last look is kept, so that a restart does not begin the day again; a home that was off for longer looks a minute after its start. The marketplace's list and the devices' firmware are looked for by the same rule (`looks.rs`) ([the host](#updates-of-homesm-itself)) | security updates are promised for free, and a home must hear of one however it was installed (security); a home changes only when its people agree, as with a device's firmware (A37) (1); homes start at different moments, so they do not all ask at one, with no hour of the day, time zone or drawn minute to keep (3); the one repository a release may come from is a constant of the program, so nothing a home fetches can name another (security, A65); one exact timer, no polling (3) | updates left to the host alone (a home on an archive or in a container never hears of a fix); updates installed by themselves; an hour of the night for the look; taking a file from whatever address the channel file names |
| A67 | Remote Link is remote access, and it keeps nothing from inside a home: it holds the account's e-mail address and country, the linked homes, the state of each subscription and how much data passed for each home in a month | the safest personal data is data never held: a breach of Remote Link opens no home and shows nothing of one (security) | an account that also signs in to the home |
| A68 | A home never polls Remote Link. It waits on a held request only while a link code is open, renews its licence token once a day on an exact timer, and asks again when a person opens the Remote Link page, at most once a minute (a page opened sooner is answered by one call when the minute is over, or when a wait the account service named is over if that is later); so a payment, a failed payment or a cancellation reaches the home at once when someone looks, within a day otherwise, and within seconds during linking | nothing polls (3); a person who has just paid, or ended the licence, at the account pages is looking at the page, which is when the home asks, so the change shows without a second look (1) | short repeated requests to learn of a payment sooner; a connection from every home held open by the account service |
| A69 | A request that arrives through the relay is marked by how it arrived, and carries no address. The home's Remote Link connection ends a visitor's encryption inside the core's process and serves the connection with the core's own routes; each of its requests carries the mark (`access::Relayed`, with the visitor's address as the relay named it) in place of the address a connection on the home's listener has. The one function that answers "which address did this request come from" answers none for it, so every question about the home network is answered no: a person limited to the home network is refused, a module's set-up is given no address of the person's device, and the session says "away". The MCP endpoint and the OAuth addresses for AI assistants read the same mark as "from away" (A73): they answer such a request only through a connection made with OAuth, while assistants may connect from anywhere, and refuse a token made in Settings, which stays for the home's network. Failed sign-ins and wrong codes of such a visitor are counted under the address the relay named, an IPv6 address by its first 64 bits (A83), apart from the same address at home; a session started through the relay gets a cookie marked `Secure`; known crawlers are refused only there (A58), never at `/robots.txt` or at the addresses an assistant's own servers call ([API](contracts/api.md#remote-link)) | a relay names the address of a visitor somewhere on the internet, and on a developer's PC or in a test that address is private: judged by address, every such visitor would be at home (security); one place that hands out a request's address means a check written later cannot take a visitor through the relay for someone at home (1, 4); the same routes, limits and rights at home and away, with nothing written twice (1, 4); counting a visitor's failures under their own address keeps one stranger from holding up everyone who is away (1) | handing a visitor's connection to the core's listener with a PROXY line (the address alone would decide; a tunnel module's door marks its visitors as this connection does, A84); a second kind of address that every route would have to know; trusting the address the relay names where it is public; a second set of routes for visitors |
| A70 | What the home's Remote Link connection keeps is two documents in `secrets.db`: what the home is to its account (the installation's id, its name and address, its relays, the administrator's switch, the bytes counted this month), and its keys (the hub key, the licence token, the certificate with its key, its accounts at the certificate authorities). The keys are in no backup: when a backup is made they are taken out of its copy of `secrets.db`, and what is erased from `secrets.db` is overwritten in the file. A home put back from a backup, on this machine or another, is therefore not linked and is linked again by an administrator; the installation's id, which the backup holds, lets the account pages offer the same home, with its name and licence. Leaving the account erases the keys and keeps the id | the hub key is the home towards Remote Link and never leaves the machine it was made on: a backup is a file people download, copy and keep for years, and one that held the key would let whoever finds it be that home, with its name, its licence and a certificate for its address (security); two machines restored from one backup would hold one key, and each would take the home's name from the other at the relays, every few seconds (1); linking again takes a minute and no payment (5) | the keys in the backup (a restore without a click, at that price); the keys in a file of their own beside the databases (one more file to protect, where `secrets.db` is already readable by HomeSM alone and written with full sync); keeping the keys through a restore on the same machine (a home that then finds a key which no longer fits what the backup says of its account) |
| A71 | The home's Remote Link connection bounds what it holds and waits after every failure; nothing it does ends the program or holds the core up (A23). Visitors' connections are limited in number, in all and from one address, and one that says nothing is closed; a lost connection, a failed renewal and a failed certificate order are each tried again after growing pauses, partly at random; what keeps failing is told to the people of the home | the number of open connections is what bounds the memory on a small board (2); a service that comes back must not be met by every home in the same second (1); nothing polls: every wait is an exact timer set after a failure (3) | trying again at once; one pool of places with no share for an address |
| A72 | A home is its own OAuth 2.1 authorization server and resource server for AI assistants that connect from away (in testing, A38), as MCP's authorization specification (revision 2026-07-28) asks: the metadata of RFC 9728 and RFC 8414, the authorization code flow with PKCE (`S256`) and a resource indicator, the answer's `iss`, public clients only, which name themselves with a Client ID Metadata Document or register (RFC 7591). The person signs in on the home's own page and chooses whether the assistant may view only or view and control. It is built in the core on what the core has, with no OAuth library ([MCP](contracts/mcp.md#from-anywhere)) | the home's own sign-in and rights decide for an assistant as for every connection, and no server of anyone else's holds a token of the home or learns who signed in (security); Claude's connector is documented to take exactly this, with the client document it publishes and the redirect address `https://claude.ai/api/mcp/auth_callback`, so a person adds a home by its address alone; it is a few small endpoints and a page over tables the core has (1, 2) | an authorization server at Remote Link that signs people in to their homes; a token a person copies into an assistant in the cloud; an OAuth server library and its dependencies in the core; client secrets |
| A73 | Whether assistants may connect from away is a setting of the installation: off until an administrator turns it on, also in a home linked to Remote Link, and turned off when the home is linked no more, because its address is gone. It is never a licence check. While it is off, a request from away is refused as before and the OAuth addresses answer 404; at home nothing changes whichever way it is set; connections made from away stay listed while it is off and work again when it is on | no function of a home waits for a licence (A23); a home stays closed to the internet until someone who administers it opens it (security); how a request reaches the home (the relay, a tailnet, a forwarded port) is not for the MCP server to judge | asking the licence for `remote_access` in the MCP server; on from the start; a switch for each person |
| A74 | What an assistant from away holds is opaque and kept as SHA-256 hashes. A connection is one token of kind `ai_assistant` with one access token at a time (an hour) and a refresh token (30 days from its last use) that is replaced at every use. Every refresh token of a connection carries a part of the connection's own, so a replaced one is known whatever its age and ends the connection when it comes again, with three hashes kept and no list. For 10 seconds a replaced token answers the same new tokens again, held in memory for those seconds only, and each renewal answered twice is an entry of the activity log. A renewal the home could not write did not happen: the client is told to try again with the token it has. A code lives 60 seconds and is used once; its second use ends the connection made with it. Each starts with the home's name at Remote Link once the home has one | a copy of `home.db` holds nothing that signs in (security); ending every token of a connection when a replaced one returns is what OAuth 2.1 asks for public clients, and constant storage for it suits a small board (2, 5); one refresh sent twice by an assistant's servers, or an answer lost on a home's line and asked for again at once, is the ordinary fault, and ending the connection for it would make people sign in again for nothing. The price of those seconds: whoever holds a copy of a refresh token and presents it within them, right after the client's own renewal, receives the live tokens and ends nothing, at every renewal; without them the theft would end at the client's next renewal. The seconds are kept few, and the entry of the activity log is what shows the person a renewal that came twice; the name in front lets the connector gateway find the home without reading more | signed tokens and a signing key in the home; a list of every replaced token; refresh tokens that are never replaced; ending the connection on any second use, however soon |
| A75 | The page that asks is the web UI's own, loaded when first opened, and the home does nothing for a request to it until a person has signed in: the parameters stay in the browser, a client's document is fetched only for a signed-in person's page (public addresses only, no redirect, 5 KiB, 5 seconds, 6 a minute for a person and 4 at one time; the last good copy serves for 30 days while it cannot be fetched), a request whose client or redirect address is wrong is never sent on, and what is wrong with the request of a client that registered itself is said on the page, where the browser stays. What the home keeps for a stranger is a registration, within its limits: 50 clients, 30 registrations a minute, and a new one displaces first those no signed-in person's page ever asked about. The addresses an assistant's own servers call (the MCP endpoint, the metadata, the token, registration and revocation endpoints) never refuse a caller for its user agent; the page a browser opens does, like every page of the home | with a request to the page a stranger on the internet can make the home neither fetch an address nor keep anything, and with registrations only forget other strangers' (security, 2); anyone can register a client with any name and any redirect address, so the page gives such a name no more trust than its host earns and sends nobody to such an address without a click; the page's texts, its languages and signing in with the second step are the UI's, written once (1); Claude's servers name themselves `Claude-User`, a name lists of crawlers carry, so a refusal by user agent there would shut out the client the feature is for; claude.ai refuses some addresses its client document for a while, and a kept copy keeps signing in working | a page drawn by the core with texts of its own; reading who the client is before the person signs in; requests kept waiting for a person; refusing known crawlers at every address |
| A76 | The subsystem programs a package bundles (`zeesm`, `zwsm`, `mtsm`, `thsm`, `tssm`) are fixed by one file in this repository, `subsystems.lock`: for each subsystem its repository, its released version, the commit that was built from, and the SHA-256 of each program. Packages people install take its betas and stable versions alone: what a subsystem merges after one waits for the next. The one exception is written in the entry (`dev_until_beta`): a subsystem that has had no beta yet is taken as its newest dev build, until its first one. Packaging bundles a program only when it is the one the file names, and builds no package that would lack one or hold another; an entry is rewritten only by `tools/subsystems.mjs`, from the build's own records, and changes through a pull request like any other change. GitHub builds and numbers each merge, beta and stable version of a subsystem in its own repository, by the rules of HomeSM's own releases, and a workflow here holds a newer version against its sums and its provenance and opens that pull request ([checks and releases](development/ci.md#the-lock-file-of-the-subsystems)) | a package holds exactly the programs that were tested with it, and which source it holds is read from the repository, not from what lies in a folder on one machine (1); each subsystem keeps its own repository and its own release rhythm, and moving one is a change of a few lines that a person can review (4) | bundling whatever lies in `out/`; following every merge of a subsystem (HomeSM would carry work its own repository has not released, and could not take one subsystem's fix without the others' unfinished changes); git submodules (every checkout would carry five source trees to fix programs that are built elsewhere); building the subsystems inside HomeSM's release; the programs themselves kept in the repository |
| A77 | Checks and releases run the project's own commands, on GitHub as on a developer's machine: `tools/check.sh` and `packaging/dist.sh` in the builder image, called in a few lines through the workflows the organisation shares. The workflows use only actions published by GitHub and read one stored secret, the key the Android app is signed with, which one job that builds nothing reads, on `main` alone; the lists of updates are written by a job with GitHub's own token and no other sign-in (A65); the check of a pull request gets a token that can only read; a commit is built once, when it is merged and its check has passed, and released on `dev`; a beta and a stable release are made only when somebody asks, each from a commit whose check has passed, built once more under its own number ([checks and releases](development/ci.md)) | one command in one image gives the same answer on every machine, so nothing passes in one place and fails in the other (1); an action is someone else's code running with the job's token, and a secret that is not stored cannot leak (security); what was tested is what ships (1) | steps written out in each repository's workflows; actions from other publishers for caching, Rust or Docker; long-lived tokens in the repository's secrets; a build per channel |
| A78 | An update never writes over the program that was installed. A release's archive is unpacked into the data folder, `versions/<version>-<commit>/`, and the program the machine starts, the one a person installed, looks there at every start and gives way to a newer version. On Unix the new version takes the program's place in the same process, and a restart puts the first program back in that place, so a service manager or a container sees one process that goes on and nothing outside has to start HomeSM again. On Windows, where a process cannot become another program, the first one starts the version, waits for it and passes its exit code on; it holds the version's standard input open, whose end ends the version, and a word on it has the version stop in order. When the machine cannot start the version's program at all, the first program runs itself, deletes that version and says so. A newer archive, package or image wins over an older version in the data folder. The two programs share only a small record; before it gives way, the first one reads of its command line only where the data folder is, whether this is a demo, whether to open the browser and, on Windows, whether to run with no window, so that a later version can take options it does not know. One version is kept, and what an install that was cut off left behind is removed at the next start. Going back to the version before is a person's step, with the backup made before the update ([running HomeSM](running.md#go-back-to-the-version-before)) | the service runs as a user of its own on a system it cannot write (`ProtectSystem=strict` in the unit), and a container's image is never written, so the data folder is the one place every kind of installation has for a program, and one way serves them all (1, 4); a Windows program that runs cannot be written over, and need not be (1); no helper program, no second service and no root rights (2); the cost is one version's files in the data folder, about 95 MB on an SMHUB (5) | replacing the files of the installed program (the service would need to write its own folder); a separate updater that runs as root; a new container for every version (HomeSM would need the rights of the program that runs containers); a trial that the first program watches and undoes by itself (many parts for a case that a tested release and a backup cover); two slots for the whole system (the HomeSM OS image does that for itself, A29) |
| A79 | HomeSM knows how it was installed from one word in the file `installed-as` beside the program, written by what installed it: `archive` by an archive for Linux, macOS or Termux, `image` by the container image, `smhub_package` by the SMHUB package, `windows` by the Windows archive. The Android app has no place for a file beside the program and tells it the word `android_app` when it starts it. A version in the data folder is told the word by the program that starts it, since the archive it came from has the archive's. With any of these words but the app's, HomeSM installs its own updates (A78); the app's button downloads the new app; a program without the word (a developer's build, one copied by hand) tells of a new version and installs none, and never gives way to one; a demo looks for nothing ([running HomeSM](running.md#updates-of-homesm)) | what installed HomeSM knows what it is, and the program could only guess (1); a developer's build that starts must be the one that runs (4); a word in a file needs no option and no setting, and travels with the files it describes (5) | guessing from the surroundings (`/.dockerenv`, the program's path, control groups); an option of the core (a unit copied from another kind of installation would say the wrong thing); a setting in the interface |
| A80 | The Marketplace in the app is the core's work and the administrators' page. The core fetches the catalogue itself, a plain file over HTTPS, from the address built into the program or the one it was given, when the page is opened (unless it tried within the hour), when an administrator asks (at most once a minute) and a day after it last tried, on an exact timer; it keeps the file as it was fetched, records when that was, and reads it from there every time it uses it. A catalogue whose own time is more than a day ahead of the home's clock is refused; otherwise the newest one fetched is the one held. The label Official is shown only for a catalogue from the address built into the program. It installs only what something in the program reads, through the check that already exists for it: device descriptions through the conversation of the module for described devices that the description editor's import uses, a recipe through the path `POST /automation/recipes` takes; a description from the marketplace is also held, in that module, to the rules on addresses and secrets ([how it is delivered](#how-it-is-delivered)). An app is started before it is recorded, and becomes a module of the installation; from HomeSM's own address an app is listed only with files from the releases of its own repository. Looks and cards are listed and marked as not installable; a catalogue that cannot be fetched or is refused, and a demo, each say so in place of a list ([API](contracts/api.md#the-marketplace)) | a browser of the home loads nothing from the internet (A8, the web UI's rule); a file that is read again at every use needs no second copy to trust, and nothing of a catalogue of up to 4 MiB stays in memory between requests (2); one check per kind of data means an item cannot bring what a person could not have imported by hand (1); nothing proves which of two catalogues is the later, so a rule that keeps the later one would let a single false catalogue dated years ahead shut out every true one after it: the home takes the newest it fetched and refuses only a time that its own clock says has not come (security); a label believed from any address could be given by any host (security); a description can name addresses and send a password, so the rules that keep it to the person's own device are the home's, where a false catalogue cannot skip them (security); a page that offers what the program cannot use would teach people not to trust it (1) | the browser fetching the catalogue; the catalogue parsed once and held in memory; the core writing a description's file into the module's folder itself (a second path beside the module's check, into a folder the module owns); installing looks before anything reads one at run time; a marketplace page for everyone (what is installed changes the home for all its people); refusing a catalogue made before the one that is held |
| A81 | An item's file is a plain tar archive (ustar, not compressed) that holds `manifest.json` and exactly the files that manifest lists, each with the manifest's SHA-256; links, devices and files the manifest does not list refuse the whole file. The core fetches it from the address the catalogue gives, reads no more than the catalogue's size, and uses nothing of it unless its SHA-256 and size are the catalogue's; it is opened in memory and never unpacked, so a path in it is only ever a name, and is still checked (relative, no `..`, no backslash, colon or control character). What an item becomes is named by the data itself (a description's id, a recipe's id), never by a path. The core records each installation in `home.db` (the item, its version, each file's checksum, what it became and a checksum of what the home kept of it; a recipe per home, descriptions for the installation), which is what updating, removing and the warning about a withdrawn version work from: a description or a recipe is replaced or removed only while it still has the recorded checksum, and one a person changed since is the home's own and leaves the record; a version the catalogue withdrew is never installed, and going back to an earlier one is an install like any other ([marketplace](contracts/marketplace.md#an-items-file)) | tar is the archive HomeSM's backups already are, read by a few dozen lines with no library, and an archive that is not compressed cannot unpack to more than its checked size (1, security); the manifest inside makes an item's file whole on its own, for a mirror and for installing from a file later (4); nothing written by a path means no path can leave the item's place (security); a record of checksums says exactly what the marketplace put in the home, so an update replaces and a removal takes that and nothing a person made or changed (1) | zip or a compressed archive (a decompressor and its limits to guard, for files of a few kilobytes); one address per file of an item (a catalogue entry per file, and no item file to hand on); unpacking into a folder and reading from there; guessing what is installed from the descriptions and recipes that are present; going by the recorded id alone (a description edited after the install, or a recipe saved anew under the id, would be overwritten or deleted) |
| A82 | A connection of an AI assistant from away is made for one address, and the home remembers which: its own, or that of an assistant's directory entry. The home's own sign-in and rights decide in both cases ([MCP](contracts/mcp.md#through-the-connector-gateway)). In testing, and offered to nobody (A38) | what differs is fixed when the connection is made, so nothing in a request has to be believed (security, 4) | a mark in each request, which anyone could send |
| A83 | Failed sign-ins and wrong codes are counted in tables of their own, each with a limit written in `access.rs`, and a full table lets only its oldest entries go. **User names** of the installation's people have entries that nothing else pushes out: at most 1,000, twice the 500 people with a sign-in an installation has, so that names renamed within the window fit; only a name that exists enters. **Names the installation does not have** are counted and held up as real ones are, under a keyed hash of 8 bytes (a new key at every start) and never as the typed text, at most 1,000. **Networks**, at most 1,000, one entry for each kind of attempt (a sign-in, a code that links a home, an invitation's code); **every network together**, for the two kinds of code, one entry each. A network is an IPv4 address (an IPv4-mapped IPv6 address as the IPv4 address it carries) or the first 64 bits of an IPv6 address, for the address a relay names and on the home's listener alike, of the home's network or not. A new entry in a full table first clears the entries whose 15 minutes have passed, then the one whose last failure is the oldest. The limits themselves stand: 5 failures in 15 minutes, then 30 s doubling to 15 minutes, passwords and second-step codes together, and an unknown name answered as a wrong password is, after the same Argon2id work; the activity log names a failed sign-in's user name only when it is one of the installation's | one table for every key, emptied when full, let someone with many addresses or made-up names wipe the count of the user they guess and guess on without a wait (security); a provider gives one customer a /64 at the least, so counting its addresses one by one counts nothing (security); on the home's network a device takes as many addresses of its /64 as it likes, so a guest's phone or a device taken over would guess there with no count of its network; the household's IPv6 devices share one count instead, as devices behind one IPv4 address of a provider do (security); a made-up name held up as a real one is keeps the waits from telling which names exist, and its hash keeps the memory of each entry fixed whatever was typed; what remains is that after more than 1,000 made-up names within 15 minutes a made-up name's wait can end before a real name's would (security, 2); text typed as a user name that is no one's may be a password, so the log does not keep it (security); three tables of at most 1,000 small entries and two shared ones are the whole cost (2) | one table emptied when full; one entry per typed name with no limit; names that do not exist counted under the network alone (they would never wait, and the waits would tell the names apart); one count shared by every name that does not exist (once it waits every made-up name waits and no real one does, which tells them apart too); IPv6 addresses counted whole, on the home's network or anywhere; refusing new networks while the table is full (an attacker's networks would hold every place) |
| A84 | A connection is judged by the door it came through. A tunnel module (the module table's mark: `tailscale`, `wireguard`) passes its visitors to the tunnel door, a second listener of the core on `127.0.0.1` and a port the system picks, told to the module as `--core-tunnel`; it serves the same routes as the home's listener, from the same router (built once and cloned, as Remote Link's is: the door costs a socket, its tasks and its queue, and no copy of the routes; measured idle on x86-64 in the profile `dev-fast`, a core with the door holds within 40 KiB of the anonymous memory of one without it, where a router of the door's own held 0.37 MiB more, and Remote Link's of its own 0.41 MiB more), requires a PROXY line (version 1) naming the visitor's address on every connection within the home listener's 5 s or closes it, and marks every request (`access::Tunnel`, with that address) in place of an address of the home's listener, as the relay's are (A69). Such a visitor is never at home; failed attempts count under `tunnel:<net>`, apart from home and relay; the cookie is not marked `Secure` and crawlers are not refused (plain HTTP inside an encrypted tunnel); the MCP endpoint answers it as near when the address the module named is one it calls near on the home's listener (the tunnel's own network: private, link-local, 100.64.0.0/10, unique-local IPv6), but never a loopback address, with a token made in Settings, and as from away when the address is public or loopback; OAuth is never offered through the door, so such a visitor is refused. At the core's stop the door, like the home's listener, waits for a request at most 5 s after the stop was asked and then cuts it off, and closes event connections at once. Tailscale's IPv6 range counts as away on the home's listener too, for the tun device ([API](contracts/api.md#hours-and-the-home-network), [module protocol](contracts/module-protocol.md#the-tunnel-door)) | a tunnel's addresses are private (`10.x`, `192.168.x`, `fd..`, Tailscale's `fd7a:115c:a1e0::/48`), so judged by address every tunnel visitor would be at home, and "at home only" would hold from away (security); a door of its own decides by how a connection arrived, which no address a module names can change (security, 4); the same routes and rights through every door, with nothing written twice (1, 4); the AI connection answers the tunnel's own network as near, over IPv4 and IPv6, as it answers a tailnet's addresses on the home's listener (1), while a public address through the door is a visitor from the internet that a server at the tunnel's far end forwarded in, for whom a token made in Settings, meant for the home's own networks, does not hold, and to whom OAuth is not offered through a door (security); no visitor through a tunnel is this machine, so a loopback address named for one is a module's mistake or a lie, and is not near (security); only the named address can be judged, so a far end that forwards a port and rewrites the visitor's source to its own tunnel address makes an internet visitor near, and the token is then its guard, as the documents for running HomeSM say (security); a stop with one deadline never waits for a visitor who does not finish, so the modules are stopped and the state is saved (1) | the PROXY line on the home's listener (the address alone decides); a binary PROXY line (version 2) with a mark of the module (any program on the machine could still send version 1 with a home address); each module reporting its tunnel's subnet for the core to exclude (a tunnel's subnet can overlap the home's: both `10.x`); a module that rewrites addresses into 100.64.0.0/10 (loses the address, a convention nothing enforces); a Unix socket as the door (Windows, and tssm's network stack speaks TCP to the core) |
| A90 | HomeSM keeps one stream of time items from every calendar a home has: those kept in HomeSM, those synced with people's accounts or read from a link, and the holiday layers. A view is a lens over it: the Calendar tab, a card, a wall panel, a rule, an assistant and a phone read the same items, each at its person's level. A time item is one occurrence of an event or one holiday: its kind, calendar, event and occurrence (the event's id and the occurrence's original start), its time and zone, title, place, people and tags, status and busy, the viewer's detail, colour, the rule that wrote it, whether it is a meeting or repeats, the other calendars that hold it, and what the viewer may do with it. The API gives a range of at most 92 days and 2,000 items over every calendar the person may see (`/calendar/items`), per-day counts, holidays and day types over at most 400 days and 20,000 occurrences (`/calendar/days`), every calendar with its source, owner, colour, level, whether the person may add to it, when it was synced and its state, one event whole, a change or removal of one occurrence, of it and those after it, or of all (`occurrence`, `scope`), and the other version brought back; each person's sets, last view and settings are kept on the hub (`/calendar/view`); the topic `calendar` sends only the range that changed, filtered per person, and the page reads it again. The older routes of one calendar stay and answer through the same level function ([API](contracts/api.md#calendars)) | one stream is the one place a level is applied and a duplicate is folded (the same UID in two people's calendars shows once), so no view, rule or phone sees more or other than another (security, 1); a range with written limits bounds what one request costs, whatever a calendar holds (2, 3); sets on the hub come back on every device a person uses, wall panels included, which browser storage cannot do (1); a topic that names a range costs a few bytes per change and leaves the reading to the page that shows it (2, 3); occurrence ids built from the original start survive a series being moved or changed, so a change of "this one" stays with it (1, 4) | an API per source (the tab would merge, and the levels be applied in several places); the browser merging calendars; sets in the browser; items pushed on the topic; occurrences without the ids of their event; a range without limits |
| A91 | HomeSM's own calendars stay in the in-core module `calendars`, their events in `home.db`, and the core holds none of their notes or series in memory: only an index of every calendar's occurrences from one day back to 37 days ahead, at most 500 a calendar and 5,000 in all (a calendar past it is `too_large`, with what it left out, and rule health says so for each rule that reads it, `calendar_too_large`), from which timers, values, triggers and today's views run. Longer ranges are read from `home.db` and worked out from the events' rows when asked, never by writing a calendar out as iCalendar to read it back. Each calendar has a change counter, and a removed event leaves a tombstone written in the same transaction, kept 30 days and at most 2,000 a calendar. Calendars of accounts and links live in the module `calsync`, a process the core starts when a person opens "Link a calendar", keeps while any is linked and stops 10 minutes after the last one goes with no set-up open (`--memory-mib 24`); its events, sync tokens, change markers, base copies and other versions are in `private/calsync.db`, in no backup, each poll round one transaction that writes only what changed; at most 20 external calendars a home, 5,000 stored objects each, synced 35 days back to 13 months ahead, given to the core in pages of 500; the core counts a home's 20, and `calsync`, one process for a building's homes, holds at most 200. The module sends the index (`calendar.horizon`, a full set after each subscribe that starts its count anew), how each calendar stands with its account (`calendar.state`: its state, last read, and what the account allows) and the changes of its store, never for a copy of a HomeSM event; the core sends it what each calendar's owner chose and the midnights its index follows (`calendar.configure`: the interval between reads, whether a CalDAV calendar is written, and the time zone of the calendar's home) and keeps what HomeSM adds to synced events itself (`calendar_synced`: their people and colour, a place's point and zone, icon, star and linked lists, never written into the account); the core makes every calendar's values and events from the index, under each device's own module. Calendars of the online module move to `calsync` keeping their device ids, names, rooms, rights, rules, cards and `soon`: the core asks the online module, which offers `calendar_handover`, for them (`calendar.handover`), gives them to `calsync` (`calendar.adopt`) and moves each device to its new hardware in one `home.db` transaction, as a device replaced by new hardware is (A35); the online module forgets them only once that is written, so the move can run twice; neither module reads the other's folder; a Google token keeps the client it was issued to. The online module writes `cache.json` only when an answer's body changed, otherwise when its stamp is older than half the answer's lifetime, at most once an hour ([module protocol](contracts/module-protocol.md#calendars)) | a household's events and notes over years would otherwise sit in the core's memory: 20 calendars of 1,000 events with full notes are tens of megabytes, while the index holds an occurrence small, a slot of 72 bytes with its ids, uid and title in one allocation and what a calendar's occurrences have alike (zone, creator, people, reminders) shared, about 125 bytes in all (measured with the budget family's 3,000 occurrences on x86-64), so that its cap of 5,000 is about 0.6 MB, and readers get each occurrence back whole (2); with the budget family, measured on x86-64 (a `release` build for musl with musl's own allocator, with a quarter of a processor; mimalloc, which the program uses, holds about 0.15 MiB more in each process), calendars add about 0.7 MiB to the core's private memory without SQLite's page cache, within their budget of 0.8 MiB there, and `calsync` holds 1.9 to 2.4 MiB of its own, within its 4 MiB, and uses 0.07 s of processor time in its first 30 s; the budgets are set for an SMHUB, where they are not measured; the 0.8 MiB counts what calendars hold (the index, the buffer `calsync`'s messages are read into, the calendar devices with their values), and 0.88 MiB with the page cache, which is `home.db`'s, at most 512 KiB a connection, and outside the calendars' 0.8 MiB: calendars use room in it that the home's other data would otherwise use ([calsync](modules/calsync.md)) (2); expanding from rows, not from a text written for it, costs a calendar's events once per range (3); a counter and tombstones are what lets a phone sync only what changed (1, 4); a process that runs only while calendars are linked costs a home without one nothing (2); provider tokens and synced copies are worthless on another machine, where the sign-in must be made again anyway, and a backup that holds them is a leak waiting (security); writing only changed rows, and `cache.json` only when its content changed, keeps flash writes of calendars within their budget of 3.5 MB a day (5): with the budget family they are about 1.5 MB a day on x86-64, as the kernel counts the pages SQLite dirties, all of it a day's changes and none at rest ([calsync](modules/calsync.md)); values and events made once, in the core, mean a calendar behaves the same whoever keeps it (1); a move through the core keeps every rule and card working (1) | every event in the core's memory; a calendar written as iCalendar to expand it; the online module keeping synced calendars beside the weather; one JSON file for synced events (written whole each poll); the core reading accounts on the internet; values and events sent by the module for its calendars; new device ids for moved calendars; `cache.json` written after every answer |
| A92 | Each provider gets what it can do safely, all in `calsync` with HomeSM's own sign-in code (`homesm-oauth`): Google by the authorization code with PKCE (the person pastes back the address the website's `/signed-in/` page shows), reading series and exceptions and then its sync token, a full sync on 410; Microsoft personal accounts by the device flow (tenant `common`, a public client), each calendar's view by delta, rotating refresh tokens written at each refresh; iCloud by CalDAV with an app-specific password; any CalDAV server by its address with discovery, a query for the window, multiget in batches and then `sync-collection`, else ETags; an ICS link by conditional requests, changes found by UID. Linking needs the right to control the home (never for a guest whose rights hold at some hours, never from away, through Remote Link or a tunnel module's door, since the hub reads the address given) and asks to read only; the first save into a Google or Microsoft account asks its owner once more for the permission to write (their incremental consent, `calsync`'s conversation `allow_writing`), and the refused change is saved again after it, never Google's full `calendar` scope; a CalDAV calendar is shown, or shown and edited. A change to a synced event is saved where it lives, after saying so, and HomeSM keeps no version of its own of someone else's event; a save by another person needs the owner's grant; a rule writes only into an account that has given the permission. Meetings of a synced calendar (attendees other than the account, or another's organiser) are shown and never changed, while one brought into a calendar kept in HomeSM is changed like any event, since HomeSM sends no invitations; every write is a read-modify-write of the server's object (`If-Match`, keeping what HomeSM does not map byte for byte; Google's `patch` with `sendUpdates=none`), and no write adds attendees. A change from both sides merges field by field, the account winning a field both changed and HomeSM's version kept 30 days to bring back. A write is kept durably with its `op` and ends the command `stored`, a final outcome that holds no command slot and no deadline; it is sent with retries from 1 minute to 1 hour, and after 24 hours the event goes back to the account's version and the owner is told (`write_failed`). A HomeSM event may have copies in up to 5 synced calendars, kept in step both ways and carrying the original's id, which `calsync` knows from its own record and never takes back from the account, as it never takes an origin back; a copy of an event in a trusted calendar is written one way, and a copy of a private event carries the provider's private mark. Google and Microsoft sign in through HomeSM's own app, built in, or the household's own, and each token keeps the app it came from; with neither they are not offered. A refused refresh asks the owner to sign in again, and the calendar keeps its last copy. Polling: every 15 minutes (5 to 60), every 2 while a person touches the tab; no push ([API](contracts/api.md#synced-calendars)) | a write that can send invitations is a write a family never meant, so meetings of synced calendars stay read-only and no write adds anyone, while HomeSM's own calendars send no mail and need no such limit (security, 1); an origin or a copy's link read from an account could be set by anyone who may write there, so loop guards and copies rest on HomeSM's own record (security); asking for the permission to write only when it is first needed keeps the consent screen to reading, and a person sees why HomeSM asks (security, 1); read-modify-write keeps what other programs put in an event (1); a kept other version and a 24-hour outbox make a clash or an outage visible and reversible rather than silently lost (1); an outcome of its own for a held write keeps an hour-long outage from filling the module's 64 commands in progress or ending a saved change `unknown` (1, 2); the household's own app keeps Google and Microsoft working whatever HomeSM's apps' verification does (1, 4); Google's device flow serves no calendar scope, so the authorization code is the documented way (1); push needs an address on the internet, which a home without Remote Link has not (A26) | Google's device flow; the full `calendar` scope at linking; writing meetings; full updates of a server's object; HomeSM keeping its own copy of an account's event; a last-writer-wins merge; writes sent once and forgotten on failure; one app for everyone with no way out; push |
| A93 | The core serves HomeSM's own calendars over CalDAV on its own listener, so phones, Macs, Thunderbird and DAVx5 show and change them offline with no other cloud: `/.well-known/caldav`, a principal and a calendar home per person under `/dav/`, `PROPFIND`, `REPORT` (`calendar-query`, `calendar-multiget`, `sync-collection` from the change counter and tombstones), `GET`, `PUT` and `DELETE` with strong ETags and `If-Match`. A person sees their own calendars, the home's they may see, others' at the level their owners give them and the holiday layers read-only, every home of theirs under one principal; every resource served below `full`, by the calendar's level or by an event's private cap, is read-only (`403`, no `write-content`), no `PUT` takes another event's UID, and ETags come from what that person is served; what an event carries at each level is an allow-list, and feeds never carry attendees, the organiser or HomeSM's own properties. Synced calendars are not served again. Each device signs in with an app password of its own, made only by its person for themselves (administrators may revoke, not make), a random secret of at least 128 bits shown once, with its own login name unique in the installation, kept as a SHA-256 in `secrets.db` and checked without Argon2id, reaching only `/dav/` within the person's and their groups' hours and home network rule, per home, its failures counted apart from the person's sign-in. A read-only ICS feed per calendar, made by its owner or an administrator at a chosen level (private events at `busy`), has a secret kept the same way with its maker, and stops when its calendar or its maker goes. Each person chooses where reminders come from, HomeSM or the phone, so none comes twice. WebDAV and CalDAV's XML for the server and for `calsync`'s client is one crate of HomeSM's own on `quick-xml` (`homesm-dav`). Limits: 10 clients at once, a `PUT` of 256 KiB, 200 addresses in a multiget, no `Depth: infinity`; nothing runs while no client asks, at most 1 MiB while one does ([API](contracts/api.md#calendars-on-other-devices)) | the "local calendar both ways" a household asks for is the phone's own calendar app reading the home, which every phone speaks as CalDAV (1); serving from the core's own tables and listener adds no process and no copy (2); a token per device can be revoked alone and a stolen hash of a 128-bit secret is of no use, so it needs no slow hash and may be in backups, never in the package (security, 3); ETags from what is served make a change of level reach phones (security); no Rust CalDAV server fits HomeSM's licences and needs (`sync-collection`), so the XML is HomeSM's own on a library it already uses (1, 4) | a separate CalDAV process; RustiCal (AGPL) or `dav-server` (no `sync-collection`); the person's own password on phones; Argon2id for every request of a phone; serving synced calendars again; alarms from both HomeSM and the phone |
| A94 | Every calendar has an owner, the home or one person with a sign-in (a child's calendar is the Host's who makes it, with the child in its people), and others see it at the levels its owner sets: `full`, `titles` (title, time and place), `busy` or `hidden`, for everyone else and per person or group; the people it is for (a child's calendar's child) see it whole unless its levels name them. A person links their own account and makes their own calendar without the right to configure the home, and owns it; a calendar of someone else's account starts as theirs alone; a newly linked or made personal calendar shows others `busy` until its owner shares more (one setting of the home); an administrator sees another's personal calendar only as its owner shares it. A home calendar keeps a device's rights; every calendar from before is the home's at `full`. Others may change a personal calendar only with its owner's grant. A private event (iCalendar's `CLASS`, Google's visibility, Graph's sensitivity, CalDAV's access) is `busy` at most for all but its owners (a personal calendar's owner; a home event's creator and its people). A calendar exists for a person only at `busy` or above, administrators included: below that, its device, values, history, activity and every route are as unknown. One function decides what of an item reaches whom and where, and every path goes through it: the API and its older routes, the topics and values, the assistants' tools, CalDAV and feeds, rules and chats. A wall panel gets what its person sees; a speaker nothing of a personal calendar unless its owner allowed it, a group chat nothing, an AI model only where its owner turned it on. A rule reads calendars at the level of the person who saved it, in its filters and functions too, its commands see only events that person may change, it writes only where that person may, and may not send someone else's text where others see or hear it (a message, a speaker, a list, a printer, another calendar: every text a step sends), checked at each run; a rule nobody saved reads home calendars at the level they give everyone. A rule with a step on a lock, a door or the alarm names its calendars, each a calendar kept in HomeSM that an administrator trusts, checked again at each run. The activity log, values and events' data carry a title only for an item at `full` for the whole household and not private; traces keep a reference and show the text at the reader's level. Provider tokens, app-specific passwords and synced events are in no backup; HomeSM's own calendars are, private events included, for administrators; the package carries a personal calendar only with its owner's word. A person who leaves has their tokens revoked and deleted, their synced events removed and their personal calendars hidden at once and deleted after 30 days unless kept as the home's. One test proves it: a canary title in a private calendar appears on no path its levels forbid, also when another person's rule or assistant names that event as the original of a copy (`copy_of`) in their own account ([API](contracts/api.md#owners-levels-and-rights)) | a family calendar shows what a teenager's or a parent's work calendar holds unless someone decided otherwise, so the default shows time, not text (security, 1); one function on every path is the only way a new path cannot forget a level (security, 4); a panel in the kitchen and a speaker in the hall are seen and heard by everyone in the room, so they get what the room may know (security); a rule acting with the rights of whoever saved it cannot be used to read what that person may not (security); keeping text out of logs and values, and references in traces, means a level changed later applies to the past too (security); tokens are bound to a person and a machine, so they are neither carried nor kept when the person goes (security) | one visibility per calendar for everyone; administrators seeing everything; levels applied by each view; titles in the activity log and values; text copied into traces; rules reading as the home's administrator; tokens in backups; personal calendars in the package by default |
| A95 | Chat is part of the core, with no process of its own, as lists and calendars are, and off in every home until an administrator of that home turns it on; in a building each flat decides, and a vacant flat and the common areas have none. Off costs nothing: a home that never turned it on has no chat file, no row in any file, no task, no timer and no topic, and the ready-made groups' chat rights are what the core assumes while nothing is written; a home that turned it off again keeps its file, closed, and one timer for the night's expiry and a coming erase while that file holds anything. Nothing of it is paid and nothing in it asks about a licence ([Chat](#chat)) | chat lives on the home's people, groups, rights, rules and notifications, which only the core holds, so a module would carry all of them across a boundary for every message (2, 3); a household that never uses it pays nothing for it, as a household pays nothing for a building (A40) (2); a family chooses to keep its talk on the hub after it was told who can read it (security) | chat as a module; on from the start; a chat server of another project, or its protocol, inside HomeSM |
| A96 | One folder for each home that has chat, `chat/<home>/`, with one SQLite file, `chat.db`, and a folder `pictures/` in it: a sixth kind of file beside the five of A9. `home.db` holds only the home's chat settings, `Rights.chat` where an administrator changed it, and a person's own chat settings, each a row only once written, in tables added within its format. The disk holds the messages: no message's text is held in memory, except the words a run in progress works with; what is held is a conversation's members, settings, marks and counters while its file is open, and a person's counts while that file is open and one of their connections holds them. At most 4 files are open at once, and an idle one is closed after 5 minutes ([Inside a chat file](#inside-a-chat-file)) | chat's text grows without an end and is written all day, so it is kept, written, backed up and erased apart from what the home *is*, and `home.db` stays small and read at start (2, 5); a home's chat is one folder to back up, leave out, restore, delete, leave behind or erase (1); holding no text keeps memory flat however long a family talks, which is stricter than the lists, which hold their open items (2) | messages in `home.db`; one chat file for the installation; a file for each conversation; messages held in memory as the lists' open items are |
| A97 | The home hears only what is said to it: a message that mentions @Home or replies to one of the home's messages. Who runs a conversation may set it to hear everything written there; the conversation's top always says which, a change is a line of the conversation, and the writing field shows the home's face before a message said to it is sent. A message written at a wall panel, the home's own messages, an edit, a removal, a reaction, a pin and a press of a button start nothing | what people say to each other is not input for automations unless they can see that it is (security); a chat's bot that hears only what is addressed to it is what people already know (1); a rule that cannot start from the home's own messages cannot answer itself or another rule (1) | the home hearing everything; a setting the members do not see |
| A98 | Words stay where they were written, and every run has the person behind it. A person's words reach a rule only as `trigger.text` and `reply_into`; the rules' check follows them in a pass of its own beside the types, and they may be compared anywhere but written only by a `send_message` into the very conversation they came from, unless who runs it allows "Automations may pass on what is written here" (else `words_stay`); no trace, note, activity entry or kept run holds them, only `‹message, 27 characters›`. A run started by a message has its writer as its person, and an answer, a reply or a routine's button makes whoever gave it the run's person from then on: a command to a protected kind is sent only when that person may give it by hand now, and any other command only to a device that person may control, unless the rule names them in `from` or `answer_from` ([rules.md, "Causes and loops"](contracts/rules.md#causes-and-loops), ["Words stay where they were written"](contracts/rules.md#words-stay-where-they-were-written)) | a conversation is its members' and nobody else's, and an automation that could carry words out would be the way around that (security); a guest's "@Home open the garage" must open nothing the guest could not open by hand (security); the rule's author naming the people they vouch for keeps a family's rules simple (1) | rules that run with the rights of whoever saved them; words free to go where a rule sends them; a check made only at run time |
| A99 | No encryption from end to end between people. The home is one end of every conversation it takes part in, and it serves the pages themselves, so encryption against the hub's holder would protect nothing, and it would take away search, automations, counts and a new phone's history. What protects messages: TLS at home, a relay that cannot read, off-site backups encrypted at home, files readable only by the core's user; and honest words, on the page that turns chat on, on every person's first visit and on "Who reads this", that whoever holds the hub or its backups can read them and that an administrator can set a person's password | a protection that does not hold against the one who serves the page would only mislead a family (security); the home taking part is what chat is for (1) | encryption from end to end between people; saying nothing of who can read |
| A100 | Notifications are shown in Chat, on their own store. With chat on, a person who has chat sees their notifications as Chat's first row, Home, and Notifications leaves their menu and their phone's bar; notifications keep their own store, routes, live message and rules (how long they are kept, importance, quiet hours, a person's outside channels, buttons, answers and an automation's wait), nothing of them is written to the chat file, and chat's limits, keeping times, mute, erasing, a full disk's refusal and rights never touch them. A chat message is never a notification. With chat off, or for a person whose chat is `none`, the Notifications page is as it is ([Chat](#chat)) | one place to look, not a second inbox (1); an alarm is never refused, muted or erased because of chat, and talk never pushes one out of the inbox (security, 1); nothing more is stored, held in memory or sent (2) | notifications copied into the chat file; Chat beside Notifications as two inboxes; chat messages written to the notification inbox |
| A101 | A camera's card shows the camera's latest still, through the core, which reads a picture for this and for a still in Chat only. One route answers the JPEG (`GET /devices/{id}/still`); the core keeps the last still of each camera someone looks at in memory and nowhere else, gives one younger than 10 s to everyone, and asks the camera's module once however many look. A camera whose stills come through its maker's cloud says a longer time itself (`still_every_s`, 60 s for Ring): a wall panel looks all day. While a card is on a screen and its page visible, the browser asks in that rhythm and when the camera reports something; the core asks nothing by itself. A camera on a battery is asked only for a new picture on a person's word, a ring or a detection someone looks at. It is no command of a person: no operation, no entry in the activity log, no rule wakes. One function decides who may, on the access check, with the wall panel's rule of Chat's stills; tokens are refused, and a camera of another home shows no picture here ([limits](#limits), [API](contracts/api.md#a-cameras-still)) | the picture is what people open a home app for (4), without a video chain in the core or the browser (2, 3); the browser never reaches a camera nor learns its address or password (security); nothing of a home's inside is written to the disk; a small board's module is asked no more by ten viewers than by one | live video in the browser (a decoder, a relay or the camera's own page: its password in the browser); the browser fetching from the module's address (loopback only, and no right would hold); stills on the disk, or pushed by the clock with nobody looking; a still over the module protocol (its messages are JSON of 1 MiB) |
| A102 | A floor's card is the Plan page's own drawing, not a second one: the floor is one part (`plan/Floor.tsx`) that the page puts its devices and its editor over and the card its lamps. The card reads the same plan by the same route with the same rights, keeps nothing on the hub (the floor looked at last is the browser's), and adds nothing to the core but a kind of card with a floor or none. It switches lamps only; every other device is reached on the page a tap away. It is offered large or at the whole width only. What it calls wrong is what the values say now (smoke, carbon monoxide, water, a door or a window open while an alarm is on), and a dot is a person a sensor follows, never who ([UI](development/ui.md#the-home-screen)) | one drawing looks the same in both places and is changed once (4); a floor shows the home at a glance, and a lamp is found by where it is, not by its name; the hub keeps and works out nothing for it (2, 3), and a value that changes redraws a lamp, not the floor (3); a browser loads the drawing with the first card that shows one (5) | a picture of the plan drawn by the hub (a renderer in the core, out of date the moment a lamp changes); a small and a wide size (lamps closer together than a finger needs); every device on the card (on a phone a tap could not tell a socket from a lamp); an own "what is wrong" service beside the alerts |
| A103 | How the app looks is a choice of a few, made by each person for themselves: a ready-made theme, an accent colour, light or dark, and a picture behind the home screen or a page. It is part of the home screen's layers, so that it follows the person to every screen, the home gives everyone a start, and one person's choice changes nobody else's. The core keeps the choice alone; the browser makes the colours, and makes every one of them readable (4.5:1) whatever was chosen. What has a meaning (good, warning, danger, on) has the same colour in every theme ([UI](development/ui.md#looks)) | people want a home that looks like theirs, and share pictures of it (4); a few themes that always work instead of a hundred settings that can make the screen unreadable (1); nothing is worked out or kept on the hub but a line of text and the pictures (2, 3) | styles written by hand (they break with the next version, and can hide or fake a button); a colour for every part; one look for the whole home that nobody may change for themselves |
| A104 | A card someone made is one HTML file, in a frame that reaches nothing: an origin of its own, nothing loaded and nothing sent, and told only of the devices a person chose for it. It has no list of permissions beside that: what it is given is chosen on the screen, and whether it sends commands is said before it is installed. One file needs no tools to make: a starter card is downloaded, changed in a text editor and added from the same page, and shared with the same form as a recipe. A web page on a card is a different thing and is held apart: it may reach the internet, and gets nothing from the home ([cards](contracts/cards.md)) | code from a stranger runs in the browser of everyone in the home, so the browser holds it and not a promise (security); one file and one button is what makes people make cards and share them (4); the hub serves a file of 60 KiB and works out nothing (2, 3); the interface is small, so it can stay as it is for years (1) | scripts in the app's own page (one card could read everything a person may see, and break with every version); packages with a build step; cards that load from the internet (they tell its server who is home, and are gone with it) |
| A105 | A shared page is one JSON document: the page's cards as the home screen keeps them, with a named blank wherever a card names a thing of a home. The author names the blanks; what others could not use, or what is the home's alone, is left out and said. Added to a screen, the page is that person's own: a later version of the item changes nothing on it ([shared pages](contracts/pages.md)) | the blanks are a recipe's idea, so a person learns it once (4); data only, checked by the same code as a layer of the home screen, and filled in the browser, so the hub works out nothing (2, 3); nothing of a home leaves with it but the words its author read and sent | a copy of the whole layer with the home's ids in it (it tells what the home has, and works in no other); a page that stays tied to its item (an update would undo what the person arranged) |
| A106 | An AI assistant drafts a whole new page, for the person who connected it alone; the person sees it with its live cards and adds it or deletes it. What may reach out of the home or belongs to people (a web page, a picture, a chat, a card someone made, conditions that name a person) is the person's to add. The assistant can neither read nor change a page that was added ([MCP](contracts/mcp.md#drafts-of-pages)) | a sentence is the easiest way to a page, and the assistant is the person's own, so the hub runs no AI for it (2, 3); nobody's screen changes without them; the same documents and the same checks as the home screen's own (1) | the assistant arranging the home screen directly (a wrong word, or words hidden in something it read, would change what everyone sees); drafts for the whole home (one person's assistant would speak to all); an AI service of HomeSM's own |

## Security

| Area | Design |
|---|---|
| Third-party code | none in the core; a card someone made runs in the browser alone, in a sandboxed frame without an origin, served with a policy that loads and sends nothing, told only of the devices chosen for it, its commands carried out with the rights of whoever uses it, a protected kind asked about first (A104); a web page on a card runs in a frame that cannot move the app to another address, and is told nothing; a module runs in a process apart from the core, as the same unprivileged user; an app from the marketplace or a link is such a module, installed by an administrator after a warning ([apps](contracts/apps.md)); a program of the administrator's own is attached only by a start option on the machine, and every page says while one is (A8) |
| Permissions | rights per room and device, checked in the one command path; a person's hours and the home network only on their sign-in, sessions, tokens and commands |
| Signing in | a password (Argon2id) and, for those who set one, a second step (TOTP) with recovery codes; failed attempts limited per user name and per network, in bounded tables a flood cannot empty (A83); one password worked at a time, with places for the household that a flood from elsewhere does not fill ([security process](development/security.md#what-protects-signing-in)); a new password ends the person's other signed-in browsers; the second step's secret in `secrets.db`, never in `home.db`; addresses judged by the connection, never by a forwarded header; a visitor through the relay is away whatever address the relay names (A69), and so is one through a tunnel module's door (A84) |
| Network exposure | modules listen on local sockets only (a camera's pictures and a voice's clips on this machine's loopback address); one way in from the network, the core's listener, which passes a speech clip on to the home network only at an address of 160 bits for 10 minutes (A44); 256 connections at once on each listener, and a body of at most 16 KiB before any sign-in, a webhook's 64 KiB; node links are dialled out, encrypted and mutually authenticated |
| Search engines | a home is never meant to be found by one, and no setting lets one in: every answer the core gives a request carries `X-Robots-Tag: noindex, nofollow, noarchive, nosnippet, noimageindex`, added where answers leave the core, `/robots.txt` keeps crawlers out of everything, for anyone who asks, the pages say the same in their `<meta name="robots">`, and a known crawler that comes through the relay all the same is refused (A58, [API](contracts/api.md#search-engines)) |
| Code arriving at run time | HomeSM's own releases, taken only from its one repository, with the checksum and the length their channel file names, and installed after an administrator pressed Update (A66); an app, which an administrator installs, taken only with the SHA-256 and size that the catalogue or its repository's release names (A18); a program of the administrator's own (A8) |
| Expressions | no access to anything but the model; bounded cost |
| Arbitrary commands | not a feature of the core |
| Secrets | write-only in the API; tokens and recovery codes stored as hashes; a credential is made only from a signed-in browser, never with a token |
| Phones | each phone has its own token with its person's rights, revoked by removing the phone; its place leaves it only while the person lets it, at a zone's edge or while HomeSM is open on it, and the core keeps the latest only, in memory (A56); notifications encrypted end to end through the relay |
| Presence | no place kept: places and zones are held in memory, the latest of each (A56), and a person's own phone's place and being on the map are theirs to turn off; a person's history, sources and devices that are their sources seen only by them and administrators; a person may hide from the household, and turn their own tracking off, which no administrator turns on again; history kept as long as history and deletable; an unlock, a disarm or an opening after an arrival is sent only when the arriving person confirms it within 2 minutes |
| Remote access | off until the owner turns it on; the relay cannot read the traffic; the certificate's key never leaves the machine, and neither it nor the hub key is in a backup (A70); the core knows a relay by the relay's own key; sign-in on the home's machine, with limits on attempts and two-step sign-in; an optional mode that admits only paired phones; a browser relies on Remote Link to give a home's name to that home only, a paired phone knows the home's own key (A63) |
| Remote Link | holds no password and no key that opens a home, and nothing from inside one (A67); no secret is in any repository (A27) |
| Releases | built and published by GitHub from the protected branch `main`, each file with GitHub's record of the run that built it; a home takes them from that repository alone (A65) |
| Audit | every change carries its cause |
| Privilege | the core runs without root and opens no device; the core and its modules run as one unprivileged user, and no module has a user of its own |
| Module resources | a memory cap per module process and a restart limit; memory and restarts shown |
| AI assistants, through the local MCP server | draft rules, routines and scenes that do nothing until a person approves them, and pages of the home screen for their own person alone, without web pages, pictures, chats or cards people made, which that person adds; never command a protected kind without a person's confirmation |
| A camera's still on a home screen | through the core only, which fetches it from the camera's module on this machine's loopback address, by that address's exact shape, at most 2 MiB, a JPEG by its first bytes, without its location and device data; shown to whoever may see that camera now, by one function on the access check (hours, the home network only and an ended session as everywhere, asked again after the camera answered), on a wall panel only for cameras its own screen shows; tools' tokens, AI connections and other homes refused; in memory only, 10 minutes after the last look, never on the disk, in a backup or in the activity log; sent as a type a browser never runs, and kept by no cache (A101) |
| Chat | one function decides every chat action, built on the access check, so hours, the home network only and an ended session close chat as everything else; nobody reads, through HomeSM, a conversation they are not a member of: not a home's administrators, not the installation's, not a building's operator, not a tool's token, not an AI connection, and tools' tokens and AI connections are refused on every chat route; who may talk to whom is part of the rights (`Rights.chat`); a camera's still shown only to members who may see that camera; input bounded at the door, text always drawn as text; pace limited per person and per installation; whoever holds the hub or its backups can read, and the pages say so (A99; [security process](development/security.md#what-protects-chat)) |
| Links between homes | made with a one-time code (60 bits, 15 minutes, one use, wrong codes limited) by an administrator of the home that issues it; act with one person's rights there narrowed to seeing and controlling, never configuring or administering; stored as a hash there and in `secrets.db` here; cut at once from either side ([security process](development/security.md#what-protects-links-between-homes)) |
| A public demo | only with `--demo`, and only on a data folder that holds a demo home or nothing; a folder is emptied only when its mark says that a demo was still making its home there or wants it anew: a simulated home, every visitor a guest with no credential read, who looks as the first resident or as another person the story offers; every change, and the reads of the machine's addresses and of the home as a file, refused before routing with `not_in_demo`, but for commands of a short list to simulated lamps, blinds, heating, players and the like, without any text, after which the home is put back; a story of at most 4,000 requests, 2 MiB of JSON and 8 MiB of other files; its texts in at most 60 other languages of 512 KiB each; no module but the simulated one, no connection out of the machine, and nothing that names the machine, its model or its system; all visitors together limited in connections, requests (100 a second) and commands (20 a second, 4 for one of them; 256 visitors told apart); what visitors did kept 10 minutes in the activity; the home made anew once its folder passes 100 MB and nobody asked for anything for 5 minutes, at 150 MB at once (A59) |

## Limits

Everything is bounded and written down: 50 homes in an installation (an
empty one costs about 1.6 kB of
private memory, measured on an SMHUB Essential); 5,000 values; 1,000 rules,
routines, scenes and recipes together; 200 runs at once in each home; one
pairing window per network, for one home at a time; an event bus of 1,024
messages; a line of 1,024 jobs to the database's writer and of 8,192 writes
nothing waits for behind them, after which a write is lost and the log says
so; live values (a radar's positions) at most every 200 ms per
device, from a module and to each screen, the latest of each value held
only while its device sends; 8 event connections for a person and 64 in all; readings
that change together written once for all of them, and on each connection
joined with what changes within 100 ms, at most 500 in a frame, but for what
a command brought, which goes at once; on the home's listener
and through the tunnel door a request's head (its line and headers) whole
within 30 s after the connection was taken (not after its first byte), and
on a kept-alive connection after the previous answer was flushed, or the
connection closed, and a
request whose body sends nothing for 30 s given up and its connection
closed, however long a body that keeps coming takes; at the core's stop a
request on the home's listener or through the tunnel door waited for at
most 5 s after the stop was asked, then cut off, and event connections
closed at once; an event connection silent for 120 s pinged, and closed when
it answers nothing 30 s after the ping or a frame of it is not written
within 30 s; a step budget per expression; a history buffer of
10,000 readings, state changes and activity entries, written every 2
minutes and at once at 7,500, beside at most one batch being written,
which it does not count: past its limit more are dropped and counted, also
while the writer stalls; while writes fail or one stalls, 10,000 summaries
that ended and 10,000 hours of time on waiting, the oldest 5-minute
summaries dropped first, then the oldest hourly ones, each counted, and a
failed write's batch kept to them before it is put back; the running
day's closed hours folded from their 5-minute rows, at most 26 hours per
value and use (energy/closed.rs); the usual's closed days, at most 8
people's six days (energy/usual_days.rs); one
SQLite writer, with 3 MiB of cache
across all database files; a memory cap per module from its manifest; three
restarts in ten minutes before a module is left stopped; four developer
modules, each with an id of 32 characters and no memory cap, and looked for
after 5 s, after 30 s, then once a minute at most while one is away; a record of changes
of a year, 10,000 rows and 4 MiB of versions; one replay at a time, of at
most 31 days, 200 values, 200,000 inputs and 10 seconds; 5 failed sign-ins
(passwords and second-step codes together) per user name and per network in
15 minutes, then a wait of 30 s doubling to at most 15 minutes, counted for
at most 1,000 networks, 1,000 user names the installation does not have
and 1,000 of its own, the oldest going first when a table is full (A83); a second step
confirmed within 10 minutes and 5 wrong codes, with 10 recovery codes; a
person's hours of at most 14 weekly periods; 500 single devices in a
person's rights; a replacement's check of at most 2,000 uses listed (the
rest counted) and 100 of the new device, a mapping of 200 parts, the last
20 replacements of a device kept; this machine's connections read when
asked, at most 16 with 16 addresses each, each answer from the kernel
awaited at most 500 ms into a buffer of 16 KiB; 20 links to other homes held
and 20 granted, 10 codes waiting, and per link 8 proxied requests at once,
300 a minute, 4 event connections and 200 devices shown; firmware updates
one per device and 32 in the home, 8 checks at once, a check ended after 10
minutes and an update after 24 hours; 32 groups of people in a home, each
named in at most 40 characters and inside one other at most, four levels
deep at most; 20 menu presets in a home, each named in at most 40
characters, and lists of at most 32 menu items or Settings sections, of
at most 32 characters each: a person's hidden items and order for every
screen and for each of three kinds, a preset's, a home's items left out
for everyone and those turned on and off for each of its people; 100 people in a home, 8 presence
sources per person, a leave delay of at most 30 minutes, a state stale for
24 hours becomes unknown, asleep for at most 16 hours, 20 sensors that
confirm the home is empty for at most 4 hours, a holiday of 90 days, 2
minutes to confirm an unlock after an arrival; 32 zones for people in a
home besides its own, of 50 m to 50 km (the home's 30 m to 1 km), a
person's own place at most every 10 s, counting for 15 minutes and kept
24 hours, a margin of 30 m or the place's accuracy at a circle's edge, the
map sent at most once a second with 100 people and 500 parts; quiet hours in at most 50
places, one timer for their start per home that turns things down then;
Adaptive Lighting in at most 50 places, 200 lights and 200 exceptions, one
timer per home for its next step, at least 60 s after the last; Room
Lighting in at most 200 rooms of a home, each with 50 lights, 20 sensors,
4 periods, an off time of 1 minute to 4 hours, a hold of at most 8 hours,
one timer and its last 20 runs;
four home modes, with one timer per home for the next start or end of
quiet hours while they make it Night; hunches worked out once a night from
at most 14 days and 100,000 entries of activity, 20 kept per home, 500
answers, "not now" for 7 days, a light's watch one timer a night; 50 lists, 500
items on a list, 200 characters in an item, 2,000 remembered items in a
home, an item ticked off folded away after 7 days, 64 undos of lists kept
for 30 s each, one timer for every list, 30 sections on a list, a trip to
the shops of at most 3 hours telling at most 50 people; for camera cards the
last still of 16 cameras of at most 2 MiB each, 16 MiB together with those
being read and sent, each gone 10 minutes after the last look, 3 cameras
asked at once, each at most every 10 s (60 s behind a maker's cloud) or 3 s
on a person's word, and an answer waited for at most 25 s; in chat
([Chat](#chat)), 200 conversations in a home and 50 in a flat, 100 members
in a group conversation, a message of 4,000 characters, 50 parts and 16 KiB
as stored, 20 mentions in a message, `everyone` in a conversation of more
than 20 members only from who runs it and the home, 12 different reactions
on a message, 5 pins in a conversation, 3 buttons with labels of 30
characters; a picture from a person of 512 KiB and 1,600 px with a small
form of 16 KiB, a camera's still of 2 MiB as taken, one picture a message,
2 uploads at once in the installation and 5 unused for a person, each
deleted after 10 minutes unused; a home's 100,000 messages and 64 MiB of
them and 200 MiB of pictures, a flat's 10,000 messages, 6 MiB and 3 MiB of
pictures, a conversation's newest 200 messages or newest 64 KiB of them,
whichever is less, never taken for a limit, and all chat of an
installation at most a tenth of the data disk and 1 GiB, beyond which new
pictures and then messages are refused (`storage_low`) and the home's
administrators get one notification; messages kept 365
days, pictures from people 90 and from automations 30, which in a building
no flat exceeds; a page of history of 50 messages, at most 100; a
conversation's first answer of 50 messages and 64 KiB, "what changed" of
500 and 256 KiB, an answer or a frame of chat of at most 256 KiB and a
chat change on the event bus of at most 2 KiB, a larger one's frames
waiting beside it, 16 and 512 KiB for each connection; 2 answers read from
the disk at once in the installation, one search and one saved file at a
time; 64
KiB of messages stored in one step; 4 chat files open at once, each opened
within 20 ms and closed after 5 minutes unused; a writing mark once in 3 s
from a person, shown 6 s and none above 20 members, a read mark written
at the core's minute with every mark that waits, a queue of 8 marks for
each connection, of 8 frames of a person's overview and badge and of 32
alerts, an outside channel told of
a conversation at most once in 10 minutes, "Seen" faces in
conversations of at most 20 members, unread counted up to 100; 64 changes
held for a topic while its state is read from the disk; a person's 30
messages a minute, 1,000 a day and 10 new conversations a day, an
installation's 120 messages a minute and 20,000 a day; from automations 10
messages a minute into a conversation, 60 an hour from one rule, 300 a day
in a home and one `everyone` in a conversation in 10 minutes; a rule
started by messages 20 times a minute, and by none that waited more than
10 minutes; what was written at a wall panel changed there for 5 minutes; a
wait for an answer of 7 days, and a routine's button nothing waits for
working 7 days; a retry's key checked for 8 days, or the home's keeping time
of messages when that is shorter; a page's queue of 100
messages for 7 days; a search of at most 20,000 messages, 8 MB of text or
50 ms of processor time, 50 results a page; erasing a home's chat and a
shorter keeping time taking effect after 7 days; in a building, 20 members
a home and 500 people with a sign-in, a flat's 100 devices and 1,000
values (raised up to 1,000 and 5,000), 64 event connections, commands to
one network at 10 a second in bursts of 40 and then a queue of 64 served
home by home, 10 invitations waiting for a flat, each for 7 days and one
use, a move-out at most 90 days ahead, a home's export of at most 16 MiB;
a home's package of at most 2 GiB with lines of at most 1 MiB, holding at
most 1,000 places, 1,000 devices, 1,000 documents, 501 screens, 500 people,
25,000 list items and 5,000 values, sent in pieces of 64 KiB with two
waiting (and up to 408 KiB the HTTP server holds ahead of a slow reader), read a bucket of time of every value at a time (activity 5,000
entries at a time) and written 2,000
lines a batch; one package and one uploaded backup waiting at a time; 10
backups kept, those beyond the newest taking together at most a tenth of the
data disk and 1 GiB, chat's own cap, the oldest going first and the newest
always staying; the
time on of at most 2,000 on and off values counted at once, a period of
energy of at most 400 days, with 500 parts in an answer; in a demo, for all
visitors together, 200 event connections, 100 requests a second to the API,
the event connection and the MCP server in bursts of 200, and the MCP
server's 120 calls a minute; the demo home's description of at most 200
requests, its past written at most 72 hours back, a point every 5 minutes;
of HomeSM's own update, one look or install at a time, each channel's file
read at most once a minute when a person asks and once a day by itself (one
timer), what the last look at each of the three channels found kept in
memory with its file, a channel file of at most 128 KiB read within 30 s, a
release's file of at most the size its channel file states (1 GiB
at most), fetched within 2 hours over at most 3 redirects, an archive of at
most 8,192 entries that unpacks to at most 1 GiB, a file of further root
certificates of at most 256 KiB and 32 certificates, progress sent at most
once a second, one version kept beside the installed program.

## Deliberately not built

- Compatibility with another home automation system: its formats, its API,
  its integrations, an import tool.
- A plug-in loader or a scripting language inside the core.
- A container or app platform.
- Wrappers around other people's servers for device protocols.
- Several cores that replace each other.
- Databases other than SQLite as the system's own store. Copying data to an
  outside database is a module.
- Speech recognition and video processing inside the core.
- In chat ([Chat](#chat)): encryption from end to end between people
  (A99); an existing chat server, or its protocol, inside HomeSM, and
  conversations between installations; voice and video calls, and an
  intercom; people from outside the home as members, and a two-way bridge
  to a Telegram group or a Matrix room (the conversation kind `bridge`, the
  member kind `outside` and a message's `origin` are kept open for it); a markup language, link previews,
  stickers and a picture search; a receipt for each message and reader; an
  automation that reads a conversation's past; an administrator's or a
  parent's view into other people's conversations; direct conversations
  between the flats of a building; a time limit on editing, and a record of
  a message's earlier wording; polls, since a question with buttons from
  the home does it.
