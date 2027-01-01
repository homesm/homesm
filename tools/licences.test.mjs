// Tests of packaging/licences.py, each with a small program of its own, in the
// builder image:   node --test tools/licences.test.mjs
// Needs python3, cargo, rustc and zig, and no package and no network.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const packaging = join(dirname(fileURLToPath(import.meta.url)), '..', 'packaging');
const python = (...args) => {
  const r = spawnSync('python3', ['-B', ...args], { encoding: 'utf8' });
  return { status: r.status, text: `${r.stdout}${r.stderr}${r.error ?? ''}` };
};
const tool = (...args) => python(join(packaging, 'licences.py'), ...args);

const place = (t, files) => {
  const dir = mkdtempSync(join(tmpdir(), 'licences-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  }
  return dir;
};

const crate = (name, licence, more = '') => `[package]\nname = "${name}"\nversion = "1.2.3"\nedition = "2024"\n${licence ? `license = "${licence}"\nrepository = "https://example.org/${name}"\n` : ''}${more}`;
const MIT = (who) => `MIT License\n\nCopyright (c) 2020 ${who}\n\nPermission is hereby granted, free of charge.\n`;
const program = {
  'Cargo.toml': crate('prog', '', '[dependencies]\nours = { path = "ours" }\ntext = { path = "vendor/text" }\nsame = { path = "vendor/same" }\neither = { path = "vendor/either" }\n[build-dependencies]\nbuilds = { path = "vendor/builds" }\n[workspace]\n'),
  'src/main.rs': 'fn main() {}\n',
  'build.rs': 'fn main() {}\n',
  'ours/Cargo.toml': crate('ours', ''),
  'vendor/text/Cargo.toml': crate('text', 'MIT'),
  'vendor/text/LICENSE': MIT('Somebody'),
  'vendor/text/csrc/deep/COPYING': 'The licence of C code inside.\n',
  'vendor/text/tests/LICENSE': 'Of a test, which is not built in.\n',
  // The same text with other line ends and spaces.
  'vendor/same/Cargo.toml': crate('same', 'MIT'),
  'vendor/same/LICENSE-MIT': `${MIT('Somebody').replaceAll('\n', ' \r\n')}\r\n`,
  'vendor/either/Cargo.toml': crate('either', 'MIT OR Apache-2.0'),
  'vendor/either/LICENSE-MIT': MIT('Nobody needs this one'),
  'vendor/either/NOTICE': 'Either, by its authors.\n',
  'vendor/either/LICENSE-THIRD-PARTY': 'Of code by others in it.\n',
  'vendor/either/src/tables/LICENSE-UNICODE': 'Of the tables in it.\n',
  'vendor/builds/Cargo.toml': crate('builds', 'MIT'),
  ...Object.fromEntries(['ours', 'vendor/text', 'vendor/same', 'vendor/either', 'vendor/builds'].map((d) => [`${d}/src/lib.rs`, ''])),
  'ui/package-lock.json': JSON.stringify({ packages: { '': {}, 'node_modules/@a/shown': { license: 'MIT' }, 'node_modules/tool': { dev: true, license: 'MIT' } } }),
  'ui/node_modules/@a/shown/package.json': JSON.stringify({ name: '@a/shown', version: '4.5.6', license: 'MIT', repository: { url: 'https://example.org/shown' } }),
  'ui/node_modules/@a/shown/LICENSE': MIT('A'),
  'data/LICENSE': 'The licence of some data.\n',
};
const collect = (dir, ...more) => {
  const lock = spawnSync('cargo', ['generate-lockfile', '--offline'], { cwd: dir, encoding: 'utf8' });
  assert.equal(lock.status, 0, lock.stderr);
  const out = join(dir, 'out.txt');
  const r = tool('collect', '--title', 'Prog', '--package', 'prog', '--manifest', dir, '--targets', 'x86_64-unknown-linux-musl x86_64-pc-windows-gnu', '--out', out, ...more);
  return { ...r, out };
};
// What stands above and below the line in each part of the file.
const parts = (file) =>
  readFileSync(file, 'utf8').split(`${'='.repeat(78)}\n`).slice(1).map((p) => {
    const [names, text] = p.split(`${'-'.repeat(78)}\n`);
    return { names: names.trim().split('\n').map((n) => n.trim()), text: text.trim() };
  });

test('the file names every library with its text, and each text once', (t) => {
  const dir = place(t, program);
  const r = collect(dir, '--npm', join(dir, 'ui'), '--also', 'Some data, MIT=data/LICENSE');
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /Prog: 3 crates, 1 packages of the web interface/);
  const found = parts(r.out);
  const of = (name) => found.filter((p) => p.names.some((n) => n.startsWith(name))).map((p) => p.text);

  assert.deepEqual(found.find((p) => p.text === MIT('Somebody').trim()).names, ['same 1.2.3, MIT', 'text 1.2.3, MIT']);
  assert.deepEqual(of('text '), ['The licence of C code inside.', MIT('Somebody').trim()].sort());
  assert.deepEqual(of('@a/shown 4.5.6'), [MIT('A').trim()]);
  assert.deepEqual(of('Some data'), ['The licence of some data.']);
  // Of a choice, Apache-2.0, and with it the crate's notices and the licences of others in it.
  const [apache, ...beside] = of('either ');
  assert.match(apache, /^Apache License/);
  assert.deepEqual(beside, ['Either, by its authors.', 'Of code by others in it.', 'Of the tables in it.']);
  // What Rust, zig and the C libraries add to a program.
  for (const name of ["Rust's standard library", "zig's compiler runtime", 'musl,', 'mingw-w64,']) assert.ok(of(name).length, name);
  // Not in it: HomeSM's own, what only builds or tests, and development packages.
  const text = readFileSync(r.out, 'utf8');
  assert.doesNotMatch(text, /^ {2}(ours|prog|builds|tool) /m);
  assert.doesNotMatch(text, /Nobody needs|Of a test/);

  const before = readFileSync(r.out);
  assert.equal(collect(dir, '--npm', join(dir, 'ui'), '--also', 'Some data, MIT=data/LICENSE').status, 0);
  assert.deepEqual(readFileSync(r.out), before);
});

test('a library without a licence text stops it, and every one is named', (t) => {
  const { 'vendor/text/LICENSE': _, 'vendor/text/csrc/deep/COPYING': __, 'ui/node_modules/@a/shown/LICENSE': ___, ...without } = program;
  const dir = place(t, without);
  const r = collect(dir, '--npm', join(dir, 'ui'));
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /no licence text of:\n {2}text 1\.2\.3 \(MIT\), https:\/\/example\.org\/text\n {2}@a\/shown 4\.5\.6 \(MIT\), https:\/\/example\.org\/shown\n/);
  assert.doesNotMatch(r.text, /either|same|builds/);
  assert.throws(() => readFileSync(r.out));
  const also = collect(place(t, program), '--also', 'Some data, MIT=data/NONE');
  assert.equal(also.status, 1, also.text);
  assert.match(also.text, /NONE is not there, which --also names for Some data, MIT/);
});

test('files are merged into one, with each text once', (t) => {
  const line = '-'.repeat(78);
  const dir = place(t, { ...program, 'data/LICENSE': `Above.\n${line}\nBelow.\n` });
  const first = collect(dir, '--also', 'Some data, MIT=data/LICENSE');
  assert.equal(first.status, 0, first.text);
  const one = join(dir, 'one.txt');
  writeFileSync(one, readFileSync(first.out));
  const second = collect(dir, '--npm', join(dir, 'ui'));
  assert.equal(second.status, 0, second.text);
  const both = join(dir, 'both.txt');
  const r = tool('merge', '--title', 'Both', '--out', both, one, second.out);
  assert.equal(r.status, 0, r.text);
  const texts = parts(both).map((p) => p.text);
  assert.equal(new Set(texts).size, texts.length);
  assert.equal(texts.length, new Set([...parts(one), ...parts(second.out)].map((p) => p.text)).size);
  // A text with the file's own line in it is whole.
  assert.ok(texts.some((x) => x.startsWith('Above.') && x.endsWith('Below.')));
  // The order of the files does not matter.
  const other = join(dir, 'other.txt');
  assert.equal(tool('merge', '--title', 'Both', '--out', other, second.out, one).status, 0);
  assert.deepEqual(readFileSync(other), readFileSync(both));

  writeFileSync(one, 'not such a file\n');
  const bad = tool('merge', '--title', 'Both', '--out', both, one);
  assert.equal(bad.status, 1, bad.text);
  assert.match(bad.text, /one\.txt names no third-party software/);
});

test('Apache-2.0 is taken only where the licence offers it alone', () => {
  const cases = {
    'MIT OR Apache-2.0': true,
    'MIT/Apache-2.0': true,
    'Apache-2.0': true,
    'Unlicense OR (MIT AND BSD-3-Clause) OR Apache-2.0': true,
    'Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT': true,
    '(MIT OR Apache-2.0) AND Unicode-3.0': false,
    'ISC AND (Apache-2.0 OR ISC)': false,
    'Apache-2.0 WITH LLVM-exception': false,
    MIT: false,
    '': false,
  };
  const r = python('-c', `import sys, json\nsys.path.insert(0, sys.argv[1])\nimport licences\nprint(json.dumps({e: licences.allows(e, 'Apache-2.0') for e in json.loads(sys.argv[2])}))`, packaging, JSON.stringify(Object.keys(cases)));
  assert.equal(r.status, 0, r.text);
  assert.deepEqual(JSON.parse(r.text), cases);
});
