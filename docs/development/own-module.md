# A module of your own

A module is a program of its own that speaks the
[module protocol](../contracts/module-protocol.md) to the core. Whoever
administers a machine may write one and attach it to their own home
([architecture.md, A8](../architecture.md#the-main-decisions)). This page
says what such a module may use, and how an app is made that others can
install.

## In your own home: anything

A module of your own is your program on your machine. HomeSM starts it
never, contains it never and checks nothing but what it says over the
protocol. It may therefore use whatever the machine gives the user it runs
as:

- **Any language and any library.** The contract is JSON-RPC 2.0 over a
  WebSocket on a local socket
  ([Transport](../contracts/module-protocol.md#transport)). In Rust, the
  module kit does the protocol's work ([writing a module](modules.md)), and
  the [module template](https://github.com/homesm/homesm-module-template)
  is a working module to start from. In another language the program
  listens at its socket, answers `hello`, `health`, the two snapshots and
  `subscribe`, sends its notifications, and keeps reading its connection,
  so that its WebSocket library answers the core's pings; the schema and
  the checked examples are in
  [`contracts/schemas/module-protocol.schema.json`](../../contracts/schemas/module-protocol.schema.json)
  and [`contracts/examples/module-messages/`](../../contracts/examples/module-messages/).
- **Any file, port, network, radio and service** that its user may open.
  HomeSM gives it no memory cap and no folder: its memory and its data are
  yours to watch and to keep.
- **The capability catalogue** for everything it reports and takes
  ([capabilities](../contracts/capabilities.md)), in the catalogue's units.
  This is the one thing it does not choose: a device is made of the
  catalogue's capabilities, or of a `vendor.` capability of its own.

What HomeSM does with it, and what it does not, is the module protocol's
section [A developer module](../contracts/module-protocol.md#a-developer-module):
the program is connected to at a socket folder of its own, the user it runs
as and the id it says are checked, and every page of the app says that a
program of your own is attached. How it is attached on each kind of
machine: [running](../running.md#a-program-of-your-own-as-a-module).

What it cannot do through HomeSM is what no module can: read or command
another module's devices. The protocol has no request for it, and the core
hands a developer module no token and no address of the API. A program that
needs the whole home asks the API, or the local MCP server, which is in
testing, with a token a person made for it, as any other program does
([API](../contracts/api.md), [MCP](../contracts/mcp.md)).

## An app to share

The same module, released on GitHub, is an **app** that others can install
([apps](../contracts/apps.md)). To make one:

1. Start from the
   [module template](https://github.com/homesm/homesm-module-template): a
   small module that works, with tests, a build script and a release workflow.
   Put it in a public repository of your own.
2. Change the module and its manifest. HomeSM starts an app itself, with the
   memory its manifest names; the kit and the template's `main.rs` do what
   that needs.
3. Push a tag `v<version>`. The workflow builds the program for the three
   kinds of machine and makes the release with its two files.
4. Try it: **Marketplace › Add from link**, with your repository's address.
5. Share it: send the same address once, with the marketplace's
   [app form](../contracts/marketplace.md#labels-and-trust). Each later
   release is listed by itself when it passes the check.

A simple device often needs no program. One that speaks
HTTP or HTTPS, MQTT or Modbus TCP is described as data, in a
[device description](../contracts/device-descriptions.md), which is shared
from the app with one form. And HomeSM's own modules are part of HomeSM: the
project decides what is built into a release.
