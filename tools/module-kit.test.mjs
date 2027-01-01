// Tests of tools/module-kit.mjs, with a checkout made for each test:
//   node --test tools/module-kit.test.mjs
// Needs Node.js 22 or newer and no package.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const call = (...args) => {
  const r = spawnSync(process.execPath, [join(root, 'tools', 'module-kit.mjs'), ...args], { encoding: 'utf8' });
  return { status: r.status, text: r.stdout + r.stderr };
};
// A checkout that takes these crates from its homesm-kit/.
const checkout = (t, ...crates) => {
  const at = mkdtempSync(join(tmpdir(), 'module-kit-test-'));
  t.after(() => rmSync(at, { recursive: true, force: true }));
  writeFileSync(join(at, 'Cargo.toml'), crates.map((name) => `${name} = { path = "homesm-kit/crates/${name}", optional = true }\n`).join(''));
  return at;
};
const read = (...path) => readFileSync(join(...path), 'utf8');

test('the crates a checkout takes, those they need, and the build: as they are here', (t) => {
  const at = checkout(t, 'homesm-modkit', 'homesm-protocol', 'homesm-base');
  assert.equal(call('--check', at).status, 1);
  assert.equal(call(at).status, 0);
  const kit = join(at, 'homesm-kit');
  assert.deepEqual(readdirSync(join(kit, 'crates')), ['homesm-base', 'homesm-modkit', 'homesm-protocol', 'homesm-tls']);
  for (const file of ['LICENSE', 'contracts/units.yaml', 'crates/homesm-base/build.rs', 'crates/homesm-modkit/src/lib.rs', 'packaging/module.sh', 'packaging/licences.py']) {
    assert.equal(read(kit, file), read(root, file), file);
  }
  assert.ok(!existsSync(join(kit, 'crates', 'homesm-modkit', 'tests')));
  assert.match(call('--check', at).text, /: the same as here\n$/);
  assert.match(call(at).text, /: the same as here\n$/);
});

test('its Cargo.toml has every entry its crates take from the workspace, and no other', (t) => {
  const at = checkout(t, 'homesm-lists');
  call(at);
  const entries = (text) => [...text.matchAll(/^([\w-]+) = /gm)].map((found) => found[1]);
  const manifest = read(at, 'homesm-kit', 'Cargo.toml');
  const dependencies = manifest.split('[workspace.dependencies]\n')[1].split('\n\n')[0];
  assert.deepEqual(entries(dependencies), ['serde', 'serde_json']);
  assert.match(manifest, /\[workspace\.lints\.rust\]\nunsafe_code = "deny"\n/);
  assert.match(manifest, /\[workspace\.package\]\nversion = "/);
});

test('--check names what was edited, left over or removed, and a renewal puts it right', (t) => {
  const at = checkout(t, 'homesm-lists');
  call(at);
  writeFileSync(join(at, 'homesm-kit', 'LICENSE'), 'another');
  writeFileSync(join(at, 'homesm-kit', 'extra'), '');
  rmSync(join(at, 'homesm-kit', 'README.md'));
  const { status, text } = call('--check', at);
  assert.equal(status, 1);
  assert.match(text, /: differs in LICENSE, README\.md, extra\n$/);
  assert.equal(call(at).status, 0);
  assert.equal(call('--check', at).status, 0);
});

test('a checkout that takes no crate is refused, and a call without one', (t) => {
  assert.equal(call(checkout(t)).status, 1);
  assert.equal(call().status, 2);
  assert.equal(call('--all').status, 2);
});
