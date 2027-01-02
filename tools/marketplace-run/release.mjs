// The first release of the run's app (docs/contracts/apps.md), as an author's workflow makes one:
// homesm-app.json and homesm-app.tar, with the example `desk-plug` as the program for this
// machine alone.
//   node release.mjs <program> <folder for the two files>
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [program, out] = process.argv.slice(2);
const sha256 = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');
const machine = { x64: 'x86_64', arm64: 'aarch64', riscv64: 'riscv64' }[process.arch];
const path = `bin/desk-plug.${machine}`;
const item = mkdtempSync(join(tmpdir(), 'app-'));
mkdirSync(join(item, 'bin'));
copyFileSync(program, join(item, path));
execFileSync('strip', [join(item, path)]);
const manifest = {
  format: 1,
  id: 'octo-cat.desk_plug',
  name: 'Desk plug',
  summary: 'Plugs with the Desk firmware: on and off, and the power they use.',
  version: '0.1.0',
  item: 'module',
  publisher: { id: 'octo-cat', name: 'Octo-Cat', url: 'https://github.com/octo-cat', support: 'https://github.com/octo-cat/desk-plug/issues' },
  licence: 'Apache-2.0',
  source: 'https://github.com/octo-cat/desk-plug',
  homesm: '>=0.1.0',
  files: [{ path, sha256: sha256(join(item, path)), target: `${machine}-linux-musl` }],
  module: { protocol: [1], runs: { program: 'bin/desk-plug' }, memory_mib: 16, offers: ['onoff', 'power_measurement'], setup: ['add'] },
};
writeFileSync(join(item, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
mkdirSync(out, { recursive: true });
const tar = join(out, 'homesm-app.tar');
execFileSync('tar', ['--sort=name', '--owner=0', '--group=0', '--numeric-owner', '--mtime=@0', '-cf', tar, '-C', item, 'manifest.json', path]);
const size = readFileSync(tar).length;
writeFileSync(join(out, 'homesm-app.json'), `${JSON.stringify({ format: 1, kind: 'app', manifest, file: { sha256: sha256(tar), size } }, null, 2)}\n`);
console.log(`${manifest.id} ${manifest.version}: ${size} bytes`);
