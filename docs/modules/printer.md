# The printer module

The module `printer` connects network printers that speak IPP, the
Internet Printing Protocol: what each is doing (waiting, printing, or
stopped), what needs attention in plain words, and how much is left of
each ink or toner. Where the printer also answers SNMP, it adds what IPP
does not tell: how many pages the printer has printed, and how much life
is left in its drum and its other replaceable units, with a Brother
printer's own values for them. It prints nothing. It is a role of the
HomeSM executable (`homesm module printer`) and speaks the
[module protocol](../contracts/module-protocol.md). It offers `setup` and
`remove`, and one set-up flow, `add` ("Add a printer").

## Where it belongs

Printers are network devices with one protocol of their own, shared by
every maker: a small integration for the local network, built into HomeSM's
program and run as a process of its own, by the rules of
[architecture.md, "How many, and where each kind lives"](../architecture.md#how-many-and-where-each-kind-lives).
It is a module of its own because no other module speaks IPP, and what it
holds (a binary encoding, TLS with a printer's own certificate, the
Printer MIB over SNMP) is needed by nothing else.

## How it talks to a printer

- **IPP over HTTP** (`ipp://`, port 631) or **over TLS** (`ipps://`): one
  `POST` of `application/ipp` per read, on a connection of its own. The
  request is Get-Printer-Attributes (RFC 8011) in IPP 1.1, which printers of
  IPP 1.1 and 2.x take, asking only for what the module reads:
  `printer-state`, `printer-state-reasons`, `printer-name`,
  `printer-info`, `printer-make-and-model`, `printer-uuid`,
  `printer-firmware-string-version` and the `marker-` lists (`names`,
  `types`, `levels`, `low-levels`). The answer is
  read in one pass (RFC 8010); collections and values of other kinds are
  passed over.
- **SNMP** (UDP, port 161) after each IPP read the printer answered: the
  Printer MIB (RFC 3805) for the page count and the supplies, and on a
  Brother its own counters and maintenance values
  ([Over SNMP](#over-snmp)).
- **Read every 60 seconds, on an exact timer** counted from when the read
  was due, IPP and SNMP in one read. A printer pushes nothing to a client
  that has not subscribed to its events: IPP's notifications (RFC 3995)
  need a subscription that ends and is read back by asking again, or a
  push method few printers offer, and SNMP's traps go to an address set in
  the printer's own settings. A printer's state changes slowly (it prints
  for minutes, it runs out of paper and stays out), and one read a minute
  is one IPP request of a few hundred bytes and an answer of a few
  kilobytes, and a few SNMP datagrams of the same size.
- **Offline** after two failed IPP reads in a row, and its values
  `unavailable`; a failed read is tried again after 5 seconds, then every
  60. A printer that is switched off, or asleep and not answering, is
  offline until it answers again. SNMP is not asked while IPP fails.

## Over TLS

A printer shows a certificate it made itself, which no authority vouches
for and which names no address. The module uses IPPS only for a printer
that offers nothing else (it answers only `_ipps._tcp`, or refuses plain
IPP), and then checks:

1. **The handshake:** the printer proves that it holds the certificate's
   private key (TLS 1.2 or 1.3, with the signature algorithms of
   `aws-lc-rs`).
2. **Pinned:** the certificate is the very one (its SHA-256) that the
   printer showed when it was added. A printer that shows another one is
   not read, goes `offline`, and makes the module's health `degraded`
   naming it, until it is added again: after a firmware update or a reset
   that made it a new certificate, adding it again takes the new one.

While a printer is added, any certificate is accepted and recorded.

## Over SNMP

The module has its own small SNMP client: the messages in BER, one UDP
socket per read connected to the printer's address (only its answers are
read), each request waiting a second for its answer.

1. **Which SNMP:** the first read of a printer asks for `sysObjectID.0`
   with a GetRequest in SNMPv2c (RFC 3416), and in SNMPv1 (RFC 1157) when
   v2c gets no answer. What answers is kept for the next reads, and so is
   whether `sysObjectID` is under Brother's enterprise number
   (1.3.6.1.4.1.2435).
2. **A Brother's own values:** one GetRequest for its counters
   (`…2435.2.3.9.4.2.1.5.5.10.0`) and its maintenance values
   (`…5.5.8.0`). Each is an OCTET STRING of records ended by `0xFF`: a
   code, a byte that is 1, the value's length and the value. A four-byte
   value is a count, or a remaining life in hundredths of a percent;
   older models give two bytes, what is left and the most there is. The
   counters give all pages (code `00`), black and white (`01`), colour
   (`02`) and duplex (`06`); the maintenance values the drum's life
   (`41`), the black, cyan, magenta and yellow drums' (`80`, `79`, `7a`,
   `7b`), the belt unit's (`69`), the fuser's (`6a`), the laser unit's
   (`6b`) and the paper feeding kits' (`6d` tray 1, `6c` the
   multi-purpose tray). The codes come from the `brother` library
   (Apache-2.0) and its recorded answers of real printers.
3. **The Printer MIB:** its columns walked side by side, with
   GetBulkRequest in SNMPv2c (8 rows at a time, fewer when the printer
   answers `tooBig`) or GetNextRequest in SNMPv1: `prtMarkerCounterUnit`
   and `prtMarkerLifeCount` of the marker table, and the supplies table's
   `prtMarkerSuppliesClass`, `-Type`, `-Description`, `-MaxCapacity` and
   `-Level`, joined by their index. A column ends where its rows end, or
   where an agent answers out of order.

What it becomes:

- **The page count** (`pages` on the main part): a Brother's own count of
  all pages; else the first marker's `prtMarkerLifeCount` when its unit is
  impressions or sheets (or not given). A printer that tells neither has no
  `pages`.
- **Units IPP does not list** become parts of their own with
  `supply_level`. The supplies table's rows, each named as the printer
  names it (`prtMarkerSuppliesDescription`, in UTF-8, else Latin-1): not a
  container that fills up (class `receptacleThatIsFilled`, or a waste type),
  and not of a kind IPP lists already (toner and ink of any form are one
  kind each, and IPP supplies without a kind are taken for the toners or
  inks). Then a Brother's units, with Brother's names ("Drum Unit", "Belt
  Unit", "Fuser Unit", "Laser Unit", "Paper Feeding Kit 1", "Paper
  Feeding Kit MP", "Black Drum Unit" …), which stand for the table's rows
  of their kind (a Brother's drum stands for the table's `opc`), unless IPP
  lists that kind. A Brother value that is not a share (one byte) gives no
  unit.
- The toners and inks IPP lists stay as IPP reads them.

**A printer that does not answer SNMP** (no answer within a second, or
its port closed) is read over IPP alone, exactly as without SNMP: after 3
reads in a row without an answer the module stops asking it over SNMP,
sends the values it had read over SNMP as `unavailable`, and asks again
once an hour, then every minute once it answers. Adding the printer again
asks it at once.

**The community** is `public` unless another is entered when the printer
is added. It is kept in the module's file and is never logged or shown in
a step. SNMPv3 is not spoken.

## Adding a printer

1. `setup.start` with `add` answers a progress step while the module asks
   the network: one mDNS question for `_ipp._tcp.local` and
   `_ipps._tcp.local` from an ordinary port, and 3 seconds of listening. A
   printer that answers both is listed once, over plain IPP. Its TXT
   entries give its resource path (`rp`), its make and model (`ty`) and its
   UUID.
2. The next step arrives as `setup.updated`: a choice of the printers found
   (make and model, address, "over TLS", "already added") and "Enter an
   address".
3. "Enter an address" gives a form with the address (an IP address or a
   host name, with `:port` when it is not 631), an optional path, for a
   printer whose IPP is not at `ipp/print` (a print server's
   `printers/<queue>`), and an optional SNMP community (`public` when left
   empty). Without a path, `ipp/print`, `ipp` and `ipp/printer` are tried
   in turn. A printer picked from the list is asked with `public`.
4. The module answers with a progress step and reads the printer as it will
   later: over plain IPP first, then over IPPS (a picked printer found only
   as `_ipps._tcp` the other way round), then over SNMP, which may take two
   seconds more for a printer that does not answer it. The outcome arrives
   as `setup.updated`: `done` with the printer added ("Added HP OfficeJet
   Pro 9010 series", and how it is reached and read: "Reached at
   192.168.1.30:631 over IPP and SNMP; its state, supplies and page count
   are read every 60 seconds."), or `error` with the reason in plain words
   ("No printer answered IPP at 192.168.1.30:631: HTTP 404."). A printer
   already added gets its new address, path, certificate and community.

A choice is answered with `{"choice": "<id>"}`, the address form with
`{"address": "192.168.1.30", "path": "…", "community": "…"}`.

## The device

| Field | From the printer |
|---|---|
| id | `printer_` and its UUID's 32 hexadecimal digits (`printer-uuid`), the same across restarts and new addresses; a printer without a UUID gets `printer_` and 12 random letters and digits when it is added, kept in the module's file, and is the same one at the same address and path |
| identifier | `vendor` `ipp:urn:uuid:<uuid>`; without a UUID, `ip` and its address |
| maker, model | the first word of `printer-make-and-model`, and the rest: "HP", "OfficeJet Pro 9010 series" |
| versions | software: `printer-firmware-string-version` |
| kind | `printer` |
| part labels | the main part: `printer-info`, else `printer-name`; each supply: the printer's own name for it (`marker-names`); each unit read over SNMP: `prtMarkerSuppliesDescription`, or Brother's name for it |

## Parts and capabilities

| Part | Capabilities | From |
|---|---|---|
| `main`, kind `printer` | `printer`: state, reasons; pages where the printer tells it over SNMP | `printer-state` 3, 4, 5 as `idle`, `printing`, `stopped`; `printer-state-reasons` in plain words; a Brother's count of all pages, else `prtMarkerLifeCount` |
| `supply_N` for each entry N of the `marker-` lists that is not a container filling up (`waste-ink`, `waste-toner` and the other `waste-` types) | `supply_level`: state; level where the printer tells it | `marker-levels` %; the state from it and `marker-low-levels` |
| `supply_mib_N` for row N of the Printer MIB's supplies table of a kind IPP does not list (a drum, a fuser, a transfer unit) | `supply_level`: state; level where the printer tells it | `prtMarkerSuppliesLevel` of `prtMarkerSuppliesMaxCapacity` % |
| `drum`; `drum_black`, `drum_cyan`, `drum_magenta`, `drum_yellow`; `belt`, `fuser`, `laser`, `pf_kit_1`, `pf_kit_mp` on a Brother that gives them | `supply_level`: state, level | the remaining life in Brother's maintenance values % |

A supply's state is `empty` at 0 %, `low` at or below the printer's own low
mark, `ok` above it, and `ok` too for a supply the printer says only has
"some left" (-3). A supply whose level the printer cannot tell (-1, -2) has
no value for its state or its level then. A supply whose level the printer tells when it is
added lists `level`; one it never tells lists only `state`. A unit read
over SNMP is the same, with 10 % as its low mark: the Printer MIB and
Brother's values give none.

What needs attention is said from `printer-state-reasons`, each reason
once, in the printer's order, joined with "; " and at most 200 characters:

| Keywords | Words |
|---|---|
| `media-empty`, `media-needed`, `media-low`, `media-jam` | Out of paper, Paper needed, Paper low, Paper jam |
| `toner-low`, `toner-empty`, `marker-supply-low`, `marker-supply-empty`, `marker-ink-almost-empty`, `marker-toner-cartridge-missing` | Toner low, Out of toner, Ink or toner low, Out of ink or toner, Ink low, A toner cartridge is missing |
| `cover-open`, `door-open`, `interlock-open` | A cover is open, A door is open, An interlock is open |
| `input-tray-missing`, `output-tray-missing`, `output-area-almost-full`, `output-area-full` | A paper tray is missing, An output tray is missing, The output tray is almost full, The output tray is full |
| `marker-waste-almost-full`, `marker-waste-full` | The waste container is almost full, The waste container is full |
| `fuser-over-temp`, `fuser-under-temp`, `opc-near-eol`, `opc-life-over`, `developer-low`, `developer-empty` | The fuser is too hot, The fuser is too cold, The drum is near the end of its life, The drum is worn out, Developer low, Out of developer |
| `paused`, `moving-to-paused`, `stopping`, `stopped-partly`, `shutdown`, `deactivated`, `hold-new-jobs` | Paused, Pausing, Stopping, Partly stopped, Shut down, Switched off by its administrator, Holding new jobs |
| `connecting-to-device`, `timed-out`, `offline`, `spool-area-full`, `interpreter-resource-unavailable`, `other` | Connecting to the printer, The printer does not answer, Offline, No room for more print jobs, A font or form is missing, Something needs attention |

A keyword with `-warning` or `-error` is said as without it; one with
`-report`, `none` and a maker's own keywords are left out. Nothing to
report is an empty text. The words are English; the screens show them as
the printer's message.

A printer that says less in one answer than before (asleep, busy) keeps
the supplies it had, and the page count and units it had over SNMP; one
whose supplies or units change (a cartridge of another kind) is described
anew. A printer takes no commands here: any is refused with 1002.

## Its file

`devices.json` in the data folder, format 1, written whole through a
temporary file: for each printer its id, address, resource path, for IPPS
the SHA-256 of its certificate, its SNMP community when it is not
`public`, and what it was when last read (UUID, make and model, its own
name, firmware, its supplies with their names, kinds and whether it tells
their levels, whether it tells its page count, its units read over SNMP
with the same), so that it is described the same while it cannot be
reached. It holds no password. `backup` copies it. A file that cannot be
read leaves the module without printers, its health `degraded` with the
reason, and the file untouched.

## Limits

| Limit | Value |
|---|---|
| Printers | 32 |
| Supplies kept per printer; units read over SNMP | 16; 16 |
| Attributes kept from one answer; values of one attribute | 64; 64 |
| A text kept; what needs attention | 255; 200 characters |
| Collections inside each other in an answer | 8; deeper is refused |
| An answer | 64 KiB |
| One read | 3 s to connect, 8 s in all |
| An SNMP answer; its bindings kept | 16 KiB, a larger datagram refused; 128 |
| An SNMP request's wait; requests in one read; one SNMP read in all | 1 s; 32; 10 s |
| Values kept from one walk of the Printer MIB; rows of one GetBulkRequest | 128; 8, halved on `tooBig` |
| Records kept from one Brother value | 64 |
| An object identifier | 128 sub-identifiers |
| Messages queued for one printer's task | 4 |
| Printers found in one search | 64 |
| Open set-up conversations | 8; one left alone for 30 minutes ends |
| An address; a path; an SNMP community | 253; 128; 32 characters |
| Reading a printer | every 60 s; 5 s after a failure |
| A printer that does not answer SNMP | left alone after 3 reads in a row; asked again once an hour |

## How it is verified

| What | On what |
|---|---|
| The request encoded as RFC 8010 says (version, operation, the operation attributes in their order, the asked attributes as one name with values); answers read with integers, enums, keywords, names, URIs, texts with their language, several values, collections nested and passed over, a date passed over; answers cut short or nested too deeply refused; an error status | unit tests (`ipp.rs`) |
| SNMP's messages to the byte, written out from RFC 3416 and X.690: a GetRequest in v2c, a GetNextRequest in v1 with a request-id of two bytes and Brother's enterprise number in base 128, a GetBulkRequest with its non-repeaters and max-repetitions; integers in the fewest bytes; a Response from a Brother HL-L2340DW with its recorded maintenance value, a Counter32, TimeTicks, a level of -3, `noSuchObject` and `endOfMibView`, with lengths of one and two bytes; each value type; messages cut short, indefinite lengths, object identifiers too long or overflowing, more bindings than kept | unit tests (`snmp.rs`) |
| Brother's records from the `brother` library's recorded answers of an HL-L2340DW (986 pages, the drum at 92 %), a DCP-L3550CDW (709 black and white, 902 colour and 538 duplex pages; four drums at 92 %, belt and fuser 97 %, paper feeding kit 98 %; toners 10, 8, 2 %), an MFC-5490CN (two-byte values of 20) and an HL-5350DN (one-byte values, no unit); records cut short, too many, shares above 100 % | unit tests (`brother.rs`) |
| The supplies table joined by its index, the first device's rows only, descriptions in Latin-1 with a NUL; what each answer adds to what IPP lists (Brother's drum for the table's, the table's drum without Brother's values, a fuser low, a unit without a level, toners from the table without IPP, nothing where IPP lists a drum); the page count from Brother's counter, from the life count in impressions or sheets, none in other units; states at 0, 10 and 11 %, above the most, with "some left" and unknown | unit tests (`mib.rs`) |
| An inkjet with four cartridges and a waste container, a printer without supplies or UUID, and a Brother with a page count and units read over SNMP, described and checked against the catalogue; idle, printing and stopped; reasons in plain words, suffixes and reports and makers' keywords; supply states at a level, at the low mark, at 0, with "some left" and unknown; mDNS answers for `_ipp._tcp` and `_ipps._tcp` with their TXT entries | unit tests |
| The whole module as the core sees it: `hello`, snapshots, `subscribe`; the `add` flow by address with a wrong path (its reason) and without one (the usual path found, the printer URI named); the inkjet described and read with no SNMP answering (described and read as over IPP alone, no page count); a change seen at the next timed read (stopped, out of paper, a cartridge empty); a command refused (1002); the printer switched off (offline) and on (online); a laser printer that speaks only IPPS added with its certificate pinned, its toner with "some left" given a state and no level, then showing another certificate: offline and the health `degraded` naming it; a restart that reads the printers again; removal and backup | `tests/e2e.rs`, against fake printers on local ports answering Get-Printer-Attributes over HTTP and over TLS with self-signed certificates |
| Over SNMP, as the core sees it: a Brother laser answering SNMPv2c with the HL-L2340DW's recorded counters and maintenance values added "over IPP and SNMP", its toner as IPP lists it and its drum from Brother's values (92 %), its 986 pages; an inkjet answering only SNMPv1 with the community `office` entered in the form, its inks as IPP lists them, its waste ink left out, its printhead from the Printer MIB alone, its 4321 pages, the community kept in the file and in no step; the Brother no longer answering: its SNMP values `unavailable`, still online and read over IPP, not asked during the pause, read again when it is over; described the same after a restart; without Brother's values, the supplies table walked with GetBulkRequest (halved after `tooBig`) giving the drum by the printer's own name and the pages from the life count | `tests/e2e.rs`, against fake SNMP agents on a local UDP port (`--snmp-port`) with BER written in the test from RFC 3416, at 127.0.0.1 and 127.0.0.2 beside their fake printers |

It has not run against a real printer. Not verified: printers' real answers
(which keywords and `marker-` lists each maker sends, and how a printer in
deep sleep answers a read every minute), IPP 2.x printers that would refuse
1.1, and print servers; over SNMP, a real agent's supplies table and its
answers to GetBulkRequest, the names and kinds IPP and the Printer MIB give
the same unit on one printer (a unit both list under different kinds would be
shown twice), Brother models beyond the recorded answers, and which
`prtMarkerLifeCount` a printer counts when Brother's own count differs from it
(on the recorded HL-L2340DW, 1279 against 986).

## What it does not cover

- Printing, jobs and queues, and a printer's own settings.
- `printer-supply`, the newer form of the supply levels (PWG 5100.13);
  printers that report their levels only so have none here.
- Printers that ask for a user name and password to be read (HTTP 401),
  and a certificate that some authority vouches for in place of a pinned
  one.
- Paper trays and their levels, and alerts (`printer-alert`, the Printer
  MIB's alert table, SNMP traps).
- Pages by kind (black and white, colour, duplex): a Brother's counters
  are read, but offered only as the total.
- A Brother's toner and ink shares and remaining pages (its "NextCare"
  values) over SNMP: the toners and inks are IPP's.
- SNMPv3, and printers that do not speak IPP (only LPD, port 9100 or
  SNMP).
