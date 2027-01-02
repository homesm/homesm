# ipcbench: what a module boundary costs

A test program for one question in
[docs/architecture.md](../../docs/architecture.md#what-the-boundary-costs):
are separate processes that talk JSON-RPC over a Unix socket efficient enough
on an SMHUB?

Two processes from one binary: `module` listens, `core` connects. Each runs a
single-threaded Tokio runtime and encodes and parses with `serde_json`, as the
real parts would. It measures:

1. a command and its answer, one at a time (round trips);
2. a stream of value changes from the module to the core, parsed and stored;
3. the same encoding and parsing with no socket;
4. the memory of both processes.

It does not include WebSocket framing, which adds a few bytes and a mask per
message.

## Build

In the `smhub-core` builder image, with the release profile of `smhub-core`:

```bash
MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd -W):/src" -v smhub-cargo-registry:/usr/local/cargo/registry -e CARGO_TARGET_DIR=/tmp/target -w /src smhub-core-build:1 sh -c "cargo zigbuild --release --target riscv64gc-unknown-linux-musl && mkdir -p out && cp /tmp/target/riscv64gc-unknown-linux-musl/release/ipcbench out/"
```

## Run on a hub

```bash
<smhub-docs>/scripts/hub-ssh.sh --put out/ipcbench /tmp/ipcbench/ipcbench
```

```bash
<smhub-docs>/scripts/hub-ssh.sh 'cd /tmp/ipcbench && chmod +x ipcbench && (./ipcbench module /tmp/ipcbench/m.sock > module.log 2>&1 &); sleep 1; ./ipcbench core /tmp/ipcbench/m.sock 20000 200000; sleep 1; cat module.log'
```

Remove `/tmp/ipcbench` afterwards.

## Result of 2026-11-06

An SMHUB Essential (OS 1.0.2, one 1 GHz RISC-V core), hub otherwise
idle, one run. The binary is 526,672 bytes.

```text
core at start: resident 496 KiB, private 84 KiB
round trips: 20000 in 6.08 s = 304 us each (worst 2995 us), core cpu 3.00 s
value changes: 200000 in 5.22 s = 38278 per second, 26.1 us each, core cpu 3.02 s, 400 values held
encode and parse only: 23.3 us per message (check 199990000)
core at end: cpu 6.62 s, resident 520 KiB, private 108 KiB
module: cpu 5.26 s, resident 456 KiB, private 80 KiB
```

Reading it:

- A round trip costs about 0.3 ms of the single core, shared by the two
  processes. Encoding and parsing are about 35 µs of that; the rest is four
  system calls, two wake-ups of the runtime and two switches between the
  processes.
- In a stream the switches are shared by many messages, so a value change
  costs about 26 µs in all: little more than its encoding and parsing.
- An idle process of this kind holds about 0.1 MiB of private memory.

## Second result of 2026-11-06: many processes

20 idle `module` processes, started first from one program file and then from
20 copies of it on the hub's flash, each waiting for a connection. The table
shows how the kernel's counters in `/proc/meminfo` changed (kB).

| Counter | One file, 20 processes | 20 files, 20 processes |
|---|---|---|
| `AnonPages` (own memory) | +1,504 | +1,456 |
| `Mapped` (program code in memory) | +368 | +7,204 |
| `Slab` + `KernelStack` + `PageTables` | +984 | +1,000 |
| Sum | 2,856 | 9,660 |

One process: resident 432 kB, of which 76 kB private and 356 kB program code.
After the processes were stopped every counter returned to its starting value.
