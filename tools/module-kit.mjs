#!/usr/bin/env node
// Writes the folder homesm-kit/ of the subsystems (zeesm, zwsm, mtsm, thsm,
// tssm) anew: a copy of what each needs of HomeSM to be built and released on
// its own. The page is docs/development/ci.md, "What a subsystem has of HomeSM".
//
//   node tools/module-kit.mjs <checkout> ...            writes it
//   node tools/module-kit.mjs --check <checkout> ...    says whether it is the same as here
//
// What goes in: the crates the checkout's Cargo.toml takes from
// homesm-kit/crates/, and those they need themselves, without their tests/; the
// parts of contracts/ that homesm-base is built from; the builder image and the
// build of a module; the licence. All of it is copied as it lies here, but for
// Cargo.toml, which has only what these crates take from HomeSM's.
//
// Exit status: 0 done, 1 --check found a difference, or a refusal, 2 a call it
// cannot read. Needs Node.js 22 or newer and no package.

import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const KIT = 'homesm-kit';
const COPIED = [
  'LICENSE',
  'rustfmt.toml',
  'contracts/capabilities',
  'contracts/kinds.yaml',
  'contracts/units.yaml',
  'packaging/Dockerfile.build',
  'packaging/build-image.sh',
  'packaging/licences',
  'packaging/licences.py',
  'packaging/module-targets.sh',
  'packaging/module.sh',
];
const README = `# homesm-kit

What this repository needs of [HomeSM](https://github.com/homesm/homesm) to be
built and released on its own: a few of its crates, its builder image and its
build of a module. It is a copy. Nothing here is edited by hand: a change is made
in HomeSM, and its \`node tools/module-kit.mjs <this checkout>\` writes the folder
anew.

Copyright 2026 The HomeSM authors. Licensed under the Apache License, Version
2.0 ([LICENSE](LICENSE)).
`;

const here = (path) => readFileSync(join(root, path), 'utf8');

/** Every file at or below a path, by its name from the folder, in order. */
function filesOf(folder, path = '') {
  const at = join(folder, path);
  if (!existsSync(at)) return [];
  if (!statSync(at).isDirectory()) return [path];
  return readdirSync(at).sort().flatMap((name) => filesOf(folder, path ? `${path}/${name}` : name));
}

/** What a crate takes from its workspace: `serde.workspace = true`, `nix = { workspace = true`. */
const takenBy = (crate) => [...here(`crates/${crate}/Cargo.toml`).matchAll(/^([\w-]+)(?:\.| = \{ )workspace = true/gm)].map((found) => found[1]);

/** The crates a checkout is built with, and those they need. */
function cratesOf(checkout) {
  const manifest = join(checkout, 'Cargo.toml');
  const named = existsSync(manifest) ? [...readFileSync(manifest, 'utf8').matchAll(new RegExp(`"${KIT}/crates/(homesm-[a-z-]+)"`, 'g'))] : [];
  const crates = new Set(named.map((found) => found[1]));
  // A Set gives what is added to it on the way, too.
  for (const crate of crates) for (const name of takenBy(crate)) if (name.startsWith('homesm-')) crates.add(name);
  return [...crates].sort();
}

/** HomeSM's Cargo.toml with only what the crates take from it. */
function manifestFor(crates) {
  const sections = new Map(here('Cargo.toml').split(/^(?=\[)/m).map((text) => [text.split('\n', 1)[0], text]));
  const lines = (name) => (sections.get(name) ?? '').split('\n').slice(1).filter((line) => line && !line.startsWith('#'));
  const taken = new Set(crates.flatMap(takenBy));
  return [
    '# The workspace of the crates in this folder: what they take from HomeSM\'s own Cargo.toml.',
    ...['[workspace]', 'resolver = "3"', 'members = ["crates/*"]'],
    ...['', '[workspace.package]', ...lines('[workspace.package]')],
    ...['', '[workspace.dependencies]', ...lines('[workspace.dependencies]').filter((line) => taken.has(line.split(' ', 1)[0]))],
    ...['[workspace.lints.rust]', '[workspace.lints.clippy]'].flatMap((name) => ['', name, ...lines(name)]),
    '',
  ].join('\n');
}

/** The folder's files for a checkout: name to content. */
export function kitFor(checkout) {
  const crates = cratesOf(checkout);
  if (crates.length === 0) return undefined;
  const kit = new Map([['README.md', README], ['Cargo.toml', manifestFor(crates)]]);
  const parts = crates.flatMap((crate) => ['Cargo.toml', 'build.rs', 'src'].map((part) => `crates/${crate}/${part}`));
  for (const path of [...COPIED, ...parts].flatMap((part) => filesOf(root, part))) kit.set(path, here(path));
  return kit;
}

/** The names of the files that are not as they should be. */
export function differences(checkout, kit) {
  const folder = join(checkout, KIT);
  const names = new Set([...kit.keys(), ...filesOf(folder)]);
  return [...names].filter((name) => !kit.has(name) || !existsSync(join(folder, name)) || readFileSync(join(folder, name), 'utf8') !== kit.get(name)).sort();
}

export function write(checkout, kit) {
  const folder = join(checkout, KIT);
  rmSync(folder, { recursive: true, force: true });
  for (const [name, text] of kit) {
    mkdirSync(dirname(join(folder, name)), { recursive: true });
    writeFileSync(join(folder, name), text);
  }
}

function main(args) {
  const check = args[0] === '--check';
  const checkouts = check ? args.slice(1) : args;
  if (checkouts.length === 0 || checkouts.some((one) => one.startsWith('-'))) {
    console.error('node tools/module-kit.mjs [--check] <checkout> ...');
    return 2;
  }
  let status = 0;
  for (const checkout of checkouts.map((one) => resolve(one))) {
    const kit = kitFor(checkout);
    if (!kit) {
      console.error(`module-kit: ${checkout}/Cargo.toml takes no crate from ${KIT}/crates/`);
      return 1;
    }
    const changed = differences(checkout, kit);
    if (changed.length > 0 && check) status = 1;
    if (changed.length > 0 && !check) write(checkout, kit);
    const which = changed.length > 5 ? `${changed.length} files` : changed.join(', ');
    console.log(`${basename(checkout)}: ${changed.length === 0 ? 'the same as here' : `${check ? 'differs in' : 'written anew,'} ${which}`}`);
  }
  return status;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main(process.argv.slice(2));
