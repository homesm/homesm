# The calendars module

The module `calsync` ("Calendars") keeps the calendars of people's accounts
and links in step with HomeSM, both ways: Google Calendar, Outlook
(Microsoft personal accounts, through Microsoft Graph), iCloud, any CalDAV
server (Nextcloud, Fastmail, Synology, mailbox.org, Radicale) and calendars
read from their shared iCalendar link (Outlook's published calendar, a
school's, the bins'). It is a role of the HomeSM executable
(`homesm module calsync`, 24 MiB) and speaks the
[module protocol](../contracts/module-protocol.md#calendars). It offers
`setup`, `remove`, `refresh` and `calendar`, and four set-up conversations:
`link_calendar` ("Link a calendar", purpose `add`), `allow_writing` ("Allow
saving in this account", purpose `write`), `sign_in_again` ("Sign in
again", purpose `reconnect`) and `own_app` ("Use your own Google or
Microsoft app").

The core starts it when a person opens "Link a calendar"
([API](../contracts/api.md#synced-calendars)), which needs the right to
control the home (never for a guest whose rights hold at some hours, never
from away: through Remote Link or a tunnel module's door, the WireGuard VPN
or Tailscale), and keeps it running while any calendar is linked; it stops it 10 minutes
after the last calendar went and a set-up conversation of it was last
touched. A home without one runs no such process.

## Calendars and the index

Each calendar is a device of kind `calendar`, a service in no room, with one
part, `main`, with the capability
[`calendar`](../contracts/capabilities.md#the-catalogue): `write`, `change`
and `track` for an account's calendar, `track` for a link. Its events stay
in the module's store; the core keeps an index of what happens from a day
back to 37 days ahead, which the module keeps with `calendar.horizon`:

- a full set after each `subscribe`, after a calendar's first read and
  after each full read (a first sync, a token the provider let go), in
  messages of at most 500 occurrences, `left_out` past the index's 500 of a
  calendar;
- otherwise what changed: occurrences new or changed (`upsert`) and those
  gone (`remove`), each message one `version` more, told apart by a
  64-bit fingerprint of each occurrence sent, which is all the module
  keeps of the index in memory;
- at each midnight of the calendar's home, the day that comes into the
  stretch.

The stretch is the core's own: from the start of the day before the
home's today to 37 days after today's start, in the home's time zone,
which `calendar.configure` brings (`zone`) and the store keeps; the
calendar's own zone stands in until the core has said it.

An occurrence's id is its event's id, `~` and its original start
(`20261124T073000Z`, or `20261124` for an event of whole days). A meeting
the account's own attendee declined is `declined` (iCalendar's `PARTSTAT`,
Google's and Graph's `responseStatus`), and the module's own accounts among
an event's attendees are its `attendees`, by their `account.id`s (at most
50 addresses of an event are looked at): the core fills the event's people
with the owners of those accounts' calendars. A series is
expanded by the same reader as HomeSM's own calendars (`homesm-ical`), each
override in its series' place and each cancelled occurrence left out.

**What is kept.** An object with an occurrence in the window, or one that
lies ahead of it, is kept whole, so that an event more than 13 months
ahead shows once the window reaches it, though no read lists it again
unchanged. An object whose occurrences all ended before the window is not
kept, and one that ends before it is dropped at the calendar's local
midnight; leaving the window fires nothing. A read that lists a window
which moves with the time (Graph's `calendarView`, CalDAV's
`calendar-query`) drops an object it no longer lists that lies wholly
outside that window with no event; only one still inside it is
`removed`. The cap counts the objects kept: past it, those in the window
are kept first and then those ahead, the nearest first, and the read's
markers are not kept, so that what was left out is listed again at the
next read and comes in once there is room.

`calendar.range` answers from the store, within the window: a page of
occurrences (500 at most), the days that have some (400 at most), or one
event whole, with its notes, its repeat, the dates it leaves out and its
other version. A range that reaches past the window is answered for the
part inside it, a day of slack on each side, and the answer's `from` and
`to` say which stretch that is; only a range wholly outside it is
refused.

A Graph series is kept as its occurrences, as Outlook lists them, and its
master where a write of HomeSM's brought it: no read lists a master, so
it is never removed for not being listed. It goes with its series: as
`removed` when the series' occurrences all went while it still reaches
into the window, with no event when the series ended before the window.

A read and a write of the same calendar may be out at once: an object the
store holds otherwise than when the read went out was written meanwhile,
and the read leaves it as the write left it (a full read wipes none of
it) and keeps its markers as they were, so that the next read lists it
again. `calendar.state` tells the core how each calendar stands:
`ok`, `too_large` (past 5,000 objects), `stale` (not read for three of its
intervals), `unreachable` or `sign_in_again`, the account's provider, what
it lets HomeSM write (`granted`, `not_granted`, `password`, `none`), its app
(`built_in`, `own`) and whether the calendar is the account's own.

The module sends no values, and no `started`, `ended`, `soon` or `reminder`:
the core makes those from its index. It sends `added`, `changed` (with the
fields that changed) and `removed` when its store takes a change from the
account, and never:

- for a calendar's first read, a full read, the read after a new sign-in,
  or a calendar handed over;
- for the echo of its own write: a change whose mapped fields are what the
  last synced copy holds;
- for a copy of a HomeSM event (`copy_of`): the core applies a change found
  in it to the original.

A write from a command sends its event at once, with the command's cause.

## The providers

| Provider | Signing in | Reading | Writing |
|---|---|---|---|
| Google | the authorization code with PKCE: the person signs in on Google's page and pastes back the address `https://home-sm.com/signed-in/` shows; linking asks `calendar.calendarlist.readonly` and `calendar.events.readonly`, the first save asks `calendar.events` alone with `include_granted_scopes` | series and exceptions (`singleEvents=false`, `showDeleted=true`) from 35 days back, then `syncToken`; a 410 reads in full again; single events that ended before the window are dropped as they arrive | `patch` of only what changed with `If-Match`; an insert with an id chosen from the write's op; `sendUpdates=none` on every write; this occurrence by Google's instance id; this and following ends the series and inserts the rest |
| Microsoft (personal) | the device code at tenant `common`, a public client; linking asks `Calendars.Read offline_access User.Read`, the first save `Calendars.ReadWrite`; each refresh token is written as it comes | `calendarView/delta` over the window, page by page, then its delta link; the window is made again 30 days after it was made; where v1.0 refuses delta, `calendarView` with ETags compared | create with a `transactionId` from the write's op, change, delete; one occurrence by its instance, a series by its master (its recurrence moved along when its days move), its occurrences in the window read again after; "this and following" as below; a repeat Graph cannot say (more than one month day, a set position, hourly) is refused |
| iCloud | CalDAV at `caldav.icloud.com` with an app-specific password the steps help make | as any CalDAV | as any CalDAV; never Reminders |
| Any CalDAV | its address (or `/.well-known/caldav` on its host), a user name and a password | `getctag` and `sync-token` first, so an unchanged calendar costs one request; the first read (and one after the server let its token go) a `calendar-query` from 35 days back with no end, then `sync-collection` from the token read before it; a server without `sync-collection`, a `calendar-query` over the window each time with ETags compared; changed objects by `calendar-multiget` in batches of 50 | `PUT` with `If-None-Match: *` or `If-Match`, `DELETE` with `If-Match`; 400, 409 or 412 read the object again and merge |
| A link | its address, kept as a secret | `If-None-Match` and `If-Modified-Since`: an unchanged calendar is a 304; events told apart by their UID | none |

**The two refusals of work and school accounts** have their own words, and
both point to the calendar's published link: "Your organisation blocks this
sign-in" (Conditional Access, `AADSTS53003`) and "Your organisation's
administrator must allow HomeSM" (admin consent, `AADSTS65001`,
`AADSTS90094`).

**Apps.** Google and Microsoft sign in through HomeSM's own app, built in
(`HOMESM_GOOGLE_CLIENT_ID` and `_SECRET`, a web client;
`HOMESM_MICROSOFT_CLIENT_ID`, a public client), or the household's own
(`own_app`, kept in the store). A new sign-in uses the household's app when
it has one. Each account keeps the client its tokens were issued to and
refreshes with it; tokens issued to the online module's device client refresh
with `HOMESM_GOOGLE_DEVICE_CLIENT_ID` and `_SECRET`. The variables, and
`--google-client-id`, `--google-client-secret`,
`--google-device-client-id`, `--google-device-client-secret` and
`--microsoft-client-id` among the module's arguments, are read when it
runs. With no app at all, Google and Microsoft are not offered.

**A refused sign-in** (a refresh refused, as Google does after 7 days for
a project in Testing; a password changed) makes the account's calendars
`sign_in_again`: the core tells the calendar's owner. The calendars keep
their last copy, and the read after the new sign-in sends no events, so no
rule fires twice. An access token the provider refuses is renewed once
before the sign-in counts as refused.

## Writes

A write is a command on the one command path (`add_event`,
`change_event`, `remove_event`):

1. **Checked at once:** a link takes none (1002); an account that has not
   given the permission to write, or a CalDAV calendar not set to edit, is
   refused with 1007 and `account_write_needed`; a meeting with 1007 and
   `meeting`; past the outbox's limits with 1008; arguments that do not fit
   with 1003. `unique` finds an event of the same title and start, writes
   waiting included, and writes nothing.
2. **Taken durably** into the outbox with its `op`, and the event as HomeSM
   shows it until the account has it, in one transaction: the command ends
   `stored` for a core that reads it (`hello`'s `reads`), and a command sent
   again with the same `op` writes once. For a core that does not, it ends
   once the account has it, or `unknown` at its deadline.
3. **Delivered** by read-modify-write of the account's current object: only
   what the write names is set, every other property is kept as it was (in
   iCalendar every line HomeSM does not map: the organiser, attendees,
   `X-` properties, alarms it does not keep as reminders, attachments), and
   no write ever adds attendees. A field changed on both sides since the
   last synced copy is the account's, and HomeSM's value is kept 30 days as
   the event's other version (`calendar.range`'s `whole.other`), which a
   change restores.
4. **Retried** from 1 minute to 1 hour, and at once after the module
   starts again: the outbox survives a crash, `kill -9` included. The
   writes of one event go one at a time, in the order they were taken,
   each merged over what the one before it left. A write whose account is
   signed out waits an hour, or goes at once after the new sign-in.
5. **Given up** after 24 hours, or at once when the account refuses it for
   good: the event goes back to the account's version, HomeSM's is kept as
   the other version, and the module sends `write_failed` with `op`,
   `event`, `occurrence` and `reason`.

"This and following" ends the series before the occurrence and writes the
rest as a series of its own, as one write retried as a whole; the objects
it leaves are kept with the write's end, so the account's ended series is
no change at the next read. The rest takes the series' own fields with
the change, and the occurrences changed on their own and the dates left
out from the split on (moved by as much as the rest's start moved); a
series that a count ends keeps its end, the rest repeating as many times
as the old one had left from the split on (`COUNT`, which counts the dates
left out too); the series that ends keeps every line HomeSM does not map.
In Google the series' own changed occurrences (its exceptions, with
`recurringEventId`) from the split on are written onto the rest's
occurrences of the same days, read first for their ETag, and removed from
the old series; a cancelled one takes the rest's occurrence away. From the series'
first occurrence it is the series itself: changed or removed whole, never
ended before its own start (which is always its first occurrence, RFC
5545). In Outlook, where an ended range takes its occurrences with it,
the rest is made first (once: its `transactionId` comes from the write's
op), the changed occurrences and the dates left out are moved to it, and
the master's range is ended the day before the split last, so that a try
cut short is made again from what the account still holds; refused for
good at that last step, the rest made is removed again. It reads the old
series' occurrences to the series' own end (where a count ends it, to its
last; the rest then ends on that day), and for a series with no end
within the window; the master's changed and cancelled occurrences
(`exceptionOccurrences`, `cancelledOccurrences`) are asked for wherever
they lie, and a split that would leave one past what it read is refused
("Outlook holds changed occurrences of this series more than 13 months
ahead: split it in Outlook"), never cut. One whose repeat Outlook keeps by
a weekday of the month cannot move to other days, and is refused.

An occurrence moved with "all" moves the whole series by as much, from
the series' own start as the account holds it when the write goes out.
An occurrence is named by its event's id and its original start in the
module's one form (`20261124T073000Z`, `20261124`); any other, a
character of more than one byte included, is refused with 1003, and so is
a `scope` other than `this`, `following` or `all`.

**Copies.** A write with `copy_of` (only the core sends it, for an event's
"Also in"; `change_event` and `remove_event` with `copy_of` and no `event`
reach the copy the module made of that event) writes the original's id as Google's private extended property
`homesm_event`, Graph's single-value extended property, or
`X-HOMESM-EVENT`, and a rule's write its origin (`homesm_origin`,
`X-HOMESM-ORIGIN`). The module knows its copies and origins from its own
store only, never from a property it reads back. A private event is
written with its provider's private mark (`visibility`, `sensitivity`,
`CLASS:PRIVATE`).

## Polling

Every calendar is read at its interval (`calendar.configure`'s `every`, 5
to 60 minutes, 15 when linked), every 2 minutes while `calendar.watch`
says a person looks at it, and at once on `device.refresh` ("Sync now").
At most four reads and writes are out at once; a calendar that cannot be
reached is tried again later, up to an hour. Push is not used.

**After a start** the module trusts its store: a calendar is read when
its interval since the last read the store keeps is over (those due at
once, one after another 2 s apart), and its index is worked out once, as
the full set the core's `subscribe` asks for; the writes waiting go at
once. A read compares the account's objects with the ids and ETags the
store keeps, never reading the objects themselves for it.

## Calendars handed over

`calendar.adopt` takes the calendars the online module handed over through
the core: a link, or a Google calendar with its refresh token, the client
it was issued to and whether it may write. Each is answered with its
device here; an entry taken before answers the same device, so the move
can run twice. A calendar taken over sends no events on its first read.
The module hands nothing over itself (`calendar.handover` answers no
entries).

## Its files

`private/calsync.db` in its data folder, readable by the module's user
alone (SQLite, WAL, full durability): the accounts with their secrets
(refresh tokens, passwords, links, an own app's secret), the calendars and
their sync markers, every object with its last synced copy, the outbox, the
ops written in the last 48 hours, the other versions and the calendars
taken over. It is in no backup: the module answers `backup` without it,
and the core leaves a module's `private/` folder out when it copies the
folder of a module that is not running (module-protocol.md).
A restore keeps the machine's `private/`: on another machine nothing of
it comes along, and the calendars are read again after a new sign-in; on
the same machine the module keeps its
accounts and calendars while the home comes from the backup. The core
then holds what the two do not hold together as `link_again` (api.md,
"Synced calendars"): a calendar the module announces and the home has no
settings of, with no set-up conversation that names it, is nobody's, seen
by the administrators alone at `busy` and removed with its account after
30 days; a calendar of the home the module no longer lists stays empty.
Either is linked again by its owner.

A read that changed nothing writes nothing; a read that changed something
is one transaction of the changed rows. The time of the last read and a
sync token that moved without a change are kept in memory and written with
the next change, at most every 6 hours, or at shutdown.

## Limits

| What | Limit |
|---|---|
| Calendars | 20 a home (the core's `room` in `link_calendar`'s `setup.start`), 200 in the installation |
| Objects kept of one calendar | 5,000, in the window or ahead of it (`too_large` past it, with `left_out`) |
| The window read | 35 days back to 13 months ahead; an object that started before it is looked at 10 years past it for an occurrence still to come |
| The index of one calendar | 500 occurrences |
| One `calendar.horizon`, one `calendar.range` page | 500 |
| `calendar.range` in days | 400 days; a range past the window cut to it |
| Writes waiting | 500 a calendar, 2,000 in all |
| A write given up | after 24 hours |
| Other versions kept | 30 days |
| Reads and writes out at once | 4 |
| Set-up conversations open | 8 |
| A CalDAV object, a multistatus answer | 256 KiB, 4 MiB |
| A page of Google or Graph | 2 MiB; 20 pages of Google, 50 of Graph |
| Occurrences an Outlook split moves | the old series' to its own end, or within the window for a series with no end (a changed or cancelled occurrence past them: refused); 50 pages of 100 (past them it is refused) |
| A link's calendar | 2 MiB, read one event at a time: 5,000 events (by UID), 10,000 with their changed occurrences, each held to a CalDAV object's size (one past it is left out); the zones it defines are not kept, as a zone is read by its name |
| Memory | 24 MiB (`--memory-mib 24`) |

## How it is verified

- Unit tests: the iCalendar object kept line by line through a write, a
  series expanded with its override, Google's and Graph's mapping and
  their writes, the merge, the store across a reopen; what lies ahead of
  the window kept and what ended not, the cap leaving out the farthest and
  reading it again, an object that left a listed window going with no
  event, what ended dropped at the day's change, writes of one event in
  turn and no wake for a write that cannot start.
- Recorded answers, written as the providers' published interfaces give
  them, never a real account (`tests/google.rs`, `tests/graph.rs`,
  `tests/graph_writes.rs`): the sign-ins, a read-only save refused until
  the permission is given, a patch with `sendUpdates=none`, a clash and
  its restore, a copy, the 7-day refresh refused, the household's own app,
  calendars taken over, the device code, delta, rotating refresh tokens
  and the two refusals; two saves of one event in a row with no clash
  between them, and a split whose ended series is no change at the next
  read; in Outlook, the second permission by the device code, one
  occurrence changed, a series moved whole by dragging one occurrence,
  "this and following" with its changed occurrence and the date it
  leaves out moved and the old range ended last, a split moving a change
  of the 60th week to the rest of a series that ends in 18 months, and
  one refused for a change past the window of a series with no end, a
  Google split moving the series' own changed occurrence and keeping the
  count it had left (`tests/google.rs`), a split cut short made
  again after a restart with one series made, a removal from one
  occurrence on and of a whole series, occurrence keys and scopes of
  another form refused, and a range past the window cut to it.
- `tests/outbox.rs`: a write stored while the account was down survives
  `kill -9` of the module's process and goes out once after the restart.
- Against programs that are not HomeSM's, in containers
  (`tools/calendar-interop/run.sh`): Radicale from its own package both
  ways, "this and following" there as in Outlook, and nginx's official
  image serving a link with its ETag.
- With the real core (`tools/calendar-interop/core.sh`): a calendar of the
  online module handed over by link, keeping its device id, rule and card;
  a HomeSM event also in two Radicale calendars, a change made in one in
  Radicale reaching the original and the other copy; a meeting in Radicale
  refused and left byte for byte; a clash on one field and the restore of
  the other version; a write stored while Radicale was cut off surviving
  `kill -9` of the module's process; 12 Radicale calendars linked for the
  memory of the budget family.

The budget family (5 people, 12 synced calendars of 200 events each from
Radicale, 3 kept in HomeSM with 200 each), against the budgets, with
`tools/calendar-interop/core.sh budget`, on x86-64: the `release` build
for musl of `a933de39` with musl's own allocator (the program allocates with
mimalloc, about 0.15 MiB more in each process), in Docker with a quarter
of a processor (`CPUS=0.25`, about an SMHUB's one core). The budgets are
for an SMHUB (riscv64, one core, 488 MiB); this page has no figures of a
run there.

The program holds every role, so a process's resident size counts its
code: pages of the program's file, shared between the core and `calsync`,
which the kernel can drop and read again. The memory budgets are about
the private part.

| What | x86-64, `release` for musl | Budget | |
|---|---|---|---|
| `calsync`'s private memory | 1.9 MiB at rest after a start; 2.4 MiB once the family was made; 2.0 MiB after a day's changes | 4 MiB typical | within |
| `calsync`'s resident size | 11.4 MiB at rest after a start, of it 9.5 MiB code; 13.7 MiB once the family was made, of it 11.4 MiB code; peak 14.7 MiB | | the code is shared and droppable |
| What calendars add to the core, private, without SQLite's page cache: what calendars hold (the index, the buffer `calsync`'s messages are read into, the calendar devices with their values) | about 0.7 MiB at rest after a start | 0.8 MiB | within |
| What calendars add to the core, private, with SQLite's page cache of `home.db` | 0.88 MiB at rest after a start (3.1 to 3.9 MiB), of it about 0.2 MiB the page cache; 1.0 MiB after a day's changes; 1.9 MiB while the family was made, before a start | the cache outside the 0.8 MiB | the cache is `home.db`'s, at most 512 KiB a connection |
| What calendars add to the core, resident | 1.5 MiB (26.0 to 27.5 MiB); peak 33.9 MiB while the family was made | | |
| Processor time in the first 30 s after a start, with the family | `calsync` 0.07 s, the core 0.11 s | as little as can be | |
| Flash written by calendars | at rest `calsync` 0 bytes in 1,200 s that held a read of its 12 calendars; a day's changes the core 1.3 MB more than at rest and `calsync` 0.13 MB, about 1.5 MB a day in all; what the core writes for calendars at rest is not told apart from its own values | 3.5 MB a day | within |

How each was measured:

- **Memory**, from `/proc/<pid>/status`: `RssAnon` is the private part,
  `RssFile` the code, `VmRSS` the resident size and `VmHWM` its peak, read
  by `core.sh budget` 30 s after each start and at each point at rest.
  What calendars add to the core is its private part with the family less
  that of the same core started before it.
- **Processor time**, from `/proc/<pid>/stat`: user and system time in a
  process's first 33 s after a start with the family.
- **Flash**, the kernel's count of each process's written bytes
  (`/proc/<pid>/io`), which counts every page SQLite dirties, its `-shm`
  pages too: an upper bound. An SMHUB's kernel has neither
  `/proc/<pid>/io` nor `/proc/<pid>/smaps`; there the bytes of `write` and
  `pwrite` calls into the data folder are counted (`strace -f
  --seccomp-bpf`), those into `modules/calsync/` as `calsync`'s, a lower
  bound, as SQLite's `-shm` pages are mapped and not written with calls.

The core writes about 53 MB a day without any calendar: the machine's own
values (processor, memory, storage) each minute, into the history and the
statistics. They are not calendars' writes and are not in the budget.

What calendars add to the core with the family, at rest (x86-64; live
allocations counted by where they were made, in a diagnostic build):

- the index of 3,000 occurrences, 0.37 MB: 72-byte slots (0.22 MB) and
  their ids, uids and titles (0.15 MB), about 125 bytes an occurrence;
- the buffer the core reads `calsync`'s messages into: 16 KiB at first,
  grown to fit the largest (about 40 KB with the family; a message of
  the index carries at most 500 occurrences);
- the 12 calendars' devices, their values and settings, about 0.1 MB;
- SQLite's page cache of `home.db`, about 0.2 MB more than without the
  events kept in HomeSM. The cache is `home.db`'s, not the calendars':
  it is bounded (512 KiB a connection, 3 MiB for the caches of all the
  core's files together) and
  holds whatever of `home.db` was read last, so calendars do not raise
  it and use only room in it that the home's other data would otherwise
  use. It is outside the calendars' 0.8 MiB, which counts what calendars
  hold: the index, the buffer `calsync`'s messages are read into, and the
  calendar devices with their values. The cache is not cut, as reading
  those pages from the file again would slow every read of `home.db`.

## What it does not cover

- Push from Google or Microsoft: it needs a public address (Remote Link).
- Outlook's published links that turn away programs other than a
  browser: which request headers they take is found against a real link.
- Tasks and reminders lists of an account.
