# The commands module

The module `commands` ("Commands") makes programs on the machine HomeSM
runs on into devices: a **command** that rules and people run (wake a
computer, back up a folder, restart a service), a **sensor** whose value a
program prints (a disk's temperature, a count from a script), read on an
exact timer, and a **switch** whose on and off are programs, and whose state
one more program may print. It is a role of the HomeSM executable
(`homesm module commands`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and three set-up flows: `command` ("Add a command"), `sensor`
("Add a sensor read from a command") and `switch` ("Add a switch made of
commands"). It shows under "Add a device › Something of the home's own".

## Who may use it

A program on this machine can do anything its user may, so the module is
an administrator's alone, and each of its devices is given to people one by
one:

- **Off until an administrator turns it on,** as every module is; turning
  it on and off, and starting its set-up conversations, need an
  administrator (`administer`, [API](../contracts/api.md#signing-in-and-rights)).
  So only an administrator defines a command, its program and its limits.
- **Used only with a right for its device.** No right for the whole home or
  for a place covers a command, a sensor or a switch of this module: a
  person (or a group, whose rights its people have) uses one only with
  `control` for that device, given by an administrator, as rights are
  elsewhere: on the person's or the group's page, or on the device's page
  under "Who may use it", which lists those who may and lets an
  administrator add a person or a group. Seeing it needs `see` for it the
  same way. Administrators may use every one.
- **A rule runs a command only while its owner may.** The owner of a rule,
  a routine or a scene is the person who last saved it. Saving one that
  commands a device of this module needs the right to use it; and each time
  it sends that command, the core checks that its owner still may: a right
  taken away, or a person removed, fails the command with the reason
  (`not_allowed: Amy, who saved backup_at_night, may no longer use this
  command`) and nothing runs. A document saved by no person (a recipe's
  rule made by the core) runs none.
- **Every run is an operation,** in the activity log with its cause (the
  person, or the rule with its run) and its outcome: the program, its exit
  code and its time.

## How a program runs

- **Never through a shell.** A command is the program by its full path
  and its arguments, written separated by spaces, an argument with spaces
  in double quotes (`/usr/bin/rsync -a "/srv/photos" /mnt/backup`; `\"`
  for a quote inside one). Nothing else is read: `$HOME`, `|`, `;`, `>` and
  `*` are plain text, as no shell reads them. A program that needs a shell
  is a script the administrator writes and names.
- **A rule's value goes into an argument.** Where a command's argument has
  `{input}`, a run's `input` (a text of at most 1,000 characters, from a
  rule's command `command_line.run` or from its page) takes its place,
  inside that one argument only: `/usr/bin/wakeonlan {input}` with
  `aa:bb:cc:dd:ee:ff` runs `wakeonlan` with one argument, and
  `$(reboot)` as an input is that text, given to the program as it is. A
  command without `{input}` refuses one (1003).
- **As HomeSM's user,** in its own working folder (`work` in the module's
  data folder), with no standard input and an environment of `PATH` and
  `LANG` only. The file mask is the one HomeSM itself was started with
  (usually 022), not the closed one HomeSM gives its own files
  ([running](../running.md#the-data-folder)): what a program writes is as
  readable as its service would make it. The module has no user of its
  own: on a Linux machine and an SMHUB it runs as `homesm`, the user the
  core runs as. A program may
  therefore do what that user may, and that includes reading and changing
  HomeSM's own data folder, the home's database in it. What needs more is
  given to that user by the administrator of the machine (a `sudo` rule
  for one program), outside HomeSM. The app says so, in the person's
  language, above each of the module's set-up forms.
- **Within its limits:** a time limit (10 s unless set, 1 to 300 s), past
  which the program is killed and the run fails ("rsync ran past its 300 s
  and was stopped"); an output limit (4,096 bytes unless set, 64 to 65,536),
  past which what it prints is read and dropped. At most four programs run
  at once in the whole module, and one at a time for each device: a run
  waits its turn within the command's deadline.
- **The outcome:** exit code 0 is `confirmed`, with the evidence ("rsync
  exited 0 in 4.2 s with 120 bytes of output") and the result `exit_code`
  and `output` (its first 1,000 characters, for the rule that ran it); any
  other code is `failed` with the first line of what it wrote to its error
  output; a program that cannot be started is `failed` with why.

## The devices

| Device | Part `main` | Kind |
|---|---|---|
| A command | [`command_line`](../contracts/capabilities.md#the-catalogue) with the feature `run`: `exit_code` and `output` (the first 255 characters) of its last run; `run` (`input`) | `command` |
| A sensor | what it measures, and `command_line` (its last read; `run` reads it now) | `climate_sensor` for a temperature or a humidity, `power_meter` for power or energy, `light_sensor` for illuminance, `command` otherwise |
| A switch | `onoff`: `turn_on` and `turn_off` run its programs | `switch` |

- **A sensor** prints a plain number (`figure.value`), a temperature in °C
  (`temperature_measurement`), a humidity in % (`humidity_measurement`), a
  power in W (`power_measurement`), an energy in kWh that counts up
  (`energy_meter.imported`, kept in Wh), an illuminance in lx
  (`illuminance_measurement`), on or off (`flag.on`: `on`, `off`, `true`,
  `false`, `1`, `0`, `yes`, `no`, in any case), or a text (its `output`).
  The value is its output's first line, trimmed (a number: its first word,
  with a decimal comma or point; `55%` is 55), or, for a program that prints
  JSON, the field named (`data.temperature`, `list.0`). An output it cannot
  read leaves the value with none. It is read when the module starts and
  then every 60 s unless set (10 s to a day), on an exact timer; a read that
  comes while the sensor's program still runs is skipped.
- **A switch** runs its on or its off program; when it exits 0 the command
  is `confirmed` and the switch is on or off. With a program for its state
  (it prints on or off, or a JSON field of one), the state is read when the
  module starts and every 60 s unless set, so a change made elsewhere
  shows; without one, the switch shows what it was last told.
- **Its health** is `degraded` while a sensor's or a switch's last read
  failed, naming it and why; a command's failures are its operations'.
- Ids are `cmd_` and 6 random characters; the identifier is `vendor`,
  `commands:<id>`; the maker "This machine"; the description says what it
  runs, never a name.

## Its files

| File | Holds |
|---|---|
| `commands.json`, format 1 | each device's id and kind, its programs and arguments, what a sensor measures and its JSON field, how often it is read, its time and output limits |
| `work/` | the folder its programs run in |

The file is written whole through a temporary file and renamed into place.
One that cannot be read leaves the module without devices, its health
`degraded` with the reason, and the file untouched. It holds no secret of
its own: a program that needs one reads it from where the administrator
keeps it.

## Limits

| Limit | Value |
|---|---|
| Commands, sensors and switches | 50 |
| A program's path, an argument, arguments | 512 characters, 1,024 characters, 32 |
| A run's input | 1,000 characters |
| A run's time | 1 to 300 s; 10 s unless set |
| A run's output | 64 to 65,536 bytes; 4,096 unless set; its error output 2,048 bytes |
| Programs running at once | 4 for the module, 1 for a device |
| A sensor's or a switch's reads | every 10 s to a day; 60 s unless set |
| Open set-up conversations | 8 |
| Memory cap | 32 MiB |

## How it is verified

- **Unit tests** (`src/run.rs`, `src/lib.rs`): a command line read without a
  shell (`$HOME; rm -rf / | x` is six plain arguments; a quote not closed
  and a program without its full path are refused); `{input}` inside one
  argument; a run bounded by its output limit, killed past its time limit,
  failing with its exit code; a program that does not exist; values read
  from output: numbers with units and decimal commas, on and off, a text,
  a JSON field and an index; each form read and refused where it should.
- **End to end** (`tests/e2e.rs`, Linux): the module through the module
  protocol, as the core uses it: a command run with a rule's input full of
  what a shell would read, which reaches `/bin/echo` as one argument; a
  failing program; one past its time limit; an input refused where the
  command takes none; a sensor read from a script's JSON on its timer; a
  switch whose state a script prints, turned on; what `commands.json`
  keeps.
- **In the core** (`src/api/tests.rs` and the API check): only an
  administrator turns the module on and starts its conversations; a right
  for the home gives no command, a right for its device does; a rule that
  commands one is saved only by a person who may use it, and its command
  fails once that person may no longer.
- **Not verified:** a program run on an SMHUB; programs on a Windows PC,
  where the module runs as the person who started HomeSM.
