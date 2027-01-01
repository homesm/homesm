# The other homes module

The module `homes` ("Other homes") shows chosen devices of other homes in
this one, for a person who looks after several homes (Multihome,
[API, "Several homes"](../contracts/api.md#several-homes)). A device of
another home becomes a device of this home with the same parts and
capabilities, live, its commands passed on to the home it belongs to, so
that rules, routines, scenes and cards use it as they use any other. It is a
role of the HomeSM executable (`homesm module homes`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`.

## When it runs

Only while this home holds a link to another home. The core starts it with
the first link (and at start, when there are links), and stops it when the
last link goes; it is not turned on and off by hand, and the technical page
of modules lists it only while it runs. A home without links has no process,
connection, memory or timer of it. A linked home with no device shown here
has no connection either: the module opens one event connection per linked
home from the first device shown from it, and closes it with the last.

## What the core tells it

Its two set-up conversations are the core's own, never offered to people
(they have no `purpose` and no network lists them):

- **`links`**: the links there are, each with its id (`l_…`), the other
  home's address (`http://host:port`), the link's token and the home's
  name. The core sends it each time the module connects and whenever a
  link is added, renewed or withdrawn. A link the module knows that is not
  among them is forgotten with its devices.
- **`show`**: a device of a linked home to show here: the link, its
  address, token and name, and the device's id there. The module reads the
  device from the other home (`GET /api/v1/devices/{id}`, within 4 s) and
  reports it; the core answers the person with the new device
  (`POST /homes/{id}/devices`).

The tokens live in the core's `secrets.db` and in the module's memory,
never in its data folder.

## Devices

- **Ids** are `<link>.<id there>` (`l_7f2k9qzd.d_hall`). A device's network
  is its link: each linked home with devices shown is a network of the
  module's own (no `type`: a connection, not a radio network), titled with
  the home's name and `running` while its core answers, `failed` with "not
  reachable" or "withdrew the link" otherwise.
- **What a device is** comes from the other home: its declared kind, maker,
  model and model code, its parts with their kinds, capabilities, features
  and limits. Its name there is the device's `suggested_name` when it is
  first shown, so the core gives it the same name, numbered only when
  another device shown from the same home has it; screens add the home's
  name to it ("Hall lamp · Home-1"), so it is never mistaken for this home's
  own hall lamp. The module never keeps the name. It keeps what each shown
  device is, without names, in `shown.json` in its data folder, so that it
  can report its devices before their home answers.
- **No room here.** A lamp in another home's hall is in that home: the core
  refuses a room for it (`422` at `/place`), and screens group such devices
  by their home ("From Home-1", folded after the rooms on the home screen, a
  group of its own in the list of devices). They are not new devices to
  place: they were brought in on purpose.
- **Values and events** arrive on the other home's event connection
  (`values:<device>`), with their own times and quality, and are passed on
  as they come. A device's availability is the one the other home reports
  while its core answers; when it does not, every device shown from it is
  `offline`, its values `unavailable`, and people see "Home-1 not
  reachable".
- **A device removed there**, or one the link may no longer see (the
  person's rights there changed), stays here `offline` until it is removed
  here.

## Commands

A command is sent to the other home's API
(`POST /api/v1/devices/{id}/command`) with the link's token, within 4 s,
and answered `accepted` when that home accepts it. Its outcome follows from
the other home's operation on the event connection, with that home's
evidence prefixed by its name ("Home-1: the lamp reported on"). The other
home checks the link's rights as it checks any person's, protected kinds
included: a refusal there is a refusal here (error 1007), a device it does
not know is 1001, a home that cannot be reached is 1006 with "Home-1 is not
reachable". A command still waiting when the connection ends is `unknown`.

## Rules across homes

A rule, routine or scene that names a device of another home depends on
that home ([rules](../contracts/rules.md#where-it-runs-what-it-needs)): its
state says so (`depends_on`), screens mark it "Depends on Home-1", and a
rule does not start while that home cannot be reached; its trace says
"Home-1 cannot be reached".

## Who sees them

A device shown from another home is a device of this home for everyone
here, people who have not turned Multihome on included: with this home's
rights for it, a small home badge on its tile, "From Home-1" on its page
and "Home-1 not reachable" when so. Showing one needs the right to
configure this home; what it may do there is what the link's person may do
there, seeing and controlling, never more.

## What it was verified with

- **Two homes on one machine**, each a HomeSM of its own with simulated
  devices, linked with a code: a device of the other home shown here and
  used in a rule, the other home stopped, and the link cut
  (`crates/homesm/tests/multihome.rs`).
- **Not verified:** two homes apart from each other, each on its own network.

## Limits

| Limit | Value |
|---|---|
| Linked homes | 20, as the core allows |
| Devices shown from one home | 200 (the topics of one event connection) |
| Event connections | one per linked home with devices shown |
| A frame or an answer from the other home | 1 MiB |
| Commands waiting for an outcome | 64 |
| Time for the other home to accept a command, to describe a device | 4 s |
| Trying a home again | after 5 s, 15 s, 30 s, then every minute |
| Memory cap | 32 MiB |

## Backup

The module's backup is `shown.json`: what the devices shown are. The links
and their tokens are in the core's own files, so a home restored elsewhere
keeps its links; the other homes' addresses must still be reachable from
there.
