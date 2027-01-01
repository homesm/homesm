#!/usr/bin/env node
// Passes connections on to a core on this machine the way a relay's tunnel
// does: each begins with a PROXY protocol line (version 1) that names the
// visitor's address, which the core takes as where the request came from
// (crates/homesm-core/src/proxy.rs). The walk uses it to reach a core from
// "away" on one machine.
//
//   node away.mjs <port to listen on> <the core's port> [the visitor's address]
//
// It listens on this machine alone; AWAY_LISTEN names another address to
// listen on (0.0.0.0 inside a container whose port is published).
import net from 'node:net';

const [listen, core, visitor = '203.0.113.7'] = process.argv.slice(2);
if (!listen || !core) {
  console.error('usage: node away.mjs <port to listen on> <the core\'s port> [the visitor\'s address]');
  process.exit(2);
}
net
  .createServer((from) => {
    const to = net.connect(Number(core), '127.0.0.1', () => {
      to.write(`PROXY TCP4 ${visitor} 127.0.0.1 ${from.remotePort} ${core}\r\n`);
      from.pipe(to);
      to.pipe(from);
    });
    const end = () => {
      from.destroy();
      to.destroy();
    };
    from.on('error', end);
    to.on('error', end);
  })
  .listen(Number(listen), process.env.AWAY_LISTEN || '127.0.0.1');
