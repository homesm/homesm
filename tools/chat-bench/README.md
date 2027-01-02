# chat-bench: what chat costs

The measurements of [chat](../../docs/architecture.md#chat) that
[docs/targets.md, "Chat"](../../docs/targets.md#chat) names: chat never turned on,
turned off again, on and idle, in use, at the limits, and what it writes and
takes on the disk. The same scripts run on a PC and on a hub, and take the
[figures](#the-figures) again for any build.

| File | What it is | Where it runs |
|---|---|---|
| `core.sh` | starts and stops a core, and reads its process from `/proc`: own memory (`RssAnon`), open files and which of them are chat files, threads and their context switches (wake-ups), processor time (`utime` + `stime`), bytes written (`/proc/<pid>/io`); the machine's load average and the processor's clock beside each reading; the sectors written to the device that holds the data folders (`/proc/diskstats`); a count the kernel does not keep it says as `not kept by this kernel`, never as 0; it refuses to start a core where something already answers on the address; it ends the readings of a figure that failed where they run (`core.sh end`); POSIX sh and what a hub's busybox has | where the core runs |
| `core-test.sh` | the test of `core.sh` and `hub-kernel.sh`: points `core.sh` at a folder that stands for an SMHUB's `/proc` (no `/proc/<pid>/io`, no `/proc/<pid>/smaps`, no clock) and then at the real `/proc`, and checks each reading; checks that `core.sh end` ends its own readings and no other's; with a program, starts a core and checks that a second start on its address is refused | where the core runs |
| `hub-kernel.sh` | `core.sh` as on a hub's kernel, for a figure's texts on a PC: `bench.mjs --core-sh tools/chat-bench/hub-kernel.sh` | on the PC |
| `hub.sh` | a hub's run from a PC: copies the programs and `core.sh` into a scratch folder on the hub's flash, checks that the hub is ready, takes the figures, fetches the cores' own logs, removes the folder; every address and folder from variables (below, "On a hub") | on the PC (Git Bash on Windows) |
| `bench.mjs` | the driver: sets each home up through the API as people would (the first run, `POST /people`, signing in, `PUT /chat`, `POST /chat/conversations`, messages), holds event connections as pages and the phone app do, writes, and asks `core.sh` what the process did; Node 22 with its own `fetch` and `WebSocket`, nothing installed | on the PC, or on another machine against the core over the network |
| `probe/` | the probe: the program as `crates/homesm` makes it, with a global allocator that counts what Rust holds, by the size of its blocks, and says it with what SQLite holds at each `SIGUSR1`, and where the blocks still held were taken between two `SIGUSR2` (below); built apart from the workspace, in the build cache, never in a program that is shipped | built in the builder image; runs where the core runs |
| `logs/` | the runs, as text | |

Each measurement has a data folder of its own, `<data>/chat-bench-<name>`;
`core.sh` refuses to start a core on, or empty, any folder whose name does not
begin with `chat-bench-`, so it never touches a home's own data. The bench's
people get passwords made at random for the bench; they and the sessions are
kept in `--state` (`chat-bench-<name>.people.json`, mode 0600) and printed
nowhere. A core's own log stays in its data folder.

## What is measured

Medians are of 5 starts unless the line says otherwise. "Less never on" is
against the chat build with the same home and the same connections, chat
never turned on; "the build before" is commit `b8511a11`: `main` before chat,
with the one change outside chat that changes the core's memory for everyone,
one router for the listener and Remote Link, so that it is not counted as
chat's.
Memory, open files and threads are read 20 s after the connections were
answered; wake-ups are the context switches of every thread over an idle 60 s,
with nothing connected sending anything.

A timed figure (a delay or a processor time) carries the machine's state,
read before and after it, the reading with the higher load kept: the 1-minute
load average from `/proc/loadavg`, and the processor's clock where it can be
read, `/proc/cpuinfo`'s "cpu MHz" and each processor's `cpufreq`
(`scaling_cur_freq`), lowest to highest, or "clock not readable here" (an
SMHUB's kernel gives neither). Under WSL2 `/proc/cpuinfo` gives one figure for
every processor (3,686 MHz on this PC at every reading) and there is no
`cpufreq`, so the clock there does not show the PC's slow state. When the load
was at or above half the processors (`--high-load 0.5`), the figure is taken
again at once and the lower run kept; the log and the table give both runs.

Every delay has the round trip to the core beside it: at the start of each
figure, and of each round of `load`, once its first core answers, the driver
takes the median of 20 `GET /api/v1/health` one after another, and gives each
delay as measured and less that round trip. Over Tailscale every delay holds
one round trip (17 ms at the median to the hub); on the PC it is under 1 ms.
The verdict is the delay's as measured.

Wake-ups are held to the target's "no more than the same build
(within 2 a minute)": the chat build's count a minute less the reference's at
most 2, and fewer never a miss; the build before's own count moves by 1 to 2
from start to start. With a chat file open, up to 3 more a minute are taken as
what rides the minute's tick (its call to the writer and the answer). The
core pings a connection it heard nothing from for 120 s, and the bench's
connections send nothing of their own while wake-ups are counted, so one
ping a connection each two minutes is counted too: half a wake-up a minute
for each of the 6 connections counted over, 3 a minute. The build before
pings no connection, and an idle 60 s from 20 s after the connections were
answered holds no ping (each comes 116 to 120 s after a connection's last
frame); the longer stretches of `idle` hold one for each connection.
`RssAnon` leaves out what was moved to swap (a hub has zram swap), so each
reading also gives `VmSwap`; a memory figure holds only while that is 0.

**What a kernel does not keep.** An SMHUB's kernel keeps neither
`/proc/<pid>/io` (no task io accounting) nor `/proc/<pid>/smaps` (no
`CONFIG_PROC_PAGE_MONITOR`). `core.sh` says each count it cannot take as
`not kept by this kernel` (one it may not read as `not readable here`), never
as 0, and each figure built on one says `not measured here`, with no verdict.
Around each figure but `size`, and around each stretch that `load`, `floor`,
`wide`, `where` and `bus` time, the bench reads the sectors written to the
block device that holds `--data` (`/proc/diskstats`; the device is found from
the mount of that folder in `/proc/self/mountinfo`, and the disk it is a
partition of is given beside): the whole device's count, every process's
writes to it, given beside the core's own `write_bytes` where there is one,
and for a message less the idle run's. The kernel writes a stretch's pages
back up to about 30 s later, so a stretch's count holds some of the stretch
before it and leaves some of its own to the next; over a whole figure that
evens out. On a hub with the home's services stopped the bench's core is
nearly all that writes; on this PC the device is the WSL2 disk that holds
every Docker volume, and other containers' builds count too.

**The written figures** (`load`'s, a message with and without its readers'
marks) are the process's own `write_bytes` where the kernel keeps it, with
the device's count beside it. Where the kernel keeps no count of the
process's own but the device's (a hub's),
they are the device's count over the stretch less what the idle run wrote in
the same length of time, a message, held to the same target, and the figure
says what it is: every process's writes to the device that holds the data,
taken with the home's services stopped, so an upper bound for the core's own.
Where neither is kept (on such a kernel, a data folder on no block device,
one in memory say), they read `not measured here`. The target of the one
without marks, about 25 KB, is told beside it and judged in the table below,
on the PC and on a hub alike: the bench gives that figure no verdict of its
own.

**A figure that fails** (a request answered with an error, a core that does
not start, a reading that cannot be taken) says `FAILED` and why, stops every
core it started and ends the readings it was taking where they run, each
with the sleep it waits on (`core.sh end`; on a hub too), and the next figure
given is taken; the summary names the figures that failed, and `bench.mjs`
ends 1.
When `never` or `step` failed, the figures after it in the same run go without
that comparison and say so, rather than take an earlier run's from `--state`.
`core.sh start` refuses where something already answers on the address, so
that a core left by a run that was killed is never measured in another's
place.

| `bench.mjs` | Figure | How | Target |
|---|---|---|---|
| `step` | a stored step of chat, taken first | the core's test `a_stored_step_on_this_flash` (`crates/homesm-core/src/chat/tests_messages.rs`), from the test program `--tests`, run by `core.sh tests` in a data folder of the bench's own (`TMPDIR`), on the disk that holds the home's data: a message of 200 characters stored alone through the home's queue as the route stores it (the writer's step, its commit with the chat file's full durability, and what the writer tells after it), 101 times; and a commit of one page on the same file alone | (the step the other targets that hang on one are set from: `other`) |
| `never` | never turned on | the build before and the chat build, each on a home of its own made the same way (6 people), 6 then 12 connections holding what a page holds besides chat (`system`, `places`, `devices`, `operations`, `menu`); also the core alone, 2 s after its start | the core's own memory within 16 KiB of the build before; no chat file or folder; the same open files and threads; no more wake-ups than the build before (within 2 a minute, one ping a connection each two minutes counted) |
| `off` | turned off again | chat turned on, 30 conversations with a message each and 30 more in Family, turned off; then as `never` | the same as never on, the kept file closed on the disk |
| `idle` | on and idle | 6 people's 6 connections holding their overview (`chats`) and badge (`chat_count`), Amy's also Family, 30 conversations; then the time until the file is closed, and the wake-ups a minute with the file open (180 s) and closed (120 s) | at most 32 KiB held, read once the file has closed; while it is open, its writing connection counts under SQLite's caches, at most 96 KiB a file; the file closed at the minute's tick after 5 minutes unused, an open subscription being no use; no wake-up of its own: no more than never on (within 2 a minute, one ping a connection each two minutes counted; what rides the minute's tick while a file is open aside) |
| `load` | a message to 12 connections | 6 people, each with a page holding Family and a phone holding the overview and badge; 120 messages a minute of 200 characters (the installation's pace) for 10 minutes, less an idle run of the same connections; also minute by minute; a stretch of the floor (below) before and after, in the same process and home, and the figure also as so many floors; `load` is taken `--rounds` times (3), each on a home of its own, and each of its figures is the median of the rounds | at most 2 ms of the core's processor time |
| `load` | written for a message | `write_bytes` of `/proc/<pid>/io` over those 1,200 messages less the idle run, the device's own count beside it; on a kernel without that count, the device's own count less the idle run (above, "The written figures"); then 5 minutes with the readers' pages moving their read marks as a page does (at most once in 2 s), and a stretch of the floor after them | 3 pages of the log, about 25 KB with the checkpoint (`what_a_message_writes`) |
| `load` | on and in use, a family | `RssAnon` at its highest during those 10 minutes (read once a minute and at the end), less never on with 12 connections | at most 0.5 MiB more |
| `load` | from a POST to another screen | 100 messages, one at a time from each person in turn, timed from the writer's request to the frame on another person's page holding Family | median of 21 at most 50 ms; 95 in 100 within 200 ms |
| `load` | a person's overview | `GET /chat/conversations` with 30 conversations: the first after a start, with the file closed (5 starts), and asked again (21) | at most 100 ms |
| `floor` | the floor | a plain write of the home that never reaches chat: the first person's colour changed (`PATCH /people/<id>`; its event is presence's, which no connection holds), at load's pace (120 a minute) and with load's 12 connections, in the home of `load`: stretches of `--floor-s` (60 s) alternating with `--floor-rounds` (5) stretches of load's messages, in the same process, home and connections, each stretch of messages over the mean of the two floors beside it; the floor's own processor time a change, each stretch's; each less an idle run of the same connections (`--marks-s`, 300 s) | (told, not held to a target: below) |
| `other` | the home's other writes | the home of `load`, 12 connections: 60 changes of a person (`PATCH /people/{id}`, a write of `home.db` on the writer that also stores chat's steps) sent alone, then 60, each sent the moment the 6 people have each just sent a message (their 6 requests on their way first, not waited for), a round every 3.1 s (the installation's pace) | held up by at most one stored step: the median and the 95 in 100 more than alone within `step`'s median and 95 in 100 |
| `wide` | a message to 64 connections | 8 people with 8 connections each, all holding Family; 120 messages a minute of 4,000 characters for 150 s, less an idle run; a stretch of the floor before and after at the same 64 connections, and the figure also as so many floors; `--rounds` times, the median kept, as `load` | at most 8 ms of processor time |
| `where` | where a message's processor time goes | not a figure of the budget: the same message with no connection, with connections holding nothing of chat, with pages holding Family only, with phones holding the overview and badge only, as in `load`, and 4,000 characters with and without pages; 60 s each | (says which part costs what) |
| `files` | chat files open at once | one installation, 6 homes with chat on, each home's overview asked in turn, 3 rounds; the files open after each | 4; opening one within 20 ms |
| `building` | at the limits | a building of 25 flats and 500 people with a sign-in (below), 64 connections (8 people in each of 8 flats); chat never on, then on in those 8 flats with 50 conversations each (a flat's limit); 3 starts each | at most 1 MiB more; 4 files open at once |
| `bus` | the event bus | a household of 100 (`--bus-people`), all in Family, each with a page holding what a page holds besides chat, the overview, the badge and Family, the writers' 6 pages also the home's values (`values:<the home>`, as a home screen); the simulated module on with 500 sensors made by number (`--bus-sensors`, its `scale` set-up), each with 4 values reporting every 10 s (`--bus-report-s`); 6 people write 120 messages a minute of 200 characters for 120 s (`--bus-s`) while the values flow on the same bus; the frames counted from the pages' subscriptions to the end, the values' 20 s alone before the writing among them | no page loads again: no `reload`, no `state` of a topic after its first (a resync, or a change read from the disk), every message to every page as a change |
| `probe` | what is held, counted: chat's own state | not in `all`: probes of both builds (`probe/`), never on alone and with 6 and 12 connections (3 starts each), then the home of `idle` with the file open and after it closed; what Rust holds and what SQLite holds (`sqlite3_memory_used`), each less the same reading never on, by the size of Rust's blocks, with `RssAnon` beside; `--probe-sites yes` also says where the blocks of 256 B or more still held were taken, the probe's own bookkeeping counted apart, and with it chat's own state as counted below ("The probe"); `--probe-idle no` (never on only) or `open` (and the file open) | chat's own: within 16 KiB never on; at most 32 KiB once the file closed; the chat file's connection at most 96 KiB a file |
| `size` | the program | the sizes of the programs given, release builds: each pair (`--base` and `--program`, `--base-riscv` and `--program-riscv`) labelled by the machine its programs are for, as their ELF headers say; the PC's figure, left out of `all` with `--remote` | at most 1 MiB added for RISC-V |
| `tests` | the file after 50,000 messages | the core's test `a_chat_file_of_50_000_messages` in `crates/homesm-core/src/chat/tests_messages.rs`, from `--tests`, run by `core.sh tests` as `step` is; opening the file on the writer and a person's overview on it | opening at most 20 ms; the overview at most 100 ms |
| `tests` | what one message writes | the core's test `what_a_message_writes` in the same file, run as above: the bytes added to the log, and with the checkpoint that copies them into the file, for a message, one with a mention, an edit, a reaction, a read mark, and the core's minute that writes the marks of a message's readers | 3 pages, 4 with a mention; about 25 KB with the checkpoint |

`all` runs every figure of `bench.mjs` in the order of the table, `step`
first, then `never`: `other` holds the home's writes to `step`'s figure (kept
in `--state` as `chat-bench-step.json`), and the others compare with `never`'s
results (`chat-bench-never.json`). With `--remote` it leaves `size` out (a
PC's figure). Several figures may be given at once (`bench.mjs never load
floor`), taken in that order. The core's test program for `--tests` is built
as the programs are ("On a PC").

**The floor.** A message's processor time alone says little on a machine whose
speed moves: on this PC the same build read 1.4 to 1.8 ms a message for seven
minutes of one round of `load` and 6.2 to 8.9 ms for the rest of it. The floor is the platform's own cost of one plain write
request, taken in the same process with the same connections at the same
pace, so that each processor figure is also told as so many floors of its own
neighbouring stretches. The profile of a message's processor time on the PC
(2026-11-25) checked it, and the ratio does not settle into one figure: in
stretches of 62 s alternating in one process, a message of 200 characters to
12 connections was 1.6 to 5.5 floors from round to round, and the floor itself
has a slow state as messages do (0.92 to 1.25 ms a change in 6 of 15 rounds,
2.2 to 3.7 ms in 7 of them). The ratio is told beside each figure, not held to
a target; the figures keep their own targets.

**The building.** The contract's building at its limits: 500 people with a
sign-in, 20 members a home. The bench's has the building's administrator and
499 residents in 25 flats (`--flats 25 --each 20`, the last flat one less).
The 64 connections are the building's limit, as the target names.

## The figures

Each figure is its newest reading; the logs are named at the end
([Logs](#logs)). The build before chat, which every "less" and "against" is
measured to, is `main` before chat with the one router for the listener and
Remote Link.

**The PC.** An x86-64 desktop (24 processors, of two kinds: fast and
efficient), Windows with Linux 6.18 under WSL2, the builder
image, the data on the build cache's volume; release builds for x86-64 (musl,
as an SMHUB's), stripped. Other builds ran on it meanwhile: the load column is
the 1-minute load average of the 24 processors beside the figure (for memory,
the median of the readings). Memory, reads and writes are taken as they are.
The processor times move by two to three times from run to run, and follow the
machine's load the wrong way round: the same set-up of the same build read
1.29 ms a message at a load of 8 to 13 and 4.5 to 6.6 ms at a load under 1;
most likely the processor runs its slower cores, or runs slower, while the
machine is idle. So two builds are compared side by side, and the hub's
reading, on one processor, decides.

**The hub.** An SMHUB Essential: one T-Head C906 core, 489 MiB,
Linux 6.18.17, its HomeSM services stopped, a scratch folder on its f2fs
flash. The PC reached it over Tailscale: 17 ms round trip at the median, which
every delay holds. One round and 3 starts for each figure. The event bus had
250 sensors reporting every 5 s, the same 50 values a second as 500 every
10 s.

The table's memory and processor times were read with musl's allocator; what
mimalloc, the program's allocator, changes is
[below](#the-allocator).

| Figure | Target | On the PC | | Load | On the hub |
|---|---|---|---|---|---|
| A stored step of chat on the data folder's flash (`step`: the core's test, its optimised build, on the cache's volume): a message of 200 characters stored alone through the home's queue, 101 times (median / 95 in 100) | (the step the home's other writes are held to) | 0.81 / 1.01 ms; a commit of one page on the same file alone 0.25 / 0.62 ms | | 2.4 | 12.85 / 16.76 ms; a commit of one page alone 4.70 / 7.28 ms (load 0.53 of 1) |
| Never turned on: memory of the core alone, 2 s after its start | within 16 KiB of the build before | −16.0 KiB (2,652 against 2,668) | meets | 2.7 | +68 KiB (3,780 against 3,712; 3 starts): **misses** |
| Never turned on: memory with 6 / 12 connections | within 16 KiB | +8 / +16 KiB (3,512 / 4,344 against 3,504 / 4,328) | meets | 2.7 | −696 / −1,456 KiB (3,844 / 3,916 against 4,540 / 5,372; 3 starts): meets |
| Never turned on, the probe: chat's own state, alone / 6 / 12 connections: what Rust holds, chat build less the build before; SQLite's 9,808 B more are home.db's pages of chat's two empty tables, not counted; `RssAnon` beside: the row above | within 16 KiB (16,384 B) | 5,580 / 9,880 / 14,980 B | meets | | not taken |
| Never turned on: a chat folder; `GET /chat` | none; `{"on":false}` | none; `{"on":false}` | meets | | none; `{"on":false}`: meets |
| Never turned on: chat files open, open files, threads | 0; the same | 0; 31 / 31; 2 / 2 | meets | | 0; 34 / 34; 2 / 2: meets |
| Never turned on: wake-ups in an idle minute | no more than the build before (within 2 a minute, one ping a connection each two minutes counted) | 11 / 10 | meets | 2.7 | 28 / 10 (medians of 3 starts; the chat build's main thread woke 22 to 28 times a minute, the build before's 9; the PC on the same pair: 24 / 12): **misses**, 18 more a minute |
| Turned off again: memory less never on, 6 / 12 connections | the same (within 16 KiB) | 0.0 / +28 KiB (3,512 / 4,372 against 3,512 / 4,344) | meets / **misses** | 6.4 | not taken |
| Turned off again: chat files open; the kept file | 0; on the disk | 0; 118,784 B | meets | | not taken |
| Turned off again: open files, threads, wake-ups | the same; wake-ups no more than never on (within 2 a minute, one ping a connection each two minutes counted) | 31 / 31, 2 / 2, 9 / 11 | meets | 6.4 | not taken |
| On and idle: the file closed after its last use | at the minute's tick after 5 minutes | 357.8 s | meets | 8.4 | 355.7 s: meets |
| On and idle: memory held, 6 people, 6 connections, 30 conversations, the file open | at most 32 KiB held and 96 KiB for the open file (128 KiB) | +392 KiB (3,904 against 3,512) | **misses** | 8.4 | +380 KiB (4,224 against 3,844 never on with 6 connections; 3 starts): **misses** |
| On and idle, the probe: the chat file's writing connection, what SQLite holds with the file open less once it closed (its cache of 64 KiB, its schema and its 16 prepared statements, lookaside off; home.db's pages the same in both); `RssAnon` beside: the row above | at most 96 KiB a file (98,304 B) | 160,152 B | **misses** | | not taken |
| On and idle: memory held after the file closed (the last start's reading) | at most 32 KiB | +216 KiB (3,728 against 3,512; +224 KiB once the connections closed too, against the chat build never turned on, alone after its start) | **misses** | 8.4 | +120 KiB (3,964 against 3,844; the connections closed too: 3,964 KiB, never on alone 3,780 KiB): **misses** |
| On and idle, the probe: chat's own state after the file closed, 6 connections: what Rust holds less never on, less the transport's buffers (tungstenite's, by where they were taken: 27,412 B against 5,466 B never on); SQLite's 9,640 B more are home.db's, not counted; `RssAnon` beside: the row above | at most 32 KiB (32,768 B) | 8,918 B (Rust 30,864 B less the transport's 21,946 B); everything held, Rust and SQLite, 40,504 B | meets | | not taken |
| On and idle: wake-ups a minute, the file open / closed / never on | no wake-up of its own: no more than never on (within 2 a minute, one ping a connection each two minutes counted; with the file open, what rides the minute's tick aside) | 10.0 / 8.0 / 11 (in the idle 60 s of each start: 11 / 11) | meets (closed: fewer than never on; the log's MISSES counts fewer as a miss) | 8.4 | 25.0 / 7.0 / 28 (in the idle 60 s of each start: 27 / 28): meets (never on itself misses the build before's 10, above) |
| On and idle: threads | no task of its own | 2 / 2 | meets | | 2 / 2: meets |
| A message of 200 characters to 12 connections: processor time | at most 2 ms | 2.575 ms, the median of 2.575, 2.952 and 2.567 (the second round taken again at a load of 15.4: 3.9, then 3.0) | **misses** | 3.8, 15.4, 1.1 | 27.192 ms, one round, its stretch of messages 300 s (568 messages; 27.1 to 27.5 ms minute by minute; load 0.84 of 1), 4.40 floors of the floor beside it (5.96 / 6.39 ms a change): **misses** |
| Read for a message of 200 characters as in `load` (`rchar`: the disk and the system's cache) | (says what the work is) | 11,481 B, the median of 11,481, 19,364 and 11,407 (2.3 to 16 KB a minute in the first and third rounds) | |  | not measured here: the kernel keeps no `/proc/<pid>/io` |
| Written for a message, 1,196 messages less an idle run | about 25 KB with the checkpoint | 26,549 B, the median of 26,549, 29,586 and 26,158 (as the checkpoints fall) | meets (about 25 KB) | | 28,088 B, the flash's own count over the 300 s of messages less the idle run (`mmcblk0p7`, every process's writes with the home's services stopped: an upper bound for the core's own): meets (about 25 KB) |
| Written for a message with its readers' marks (6 pages moving them) | | 28,569 B, the median of 28,569, 30,225 and 27,407 (the marks wait for the core's minute) | |  | not taken |
| Processor time for a message with its readers' marks | (no target) | 3.490 ms, the median of 3.490, 2.970 and 4.899 | | 2.4, 6.9, 8.4 | 37.782 ms (load 0.59 of 1) |
| `what_a_message_writes`: a message, the log / with the checkpoint | 3 pages (about 12 KB) / about 25 KB | 12,392 / 24,680 B (`tests`, the optimised test program) | meets | | not taken |
| `what_a_message_writes`: with a mention | one page more | 16,512 / 32,896 B (4 pages) | meets | | not taken |
| `what_a_message_writes`: an edit, a reaction | (reported) | 12,392 / 24,680, 8,272 / 16,464 B | |  | not taken |
| `what_a_message_writes`: a read mark, written at the core's minute | (reported) | 4,152 / 8,248 B (nothing before the minute) | |  | not taken |
| `what_a_message_writes`: the minute that writes the marks of 3 readers of a message and clears its work to do, in one step | (reported) | 12,392 / 24,680 B (3 pages) | |  | not taken |
| Flash in a day at the installation's limits, worked out (below) | at most 1 GB | 0.53 GB with a mark for each reader of each message merged to one step a minute, 0.84 GB when each minute's messages land in 14 conversations; 0.57 GB as the bench measured marks (28,473 B a message) | meets | | at most about 0.7 GB, from the flash's own count (20,000 messages of at most 33 KiB, every process's writes counted: an upper bound) |
| On and in use, a family: memory at its highest during 10 minutes of writing | at most 512 KiB more | +528 KiB, the median of +512, +620 and +528 (4,856, 4,964 and 4,872 against 4,344 never on with 12 connections, 5 starts) | **misses** | 3.8, 15.4, 1.1 | +592 KiB (5,596 against 5,004; one round): **misses** |
| From a POST to another person's page: median of 21 | at most 50 ms | 4.5 ms, the median of 4.5, 3.6 and 6.0 | meets | 3.3, 4.8, 3.2 | 72.1 ms; about 55 ms less the round trip of 17 ms (one round, load 0.20 of 1): **misses** |
| The same, 95 of 100 | within 200 ms | 20.5 ms, the median of 7.8, 20.5 and 22.2 | meets | 3.3, 4.8, 3.2 | 123.4 ms; about 106 ms less the round trip: meets |
| The home's other writes, each sent the moment 6 people have each just sent a message (`other`, 60 changes; median / 95 in 100) | held up by at most one stored step (0.81 / 1.01 ms, `step`) | 7.3 / 15.7 ms against 5.7 / 13.8 ms alone: 1.6 / 1.9 ms more (the six messages' answers: 10.9 / 23.6 ms) | **misses** | 1.9 | 82.5 / 89.7 ms against 36.5 / 43.3 ms alone: 46.0 / 46.4 ms more, against one step of 12.85 / 16.76 ms (the six messages' answers 206.3 / 227.2 ms; load 0.38 of 1): **misses** |
| A person's overview, 30 conversations: the first after a start / again | at most 100 ms | 3.1 / 2.0 ms, the medians of 2.9, 17.2, 3.1 and 1.1, 2.0, 2.6 | meets | 3.3, 4.8, 3.5 | 103.3 / 49.5 ms; about 85 / 32 ms less the round trip (one round): **misses** / meets |
| A message of 4,000 characters to 64 connections: processor time | at most 8 ms | 14.628 ms, the median of 15.372, 14.628 and 14.257 | **misses** | 1.0, 8.3, 0.9 | 83.370 ms, one round (load 0.72 of 1: 273 messages in 150 s, about 109 a minute got through, not 120; 85.3 to 86.3 ms minute by minute), 9.78 floors of the floor beside it (8.57 / 8.47 ms a change): **misses** |
| A message of 4,000 characters to 64 connections: what the connections got, and read | (no connection reads the disk for a change it was told) | each connection 593 frames for 296 messages (296 changes of Family, 296 of the overview, a badge), every message a `changed` and none a `state`; the core read 109.2 KB a message in 27 reads (the median of three) | meets | | each connection 554 to 793 frames for 273 messages (273 changes of Family, 273 of the overview, up to 238 alerts, a badge), none closed; the reads not measured here: meets |
| The event bus: 100 members of Family, each with a page holding it, the overview and the badge; 6 writing 120 messages a minute for 120 s; 500 sensors of the simulated module reporting every 10 s (101 values a second on a writer's page) | no page loads again | 0 of 100 pages: no `reload`, no `state` after the first, each page 241 of the 241 messages as changes; 28.0 ms of processor time a message to the 100 pages (less the same pages idle with the values flowing); a second run, its frames counted from the pages' subscriptions: the same 0 of 100 and 241 of 241, 5.9 ms a message | meets | 1.8, 0.3 | with 250 sensors every 5 s, the same 50 values a second (500 at once did not answer within the simulated module's deadline there): 88 of 100 pages loaded again (1,172 reloads), each page 0 to 207 of the 207 messages as changes, the writers' pages 4.2 values a second (111 in the idle 20 s before; load 1.92 of 1): **misses** |
| Chat files open at once, 6 homes used in turn | 4 | 4 (the one used longest ago closed) | meets | | not taken |
| Opening a chat file (small files) | at most 20 ms | 1.0 ms | meets | 0.9 | not taken |
| The file after 50,000 messages (`a_chat_file_of_50_000_messages`; `tests`, the optimised test program) | (reported) | 17,326,080 B, 347 B a message; compacted 15,409,152 B; without the retry's keys 10,510,336 B, 210 B a message (as written, the file moves with the order in which the concurrent writes landed) | | 3.8 | not taken |
| Opening that file on the writer / a person's overview on it, closed and open | at most 20 ms / 100 ms | 0.18 ms / 1.6 and 1.2 ms (the optimised test program) | meets | 3.8 | not taken |
| At the limits: a building of 500 people with a sign-in, 64 connections, chat on in 8 flats of 50 conversations: memory subscribed / in use (`RssAnon`, the transport's buffers and the 4 files' connections among it; not probed) | at most 1 MiB more | +2,352 / +2,476 KiB | **misses** | | not taken |
| At the limits: chat files open at once, 8 flats writing in turn | at most 4 | 4 | meets | | not taken |
| The program, x86-64 | (stated) | +2,247.6 KiB (40,639,744 to 42,941,312 B); with mimalloc 188,296 B more | |  | (the PC's) |
| The program, RISC-V, cross-built in the builder image | at most 1 MiB (1,024 KiB) added | +2,490.9 KiB, with mimalloc in the chat build alone (40,059,032 to 42,609,696 B) | **misses** | | (the PC's) |

Where a message's processor time goes (`where`, 60 s each, 120 messages a
minute, on the PC; the medians of three runs, lowest to highest in brackets),
with the reads of the core's process (`rchar`: the disk and the system's
cache, and the requests' own bytes):

| Set-up | Processor time | Reads a message |
|---|---|---|
| 200 characters, no event connection | 4.48 ms (1.29 to 4.66) | 1.7 KB |
| 200 characters, 12 connections holding nothing of chat | 5.60 ms (1.29 to 6.64) | 7.4 KB |
| 200 characters, 6 pages holding Family only | 7.59 ms (4.91 to 8.36) | 7.8 KB |
| 200 characters, 6 phones holding the overview and the badge only | 9.05 ms (2.93 to 9.48) | 11.6 KB |
| 200 characters, as in `load` | 9.57 ms (3.88 to 9.91) | 14.0 KB |
| 4,000 characters, no event connection | 5.26 ms (4.31 to 5.95) | 67 KB |
| 4,000 characters, 6 pages holding Family only | 5.95 ms (1.72 to 7.59) | 79 KB |

### What misses, and its cause

Each figure that misses its target, where in the core the cost is, and what
would bring it within. A figure is never moved by changing how it is measured.

**On the hub the processor is the limit.** A message of 200 characters to 12
connections costs 27.2 ms (4.4 floors of a plain write of the home there), one
of 4,000 characters to 64 connections 83.4 ms (9.8 floors), so that at the
installation's pace the latter needs more than the one core, and the event bus
with 100 pages and the module's values overruns it: the connections fall
behind and load again. The home's other writes wait 46 ms more behind six
messages, which take about 150 ms of the core between them. The flash is not
the limit: a stored step is 12.85 ms, a page's commit 4.7 ms, and a day at the
limits stays under 1 GB counted at its widest. Chat never turned on wakes 28
times a minute against the build before's 10, the 18 more all on the core's
main thread; on and idle the chat build wakes no more than that: 25 a minute
with the file open, 7 once it closed.

**The program: 2,490.9 KiB added for RISC-V, against 1 MiB.** By the sections
of the two programs (`readelf`, at a build with 1,998.8 KiB added): code
(`.text`) +1,460.9 KiB; its unwinding tables +421.2 KiB (`.gcc_except_table`
+295.0, `.eh_frame` and its header +126.2: the release builds unwind on a
panic, so each function that holds something to drop has its table); constants
+52.7 KiB; relocations and tables of pointers +62.9 KiB. The code, by symbols:
1,121 KiB in functions of `homesm_core::chat`, 108 KiB in the rules crate
(chat's trigger, step and checks), about 130 KiB of library code made for
chat's types, and about 95 KiB of the core's other changes for chat. Chat's
own, the largest first: the 36 route handlers, each a future of its own with
its extraction, its body and its answer, 229 KiB with their drop code; the
steps the routes hand the writer, 122 KiB; pictures 59 KiB; the night 55 KiB;
`live::emit_in`, what the writer tells the connections, 42.7 KiB, the largest
function; erasing, saving, the settings and the person's own settings 32 to
42 KiB each. Every step of chat on the writer and every read of a chat file
off it box their closure and answer (`on_file_boxed`, `read_boxed`), so that
this code is made once and not for each caller. The rest is chat's own logic:
within 1 MiB only with about half of it gone. What would cut more, none of it
measured: one future for each path of chat with its methods inside, answers
serialised from structs rather than built as `json!` trees, and the parts used
least (saving, erasing, the night's pictures) in less code.

**The home's other writes: 1.6 / 1.9 ms more than alone (median / 95 in 100),
against one stored step of 0.81 / 1.01 ms.** A change sent the moment six
people have each just sent a message waits, on the writer that stores
home.db's changes and chat's steps alike, for about two steps' time. Most
likely (no profile was taken): the six messages are stored in one or two steps
(`write::drain` takes the first alone and those that came meanwhile together);
after each step `drain` takes the writer once more to clear the step's work
(`todo::cleared`), which `step` does not time, since `submit` is answered
before it; and with connections the writer's turn makes the frames of the
change for them (`live::emit`), which `step`, taken with no connection, does
not time either. What would bring it within, once a profile says which part it
is: the frames made off the writer's turn, or the clearing without a turn of
the writer of its own.

**On and idle, the file open: the chat file's connection holds 160,152 B by
the probe, against 96 KiB a file.** With SQLite's lookaside off: its cache of
64 KiB, the schema of the file's 7 tables and 11 indexes (about 50 KB) and the
16 statements rusqlite keeps prepared (about 51 KB). Within 96 KiB only with
fewer statements kept, or a smaller schema.

**On and idle, after the file closed: +216 KiB of `RssAnon`; chat's own state
is 8,918 B by the probe, which meets 32 KiB.** Counted as below ("The probe"):
what Rust holds more than never on, 30,864 B, less the transport's buffers
(tungstenite's write buffer keeps the room of the largest frame a connection
was sent: 27,412 B for the 6 against 5,466 B never on), and home.db's 9,640 B
of pages, not counted. The rest of the 216 KiB is memory the allocator kept.

**Turned off again: 0.0 / +28 KiB (`RssAnon`) with 6 / 12 connections.** What
`RssAnon` shows beyond the probe is memory the allocator kept after the start;
most likely the night's first look at the kept file at the start (a file not
looked at is due at once), which opens the file and frees it again; not pinned.

**A message of 200 characters to 12 connections: 2.58 ms against 2 ms on the
PC.** What is left is the request, the stored step, the frames for each reader
and the 12 sends.

**A message of 4,000 characters to 64 connections: 14.63 ms against 8 ms on the
PC.** No connection reads the disk for a change it was told. A row of 4,000
characters spills to a page of its own, which SQLite reads whole for each key
it compares in this `WITHOUT ROWID` table: the walk that stores it and the one
that tells it read several pages.

**On and in use, a family: +528 KiB against 512 KiB.** The file is open
throughout, and its writing connection holds 160 KB; the connections' write
buffers hold the room of the largest frame each sent, which `RssAnon` counts
and the probe does not. Fewer statements kept on the chat file would bring it
within.

**At the limits, a building of 500: +2,352 / +2,476 KiB against 1 MiB
(`RssAnon`).** It holds the 4 open files' writing connections (160 KB each, as
`idle`'s probe reads one); the 64 connections' write buffers (up to 1.38 MB
once Family holds 33 messages), which are the transport's and not chat's; and,
of chat's own, the conversation each connection holds and their reads' channels
(about 110 KB) and the 8 flats' rosters and rules' indexes (about 60 KB).

### The allocator

The musl builds allocate with mimalloc (its version 3) in place of musl's own
allocator, in every role of the program
([dependencies](../../docs/development/dependencies.md)): it keeps freed
memory for reuse where musl's gives it back and takes it again. Its settings
for a small machine are compiled in (`.cargo/config.toml`): the room it
reserves is committed as it is used and reserved 32 MiB at a time, no
transparent huge pages, no large pages; freed memory goes back to the system
once a second has passed, at the allocator's next work after that (it has no
thread or timer of its own). The modules the core starts from the program
also commit the pages of larger blocks as they fill
(`MIMALLOC_PAGE_COMMIT_ON_DEMAND`, set by `crates/homesm-core/src/host.rs`;
mimalloc has no compiled-in default for it), and so does the phones module,
which a service manager starts (its service files in `packaging/`). SQLite allocates apart, with
musl's allocator.

**Side by side on the PC (2026-11-27, `logs/2026-11-27-pc-allocator.log`).**
The release programs for x86-64 with mimalloc against the same program with
musl's allocator, each in a container of its own at the same time, judged by
the ratio:

- A message of 200 characters to 12 connections: 1.672 against 2.090 ms over
  `load`'s 10 minutes, 0.80 (minute by minute 0.72 to 0.92; 1.42 against 1.94
  floors); between the floor's stretches 7.793 against 8.897 ms (0.88,
  stretch by stretch 0.73 to 1.06, the PC in its slow state) and 3.931
  against 4.621 ms (0.85, 0.65 to 0.85). The plain write of the floor: 0.95
  and 0.92.
- A message of 4,000 characters to 64 connections (`wide`, 2 rounds): 10.811
  against 18.226 ms (0.59; the rounds 0.66 and 0.52) and 7.753 against 9.696
  ms (0.80; 0.75 and 0.81); 2.87 against 5.04 and 3.61 against 4.77 floors.
- Blocks taken a message: the program's, not the allocator's: the probe
  counts what Rust takes over the system's allocator in either build
  (below, "The probe"): 2,797.2 against 2,799.6 a message at 12 connections
  and 4,199.3 against 4,195.2 at 64 (`allocs`, `allocswide`).
- Memory (`RssAnon`, medians of 3 starts): never on, the core alone 3,788
  against 3,056 KiB (+732), with 6 connections +664 and with 12 +652; on and
  idle, the file open 4,476 against 3,488 (+988) and after it closed 4,280
  against 3,252 (+1,028); on and in use, a family, at its highest 4,684
  against 3,764 (+920); 64 connections before and after `wide`'s messages
  +668 to +768. The same build against itself reads within 12 KiB. mimalloc
  holds a page of 64 KiB for each size of block in use, partly touched, and
  the process keeps musl's allocator for SQLite beside it; freeing at once
  (`MIMALLOC_PURGE_DELAY=0`) takes about 150 KiB of it back, its pages kept
  fewer (`MIMALLOC_PAGE_FULL_RETAIN=0`) nothing.
- What a module's cap counts (`VmData`; the simulated module at its cap of
  64 MiB during the API check): 4.0 MiB with musl's allocator, 15.6 MiB with
  mimalloc committing its pages whole, 8.6 MiB as the core starts it now;
  the core itself 8.3, 20.3 and 13.6 MiB, its `RssAnon` the same in both of
  mimalloc's.
- Every module costs memory too, since each is a process of the same
  program: each of the program's 40 modules started on its own as the core
  starts it, idle, 9 s after its start, holds 120 to 164 KiB more `RssAnon`
  with mimalloc (147 on average; the simulated module 388 against 236 KiB)
  and about 4 MiB more `VmData` (about 7.0 against 3.0 MiB, the caps 24 to
  64 MiB); neither the purge delay nor fewer full pages kept changes that.
  A hub's cost is the core's plus about 0.15 MiB for each module it runs.
- Threads 2 and 2, open files the same; wake-ups in an idle minute never on
  27 against the same run's 24 for the build before (the build before
  against itself 22 against 23), on and idle with the file open 25 against
  its own 27 never on: mimalloc has no thread or timer of its own.
- The program: RISC-V 42,609,696 B against 42,477,720 (+128.9 KiB), so
  2,490.9 KiB over the build before chat, where the cap is 1 MiB; x86-64
  +188,296 B.

Not measured on the hub: a message's processor time and its memory with
mimalloc. There the two programs are taken in turn, the hub having one
processor, and the memory is counted over the core and the modules it runs,
not the core alone. Never on is judged against a build before chat made with
the same allocator, since otherwise the allocator's own room counts as chat's.

### Flash in a day, worked out

From `what_a_message_writes`, with a mark for each reader of each message,
merged to one step a minute: 20,000 messages of 24,680 B with their
checkpoint are 494 MB; the test's minute that writes the marks of 3 readers of
a message and clears that message's work to do, in one step, is 3 pages,
12,392 B to the log and 24,680 B with the checkpoint (the members' page, the
message's and the lookup of work to do), so 1,440 minutes a day of such steps
are 36 MB: **0.53 GB a day** in all. When each minute's 14 messages land in 14
conversations, each minute's step writes each conversation's members' page
and message page and the lookup's, 29 pages, about 238 KB with the
checkpoint, 343 MB a day: **0.84 GB** in all. Both are within 1 GB.

### Logs

`logs/` keeps the runs as text, named by the day and the machine. In the hub's
logs the hub's address, the PC's name and the hub's user are replaced by words.
What the figures above were read from:

| Log | What it holds |
|---|---|
| `2026-11-25-pc-jg.log`, `-jg-load.log`, `-jg-building.log`, `-jg-probe.log` | `never`, `off` and `idle`; `load`, three rounds; `building`; the probes counting chat's own state |
| `2026-11-25-pc-p3.log`, `-p3-check-bus.log` | `size`, `step`, `other`, `bus`, `tests`, and `wide` in three rounds; `bus` again |
| `2026-11-25-pc-p2.log` | `where`, three rounds |
| `2026-11-25-pc-2.log` | `files` |
| `2026-11-26-pc.log`, `2026-11-26-pc-rise.log` | two builds side by side, the way a PC's timed figure is judged |
| `2026-11-26-pc-frame-once.log` | a change's frame and an alert made once for the readers who see them alike, side by side with a build that makes them for each: `floor`, `wide`, and the probes' blocks taken a message |
| `2026-11-27-pc-allocator.log` | mimalloc against musl's allocator, side by side |
| `2026-11-25-smhub.log`, `2026-11-26-smhub.log` | the hub: `never`, `idle`, `load`, `other`, `wide`, `bus` and `step`; then `never`, `load`'s messages, `wide` and `idle` again, with notes of how they were taken |

The other files are runs of builds between these.

## On a PC

In the builder image, from the repository's root. The two release programs for
x86-64 (the release build's target and allocator, as an SMHUB's), the build
before chat from a worktree at its commit, in a target folder of its own:

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh cargo zigbuild --release --locked --target x86_64-unknown-linux-musl -p homesm
git worktree add --detach ../chat-bench-base b8511a11
(cd ../chat-bench-base && HOMESM_TARGET=homesm-target-8 sh packaging/run.sh env CARGO_TARGET_DIR=/target/baseline \
  cargo zigbuild --release --locked --target x86_64-unknown-linux-musl -p homesm)
```

Copy both into `/target/chat-bench/bin/` (as `homesm-chat` and `homesm-base`;
the RISC-V ones as `homesm-chat.riscv64` and `homesm-base.riscv64`, the same
commands with `--target riscv64gc-unknown-linux-musl`). The core's test
program, for `step` and `tests` (`--tests`): an optimised build of
`homesm-core`'s tests, for this PC, and cross-built for a hub; cargo names
the program it built on its line `Executable` (the first) and in
`target/<target>/release/deps/homesm_core-<hash>`:

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh -c 'cargo test --release -p homesm-core --locked --no-run 2>&1 | grep Executable'
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh -c 'cargo zigbuild --release --tests --locked --target riscv64gc-unknown-linux-musl -p homesm-core \
  && ls -t /target/riscv64gc-unknown-linux-musl/release/deps/homesm_core-* | grep -v "\.d$" | head -1'
```

Copy them as `homesm-core-tests` and `homesm-core-tests.riscv64`, then, about
three and a half hours (`load` and `wide` three rounds each, and `floor`):

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh node tools/chat-bench/bench.mjs all \
  --program /target/chat-bench/bin/homesm-chat --base /target/chat-bench/bin/homesm-base \
  --program-riscv /target/chat-bench/bin/homesm-chat.riscv64 --base-riscv /target/chat-bench/bin/homesm-base.riscv64 \
  --tests /target/chat-bench/bin/homesm-core-tests \
  --data /target/chat-bench/data --log tools/chat-bench/logs/<date>-pc.log
```

The data folders go on the cache's volume, a real disk: `write_bytes` counts
nothing on a `tmpfs`. One figure alone: `bench.mjs <figure>` with the same
options. Nothing else should build or run on the PC meanwhile; when it must,
the load average beside each timed figure says so. The core's tests alone, in
the test build (an unoptimised one):

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh cargo test -p homesm-core --locked a_chat_file_of_50_000_messages -- --ignored --nocapture
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh cargo test -p homesm-core --locked what_a_message_writes -- --nocapture
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh cargo test -p homesm-core --locked a_stored_step_on_this_flash -- --ignored --nocapture
```

`core.sh` itself is tested on any Linux by `core-test.sh`: it points `core.sh`
at a folder that stands for an SMHUB's `/proc` (the process's own files but
`io` and `smaps`, `/proc/cpuinfo` without the clock, a `/sys` without
`cpufreq`) and checks that each count it cannot take reads `not kept by this
kernel` and none reads empty; at stand-ins for processors whose clocks differ
and for a data folder on a partition of a flash (the partition and its disk
read from `mountinfo`, `diskstats` and `/sys/dev/block`, as on a hub); that a
status file this user may not read reads `not readable here` (run as another
user than root, who reads every file); that `hub-kernel.sh` links only the
process a command names; that `core.sh end` ends this `core.sh`'s readings,
one of them started through `hub-kernel.sh`, with their sleeps and the files
they kept in `/tmp`, and leaves running a copy's at another path and a shell
whose command line only holds a reading's words; then at the real `/proc`;
with a program, it
starts a core and checks that a second start on the same address is refused.
The first argument is a folder on the disk whose device is read:

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh tools/chat-bench/core-test.sh /target/chat-bench/test /target/chat-bench/bin/homesm-chat
```

A figure's texts as a hub's kernel gives them, on the PC: `--core-sh
tools/chat-bench/hub-kernel.sh`, which runs `core.sh` on such a folder for
every reading (starting and stopping act on the real process). Shorter
`--load-s`, `--marks-s`, `--wide-s` and `--floor-s` try the bench out without
taking its figures.

### The probe

`RssAnon` counts what the allocator took from the system and kept, so it
cannot tell what is held from what was freed. The probe counts what is held:
`probe/build.sh` builds the program as `crates/homesm` makes it (its
`main.rs`, its dependencies as the workspace gives them, the release
settings with thin link-time optimisation and line tables), with a global
allocator that counts every block Rust holds, by its size, and SQLite's own
count (`sqlite3_memory_used`: SQLite allocates apart from Rust). It counts
over the system's allocator, in place of the program's mimalloc, which
`build.sh` leaves out: what Rust holds and the blocks it takes are the
program's, whichever allocator serves them, and the `RssAnon` beside a
probe's reading is musl's allocator's. It is built
apart from the workspace, in the cache (`/target/chat-bench/probe-src` and
`probe-target`), and lands in `/target/chat-bench/bin`; no program that is
shipped holds it. At `SIGUSR1` it writes one line to its log; at a first
`SIGUSR2` it begins to note where each block of 256 B or more is taken, at
the next it says which of them are still held, by the place in the code
(`HOMESM_PROBE_RECORD=1` notes from the start). `core.sh alloc` and
`core.sh sites` ask a probe, and only a probe (its program's name holds
`probe`), since any other program ends at these signals. Probes of both
builds (the build before from its own worktree, where `probe/` is copied):

```bash
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh tools/chat-bench/probe/build.sh probe-chat
(cd ../chat-bench-base && cp -r ../chat-bench/tools/chat-bench/probe tools/chat-bench/ && \
  HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh tools/chat-bench/probe/build.sh probe-base)
HOMESM_TARGET=homesm-target-8 sh packaging/run.sh node tools/chat-bench/bench.mjs probe \
  --program /target/chat-bench/bin/probe-chat --base /target/chat-bench/bin/probe-base \
  --data /target/chat-bench/datax --starts 3 --settle 10 [--probe-sites yes]
```

A probe of one change is built from the worktree with that change, under
a name of its own.

What the probe holds to the targets is chat's own state. The transport's buffers are the connection's, not chat's:
tungstenite's write buffer keeps the room of the largest frame a connection
was sent, and its read buffer; with `--probe-sites yes` they are the blocks
whose first place outside the standard library is tungstenite's, and are
left out of both readings that are compared (the home of `idle` after the
file closed, and never on with 6 connections). home.db's pages in its
bounded cache are home.db's, not chat's: what SQLite holds more never on is
the pages of chat's two empty tables, which the start reads, and once the
file closed no chat file is open, so what SQLite holds more then is
home.db's. The chat file's own connection, its cache, schema and prepared
statements, with lookaside off (`docs/architecture.md`), is what SQLite
holds with the file open less what it holds once the file closed, home.db's
pages the same in both. The probe's own bookkeeping of where blocks were
taken is counted apart from what is held (`book_bytes`), so that recording
changes no reading. Each row gives `RssAnon` beside it.

## On a hub

On a test hub, with its lock taken: the hub's
own HomeSM services stopped for the time of the measurement, the bench's
programs and data folders in a scratch folder of their own on the flash that
holds the home's data (`/opt/chat-bench`, f2fs, beside `/opt/homesm/data`),
never the home's own data folder. The driver runs on a PC and `core.sh` on the
hub. `hub.sh` does the plain parts from the PC, from the repository's root,
with every address, user and folder taken from variables that the person who
runs it sets; none of them is written into the repository or the log (the log
names a core on another machine by its port alone):

| Variable | What it is |
|---|---|
| `HUB_REMOTE` | a script that runs one shell command on the hub, `sh $HUB_REMOTE '<command>'`, its standard input passed on: `smhub-docs/scripts/hub-ssh.sh` is one, with the login in its own credentials file; or `HUB_SSH` |
| `HUB_SSH` | `<user>@<address>`, for `ssh` with a key |
| `HUB_URL` | how the PC reaches the bench's core on the hub: `http://<address>:18390` |
| `HUB_LISTEN` | what the bench's core listens on there (`0.0.0.0:18390`) |
| `HUB_HOME_PORT` | the port the home's own core answers on there (8090) |
| `HUB_DIR` | the scratch folder on the hub's flash (`/opt/chat-bench`): a full path whose last part begins with `chat-bench` |
| `CHAT_PROGRAM`, `BASE_PROGRAM`, `TESTS_PROGRAM` | the RISC-V programs on the PC, out of the cache |
| `HUB_STATE`, `HUB_LOG`, `HUB_FETCH` | on the PC: the bench's people and sessions (`out/hub-state`), the log (`out/hub.log`), the cores' own logs once fetched (`out/hub-logs`) |
| `BENCH_OPTS` | more options for `bench.mjs` (`--rounds 1 --starts 3` and so on) |

`hub.sh` sets `MSYS_NO_PATHCONV=1`: in Git Bash a word such as
`/opt/chat-bench/core.sh` given to a Windows program (Node) is otherwise turned
into a Windows path, and the bench would ask the hub for a file that is not
there. A command with the hub's paths typed by hand in Git Bash needs it too.

Over Tailscale every delay holds the round trip from the PC to the hub (17 ms
at the median to the hub, 12 to 110 ms): `bench.mjs` gives it beside every
delay, and the delay less it. From a PC on the hub's own network the delays
are nearer the home's.

A hub's kernel keeps no count of the core's own writes: its written figures
are the flash's own count over each stretch less the idle run's for the same
length, a message, held to the same target as the PC's ("The written
figures", above). That count is every process's writes to the device that
holds the scratch folder, and is the core's only while the home's services
are stopped (step 3): with them stopped it is an upper bound for the core's
own, and the figure says so.

A figure that fails on the hub has its readings ended there: `bench.mjs` runs
`core.sh end` on the hub through `HUB_REMOTE` or `HUB_SSH`, as every other
command, which ends the readings of the scratch folder's `core.sh` and the
sleep each waits on, found by their command lines in `/proc`. Ending the ssh
on the PC would leave a reading sleeping on the hub to the end of its
stretch, beside the next figure. A remote command that ends with its session
needs a terminal on the hub (`ssh -tt`), which turns each line's end into two
characters and would change the programs that `put` sends on their way, and
cannot be asked of a `HUB_REMOTE` script such as `hub-ssh.sh`.

1. Build the two RISC-V programs and the RISC-V test program as above, and
   take them out of the cache into the worktree's git-ignored `out/`:

   ```bash
   HOMESM_TARGET=homesm-target-8 sh packaging/run.sh sh -c 'mkdir -p out && cp /target/chat-bench/bin/homesm-chat.riscv64 /target/chat-bench/bin/homesm-base.riscv64 /target/chat-bench/bin/homesm-core-tests.riscv64 out/'
   ```
2. Set the variables, make the scratch folder as root and give it to the
   hub's login user, then copy the programs and `core.sh` into it:

   ```bash
   export HUB_REMOTE=<smhub-docs>/scripts/hub-ssh.sh HUB_URL=http://<the hub's address>:18390
   export CHAT_PROGRAM=out/homesm-chat.riscv64 BASE_PROGRAM=out/homesm-base.riscv64 TESTS_PROGRAM=out/homesm-core-tests.riscv64
   sh <smhub-docs>/scripts/hub-ssh.sh --root 'mkdir -p /opt/chat-bench && chown <the login user> /opt/chat-bench'
   sh tools/chat-bench/hub.sh put
   ```
3. Stop the hub's HomeSM services: the core and the services beside it, which
   do not stop with it (each is a service of its own, as the package's `prerm`
   stops them; `rc-status -a` shows the core, its phones' service and
   its Thread service). Leave Tailscale, sshd and the network
   alone. Then `hub.sh check`: neither the home's core (its port, 8090) nor
   anything on the bench's port answers, and no program of the scratch folder
   runs.

   ```bash
   sh <smhub-docs>/scripts/hub-ssh.sh --root 'rc-service homesm stop; rc-service homesm-phones stop;
     [ -x /etc/init.d/homesm-thread ] && rc-service homesm-thread stop; true'
   sh tools/chat-bench/hub.sh check
   ```
4. Take the figures, in the order that fits the time there is. `all` takes
   every one, `step` first, on the hub's flash (its figure is the step that
   `other` holds the home's writes to), and leaves `size` out: `size` is the
   PC's, run there with the RISC-V programs.

   ```bash
   BENCH_OPTS='--rounds 3' sh tools/chat-bench/hub.sh run all
   sh tools/chat-bench/hub.sh fetch
   ```

   `run` is `bench.mjs` with `--remote tools/chat-bench/hub.sh` (which runs
   each of `core.sh`'s commands on the hub), `--core-sh`, `--program`,
   `--base`, `--tests` and `--data` in the scratch folder, and the variables'
   `--listen`, `--url`, `--state` and `--log`. The core's measurement tests
   (`step`, `tests`) run from `homesm-core-tests` in `chat-bench-step`,
   `-writes` and `-file` of the scratch folder, where each makes its home
   (`TMPDIR`); `core.sh` checks each data folder's name (`chat-bench-…`)
   before it starts a core or a test on it or empties it. A figure that fails
   stops the cores it started and ends its readings there, and the next is
   taken; after the run `hub.sh` ends any reading of the scratch folder's
   `core.sh` and stops any program of the folder still running there. `fetch`
   copies each data folder's core log and the tests' output into `HUB_FETCH`,
   for a figure that failed.
5. Remove the scratch folder, start the services again, those beside the core
   first, as the package's `postinst` does, and check that the home's core
   answers on its port and the folder is gone:

   ```bash
   sh tools/chat-bench/hub.sh clean
   sh <smhub-docs>/scripts/hub-ssh.sh --root 'rc-service homesm-phones start;
     [ -x /etc/init.d/homesm-thread ] && rc-service homesm-thread start; rc-service homesm start'
   sh tools/chat-bench/hub.sh after
   ```

The hub has one processor: the building's 500 people and the event bus's 100,
and their sign-ins, take longer there, and nothing else may run during
`load`, `floor`, `other`, `wide` and `bus`, whose delays and processor times
are the figures. A hub's load average with its own services stopped is the
bench's own, with the shells that `sshd` starts there for each of `core.sh`'s
readings among it.

## Not measured here

- Pictures, the night's expiry, saving, erasing, backups and restoring: in
  the program, but not among the bench's figures; the same scripts measure
  their costs once figures are added for them.
- What chat does right, which its whole-program tests
  (`crates/homesm/tests/chat.rs`) check.
- No timer and no task: the core's own deadlines and Tokio's tasks are not
  visible from `/proc`; wake-ups over an idle minute stand for them here.
  Chat's one timer, the night's, is a deadline among the core's own, which
  `/proc` does not show: "turned off again" cannot show the one it keeps for
  a kept file.
- "Held" memory is read as `RssAnon`: memory the allocator took from the
  system and keeps after it was freed counts as held. The figures say where
  that blurs them.
- On a hub, the core's own bytes written and read (`/proc/<pid>/io`) and its
  memory by mapping (`/proc/<pid>/smaps`): the kernel keeps neither. The
  written figures are judged there by the flash's own count, every process's
  writes with the home's services stopped: an upper bound for the core's own.
- The processor's clock on this PC: WSL2 gives one fixed figure and no
  `cpufreq`, so the PC's slow state shows in the floor and the processor
  times, not in the clock.
