#!/usr/bin/env node
// The subsystem programs a package of HomeSM bundles (zeesm, zwsm, mtsm, thsm,
// tssm), against the lock file subsystems.lock at the repository's root. Its
// format is contracts/schemas/subsystems-lock.schema.json; the page is
// docs/development/ci.md, "The lock file of the subsystems".
//
//   node tools/subsystems.mjs check [--packages <list> | --allow-absent] [<name> ...]
//       Proves that the programs in out/<name>/ are the ones the lock file
//       names: every program it names is there with the SHA-256 it gives, and
//       no other program is. Without names, every subsystem of the lock file;
//       a name it has no entry for is a mismatch. Lists every mismatch and
//       exits 1 when there is one.
//       --packages windows,linux,smhub   what packages people install need on
//       (also linux-aarch64, linux-armv7, linux-riscv64, android-aarch64, android-armv7)
//       top: every subsystem names a program for each package of the list and
//       <name>.licences, the licence texts of its libraries, which all take,
//       was built in the profile `module`, and none is a dev build, but for one
//       whose entry says `dev_until_beta`.
//       --allow-absent   a subsystem with no program in out/ at all is left
//       out (a test package without it); one that is there must still match.
//
//   node tools/subsystems.mjs update <name> [<repository>]
//       Rewrites one entry from out/<name>/: the version, the commit, all 40
//       digits, and the profile from SOURCE, and the SHA-256 of every program
//       there, worked out from the file and compared with SHA256SUMS. Only a
//       release's SOURCE names a version. A beta or a stable version ends the
//       entry's `dev_until_beta`. <repository>
//       (owner/name) is needed only for a subsystem the lock file has no
//       entry for yet.
//
//   node tools/subsystems.mjs fetch [<name> ...]
//       Puts the programs the lock file names into out/<name>/, each from the
//       release of its version in the subsystem's repository on GitHub
//       (v<version>), and proves each against the SHA-256 the lock file gives.
//       What out/<name>/ held before is replaced once all of them are there
//       and right. An entry without a version is refused: its programs are a
//       build from a checkout, which no release holds.
//       --version <version>   another version of one subsystem instead, all
//       its programs, proved against the SHA512SUMS published with them: what
//       `update` then writes into the lock file. With --commit <40 digits>
//       too, it must have been built from that commit.
//       --from <address>   another server than https://github.com (tests).
//
// --lock <file> and --out <folder> name another lock file and another folder
// than subsystems.lock and out/ of the tree this script lies in.
//
// Exit status: 0 done, 1 a mismatch or a refusal, 2 a call it cannot read.
// Needs Node.js 22 or newer and no package.

import { createHash } from 'node:crypto';
import {
  chmodSync, createReadStream, createWriteStream, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync,
} from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { Readable, Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');

// The limits and patterns of the schema, and the tool's own for what it reads.
const MAX_LOCK_BYTES = 64 * 1024;
const MAX_RECORD_BYTES = 16 * 1024; // SOURCE, SHA256SUMS
const MAX_PROGRAM_BYTES = 256 * 1024 * 1024;
const MAX_SUBSYSTEMS = 16;
const MAX_PROGRAMS = 12;
const MAX_PROBLEMS_SHOWN = 50;
// A download: how often it is tried, and how long one try may take.
const TRIES = 3;
const TRY_MS = 5 * 60 * 1000;
const NAME = /^[a-z][a-z0-9]{1,15}$/;
const PROGRAM = /^[a-z][a-z0-9]{1,15}\.[a-z0-9_]{1,15}$/;
const REPOSITORY = /^[A-Za-z0-9][A-Za-z0-9-]{0,38}\/[A-Za-z0-9._-]{1,100}$/;
const COMMIT = /^[0-9a-f]{40}$/;
// 0.9.0-dev.3 is the build of a merge, 0.9.0-beta.1 a beta, 0.9.0 stable.
const VERSION = /^(0|[1-9][0-9]{0,8})(\.(0|[1-9][0-9]{0,8})){2}(-(dev|beta)\.[1-9][0-9]{0,8})?$/;
const isDev = (version) => version !== undefined && version.includes('-dev.');
// What `git log --format=%h` gives: a commit only while nothing else begins so.
const SHORT_COMMIT = /^[0-9a-f]{7,39}$/;
const PROFILE = /^[a-z][a-z0-9-]{0,31}$/;
const SHA256 = /^[0-9a-f]{64}$/;
const SHA512_LINE = /^([0-9a-f]{128}) [ *]([A-Za-z0-9][A-Za-z0-9._-]{0,99})$/;
// What a build leaves in out/<name>/ beside the programs.
const RECORDS = new Set(['SOURCE', 'SHA256SUMS']);
// The fields of format 1. A file with another field is refused, as the schema
// refuses it.
const LOCK_FIELDS = ['format', 'subsystems'];
const ENTRY_FIELDS = ['repository', 'dev_until_beta', 'version', 'commit', 'profile', 'programs'];
const PROGRAM_FIELDS = ['sha256'];
// The packages packaging/dist.sh makes, and the program each takes from
// out/<name>/.
const PACKAGES = new Map([
  ['windows', { suffix: 'exe', label: 'the Windows archive' }],
  ['linux', { suffix: 'x86_64', label: 'the Linux archive for x86-64' }],
  ['linux-aarch64', { suffix: 'aarch64', label: 'the Linux archive for ARM 64-bit' }],
  ['linux-armv7', { suffix: 'armv7', label: 'the Linux archive for ARM 32-bit' }],
  ['linux-riscv64', { suffix: 'riscv64', label: 'the Linux archive for RISC-V' }],
  ['smhub', { suffix: 'riscv64', label: 'the SMHUB package' }],
  ['android-aarch64', { suffix: 'android_aarch64', label: 'the Android archive for ARM 64-bit' }],
  ['android-armv7', { suffix: 'android_armv7', label: 'the Android archive for ARM 32-bit' }],
]);
// The licence texts of a subsystem's libraries, a file for all packages beside
// its programs, treated as one of them (packaging/licences.py).
const LICENCES = 'licences';
// The Cargo profile of the programs in packages people install.
const PACKAGE_PROFILE = 'module';

const USAGE = `Usage:
  node tools/subsystems.mjs check [--packages <list> | --allow-absent] [<name> ...]
  node tools/subsystems.mjs update <name> [<repository>]
  node tools/subsystems.mjs fetch [<name> ...]
  node tools/subsystems.mjs fetch --version <version> [--commit <commit>] <name>
Packages: ${[...PACKAGES.keys()].join(', ')}, separated by commas
Options: --lock <file> (default subsystems.lock), --out <folder> (default out)`;

// A refusal is an answer, not a fault: it is printed and the exit status is 1.
class Refusal extends Error {}
const refuse = (message) => {
  throw new Refusal(message);
};
class BadCall extends Error {}

const isObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);
const own = (object, key) => (Object.hasOwn(object, key) ? object[key] : undefined);
// A commit as a line of output names it.
const short = (commit) => commit.slice(0, 12);
// What a subsystem's programs are called: by their version, or by their commit
// when they are of none.
const called = ({ version, commit }) => version ?? short(commit);
// A path as a person reads it: from the tree's root when it lies inside.
const show = (path) => {
  const inside = relative(root, path);
  return (inside && !inside.startsWith('..') && !isAbsolute(inside) ? inside : path).replaceAll('\\', '/');
};

const readSmall = (file, limit) => {
  let size;
  try {
    size = statSync(file).size;
  } catch {
    refuse(`${show(file)} is not there`);
  }
  if (size > limit) refuse(`${show(file)} is larger than ${limit} bytes`);
  return readFileSync(file, 'utf8');
};

// The lock file, held to its format as the schema holds it.
const readLock = (file) => {
  let lock;
  try {
    lock = JSON.parse(readSmall(file, MAX_LOCK_BYTES));
  } catch (e) {
    if (e instanceof Refusal) throw e;
    refuse(`${show(file)} is not JSON: ${e.message}`);
  }
  const bad = (message) => refuse(`${show(file)}: ${message}`);
  const known = (object, fields, where) => {
    const field = Object.keys(object).find((key) => !fields.includes(key));
    if (field !== undefined) bad(`${where}has the field ${JSON.stringify(field)}, which format 1 does not have`);
  };
  if (!isObject(lock)) bad('is not an object');
  known(lock, LOCK_FIELDS, '');
  if (lock.format !== 1) bad(`has format ${JSON.stringify(lock.format)}; this tool reads format 1`);
  if (!isObject(lock.subsystems)) bad('has no subsystems');
  const names = Object.keys(lock.subsystems);
  if (names.length > MAX_SUBSYSTEMS) bad(`names ${names.length} subsystems; at most ${MAX_SUBSYSTEMS}`);
  for (const name of names) {
    const entry = lock.subsystems[name];
    if (!NAME.test(name)) bad(`${JSON.stringify(name)} is not a subsystem's name`);
    if (!isObject(entry)) bad(`${name} is not an object`);
    known(entry, ENTRY_FIELDS, `${name} `);
    if (typeof entry.repository !== 'string' || !REPOSITORY.test(entry.repository)) bad(`${name}: repository must be owner/name`);
    if (entry.version !== undefined && (typeof entry.version !== 'string' || !VERSION.test(entry.version))) bad(`${name}: version must be three numbers, 1.4.0, or a beta or dev build of them, 1.4.0-beta.1`);
    if (entry.dev_until_beta !== undefined && entry.dev_until_beta !== true) bad(`${name}: dev_until_beta is true or not there`);
    if (typeof entry.commit !== 'string' || !COMMIT.test(entry.commit)) bad(`${name}: commit must be the 40 hexadecimal digits of a commit`);
    if (entry.profile !== undefined && (typeof entry.profile !== 'string' || !PROFILE.test(entry.profile))) bad(`${name}: profile is not a profile's name`);
    if (!isObject(entry.programs)) bad(`${name} has no programs`);
    const files = Object.keys(entry.programs);
    if (files.length < 1 || files.length > MAX_PROGRAMS) bad(`${name} names ${files.length} programs; 1 to ${MAX_PROGRAMS}`);
    for (const f of files) {
      if (!PROGRAM.test(f)) bad(`${name}: ${JSON.stringify(f)} is not a program's file name`);
      if (isObject(entry.programs[f])) known(entry.programs[f], PROGRAM_FIELDS, `${name}: ${f} `);
      const sum = isObject(entry.programs[f]) ? entry.programs[f].sha256 : undefined;
      if (typeof sum !== 'string' || !SHA256.test(sum)) bad(`${name}: ${f} has no SHA-256 of 64 lower-case hexadecimal digits`);
    }
  }
  return lock;
};

// The lock file's text: two spaces, one program per line, a final newline.
const lockText = (lock) =>
  `${JSON.stringify(lock, null, 2).replace(/\{\n\s+"sha256": "([0-9a-f]{64})"\n\s+\}/g, '{ "sha256": "$1" }')}\n`;

// Everything in out/<name>/ that packaging could take for a program: every
// file but the two records. A link counts as what it leads to.
const programsIn = (folder) => {
  if (!existsSync(folder)) return [];
  let names;
  try {
    names = readdirSync(folder).sort();
  } catch (e) {
    refuse(`${show(folder)} cannot be read as a folder: ${e.message}`);
  }
  const found = [];
  for (const name of names) {
    if (RECORDS.has(name)) continue;
    let stat;
    try {
      stat = statSync(join(folder, name));
    } catch (e) {
      refuse(`${show(join(folder, name))} cannot be read: ${e.message}`);
    }
    if (!stat.isDirectory()) found.push(name);
  }
  return found;
};

// A file's SHA-256, read as a stream so that no program is held in memory.
const sha256 = (file) =>
  new Promise((done, fail) => {
    const unreadable = (e) => fail(new Refusal(`${show(file)} cannot be read: ${e.message}`));
    let size;
    try {
      size = statSync(file).size;
    } catch (e) {
      unreadable(e);
      return;
    }
    if (size > MAX_PROGRAM_BYTES) {
      fail(new Refusal(`${show(file)} is larger than ${MAX_PROGRAM_BYTES} bytes: not a program`));
      return;
    }
    const hash = createHash('sha256');
    createReadStream(file)
      .on('error', unreadable)
      .on('data', (chunk) => hash.update(chunk))
      .on('end', () => done(hash.digest('hex')));
  });

const check = async (lockFile, out, names, { allowAbsent, packages }) => {
  const lock = readLock(lockFile);
  const problems = [];
  const lines = [];
  for (const name of names.length ? names : Object.keys(lock.subsystems)) {
    const folder = join(out, name);
    const found = programsIn(folder);
    if (allowAbsent && found.length === 0) {
      lines.push(`${name}: no program in ${show(folder)}; left out`);
      continue;
    }
    const entry = own(lock.subsystems, name);
    if (!entry) {
      problems.push(`${name}: ${show(lockFile)} has no entry for it`);
      continue;
    }
    const named = Object.keys(entry.programs);
    for (const f of named) {
      const path = join(folder, f);
      if (!found.includes(f)) {
        problems.push(`${show(path)}: missing; the lock file names it for ${name} at ${called(entry)}`);
        continue;
      }
      const actual = await sha256(path);
      const expected = entry.programs[f].sha256;
      if (actual !== expected) {
        problems.push(`${show(path)}: not the program the lock file names for ${name} at ${called(entry)}: its SHA-256 is ${actual}, the lock file has ${expected}`);
      }
    }
    for (const f of found) {
      if (!named.includes(f)) problems.push(`${show(join(folder, f))}: the lock file does not name it`);
    }
    for (const p of packages ?? []) {
      const { suffix, label } = PACKAGES.get(p);
      if (!named.includes(`${name}.${suffix}`)) problems.push(`${name}: the lock file names no ${name}.${suffix}, which ${label} takes`);
    }
    if (packages && !named.includes(`${name}.${LICENCES}`)) {
      problems.push(`${name}: the lock file names no ${name}.${LICENCES}, the licence texts of its libraries, which every package takes`);
    }
    if (packages && entry.profile !== undefined && entry.profile !== PACKAGE_PROFILE) {
      problems.push(`${name}: built in the profile ${entry.profile}; packages people install take the profile ${PACKAGE_PROFILE}`);
    }
    if (packages && isDev(entry.version) && !entry.dev_until_beta) {
      problems.push(`${name}: ${entry.version} is a dev build; packages people install take betas and stable versions of it`);
    }
    lines.push(`${name} ${called(entry)}: ${named.join(', ')}`);
  }
  if (problems.length) {
    console.error(`subsystems: ${problems.length} mismatch${problems.length === 1 ? '' : 'es'} between ${show(out)}/ and ${show(lockFile)}`);
    for (const p of problems.slice(0, MAX_PROBLEMS_SHOWN)) console.error(`  ${p}`);
    if (problems.length > MAX_PROBLEMS_SHOWN) console.error(`  and ${problems.length - MAX_PROBLEMS_SHOWN} more`);
    console.error(
      '`node tools/subsystems.mjs fetch` takes the programs the lock file names from their releases;\n' +
        '`sh ../<name>/homesm-kit/packaging/module.sh out/<name>` builds them from a checkout;\n' +
        '`node tools/subsystems.mjs update <name>` rewrites an entry from out/<name>/.',
    );
    return 1;
  }
  for (const line of lines) console.log(`subsystems: ${line}`);
  console.log(`subsystems: the programs in ${show(out)}/ are the ones ${show(lockFile)} names${packages ? `, with one of each subsystem for: ${packages.join(', ')}` : ''}`);
  return 0;
};

// out/<name>/SOURCE, as packaging/module.sh writes it:
//   <name> <commit, all 40 digits> <date> <the commit's subject>
//   profile <profile>
// A release's has one line more: version <version>
const readSource = (file, name) => {
  const lines = readSmall(file, MAX_RECORD_BYTES).split('\n');
  const [program, commit] = lines[0].trim().split(/\s+/);
  if (program !== name) refuse(`${show(file)} is about ${JSON.stringify(program ?? '')}, not ${name}`);
  if (commit && SHORT_COMMIT.test(commit)) {
    refuse(`${show(file)} names the shortened commit ${commit}; the lock file takes all 40 digits, which its build records: build ${name} again`);
  }
  if (!commit || !COMMIT.test(commit)) refuse(`${show(file)} names no commit after ${name}`);
  const profile = lines.map((line) => /^profile\s+(\S+)\s*$/.exec(line)?.[1]).find((p) => p !== undefined);
  if (profile !== undefined && !PROFILE.test(profile)) refuse(`${show(file)}: ${JSON.stringify(profile)} is not a profile's name`);
  const version = lines.map((line) => /^version\s+(\S+)\s*$/.exec(line)?.[1]).find((v) => v !== undefined);
  if (version !== undefined && !VERSION.test(version)) refuse(`${show(file)}: ${JSON.stringify(version)} is not a version`);
  return { version, commit, profile };
};

// out/<name>/SHA256SUMS, as sha256sum writes it: "<sum>  <file>" or "<sum> *<file>".
const readSums = (file) => {
  const sums = new Map();
  for (const line of readSmall(file, MAX_RECORD_BYTES).split('\n')) {
    if (!line.trim()) continue;
    const m = /^([0-9a-f]{64}) [ *](.+?)\s*$/.exec(line);
    if (!m) refuse(`${show(file)} has a line that is not a SHA-256 sum: ${JSON.stringify(line.slice(0, 80))}`);
    sums.set(m[2], m[1]);
  }
  return sums;
};

const update = async (lockFile, out, name, repository) => {
  const lock = existsSync(lockFile) ? readLock(lockFile) : { format: 1, subsystems: {} };
  const before = existsSync(lockFile) ? readFileSync(lockFile, 'utf8') : '';
  const folder = join(out, name);
  if (!existsSync(folder)) refuse(`${show(folder)}/ is not there; fetch puts a release's programs there, and homesm-kit/packaging/module.sh of ${name}'s checkout builds them`);
  const source = readSource(join(folder, 'SOURCE'), name);
  const sums = readSums(join(folder, 'SHA256SUMS'));
  const found = programsIn(folder);
  if (found.length < 1) refuse(`${show(folder)}/ holds no program`);
  if (found.length > MAX_PROGRAMS) refuse(`${show(folder)}/ holds ${found.length} files; a subsystem has at most ${MAX_PROGRAMS} programs`);
  const programs = {};
  for (const f of found) {
    const path = join(folder, f);
    if (!PROGRAM.test(f) || !f.startsWith(`${name}.`)) {
      refuse(`${show(path)} is not a program of ${name} (${name}.<machine>: riscv64, x86_64, exe, aarch64, armv7, android_aarch64, android_armv7, macos_aarch64, macos_x86_64; or ${name}.licences), nor SOURCE or SHA256SUMS`);
    }
    const actual = await sha256(path);
    if (sums.get(f) !== actual) {
      refuse(`${show(join(folder, 'SHA256SUMS'))} does not agree with ${f}: the build did not finish, or the file changed after it`);
    }
    programs[f] = { sha256: actual };
  }
  for (const f of sums.keys()) {
    if (!found.includes(f)) refuse(`${show(join(folder, 'SHA256SUMS'))} names ${f}, which is not there`);
  }

  const existing = own(lock.subsystems, name);
  const home = repository ?? existing?.repository;
  if (!home) refuse(`${show(lockFile)} has no entry for ${name}: give its repository (owner/name) after the name`);
  if (!existing && Object.keys(lock.subsystems).length >= MAX_SUBSYSTEMS) refuse(`${show(lockFile)} already names ${MAX_SUBSYSTEMS} subsystems`);
  const entry = { repository: home };
  // Until its first beta: a dev build and a build from a checkout leave it as it is.
  if (existing?.dev_until_beta && (source.version === undefined || isDev(source.version))) entry.dev_until_beta = true;
  if (source.version !== undefined) entry.version = source.version;
  entry.commit = source.commit;
  if (source.profile !== undefined) entry.profile = source.profile;
  entry.programs = programs;
  lock.subsystems[name] = entry;

  const text = lockText(lock);
  const what = `${name} ${called(entry)}${entry.profile ? ` (${entry.profile})` : ''}: ${found.join(', ')}`;
  if (text === before) {
    console.log(`subsystems: ${what}; ${show(lockFile)} already says so`);
    return 0;
  }
  const draft = `${lockFile}.new`;
  writeFileSync(draft, text);
  renameSync(draft, lockFile);
  console.log(`subsystems: ${what}; ${show(lockFile)} rewritten`);
  return 0;
};

// One file of a release, into `path`, at most `limit` bytes. GitHub answers
// with another address, which fetch follows.
const download = async (url, path, limit) => {
  for (let attempt = 1; ; attempt++) {
    try {
      const answer = await fetch(url, { signal: AbortSignal.timeout(TRY_MS) });
      if (answer.status === 404) refuse(`${url} is not there`);
      if (!answer.ok) throw new Error(`the server answered ${answer.status}`);
      let size = 0;
      const counted = new Transform({
        transform(chunk, _, next) {
          size += chunk.length;
          if (size > limit) next(new Refusal(`${url} is larger than ${limit} bytes`));
          else next(null, chunk);
        },
      });
      await pipeline(Readable.fromWeb(answer.body), counted, createWriteStream(path));
      return;
    } catch (e) {
      if (e instanceof Refusal) throw e;
      if (attempt >= TRIES) refuse(`${url} cannot be fetched: ${e.cause?.message ?? e.message}`);
      await new Promise((done) => setTimeout(done, attempt * 2000));
    }
  }
};

const digestOf = async (algorithm, path) => {
  const hash = createHash(algorithm);
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
};

// A release's programs and its SOURCE into out/<name>/, with their SHA256SUMS,
// as packaging/module.sh leaves them. They are gathered in a folder beside it,
// which takes its place only when everything is right. `other` names another
// version than the entry's, and the commit it must be of when that is known.
const fetchOne = async (out, name, entry, from, other) => {
  const { version, commit } = other ?? entry;
  const tag = `v${version}`;
  const release = `${from}/${entry.repository}/releases/download/${tag}`;
  const folder = join(out, name);
  const draft = join(out, `.${name}.fetching`);
  rmSync(draft, { recursive: true, force: true });
  mkdirSync(draft, { recursive: true });
  try {
    let files = Object.keys(entry.programs);
    const sums = new Map();
    if (other) {
      await download(`${release}/SHA512SUMS`, join(draft, 'SHA512SUMS'), MAX_RECORD_BYTES);
      for (const line of readFileSync(join(draft, 'SHA512SUMS'), 'utf8').split('\n')) {
        if (!line.trim()) continue;
        const m = SHA512_LINE.exec(line);
        if (!m) refuse(`the SHA512SUMS of ${name} ${tag} has a line that is not a sum and a plain file name`);
        sums.set(m[2], m[1]);
      }
      rmSync(join(draft, 'SHA512SUMS'));
      if (!sums.has('SOURCE')) refuse(`${name} ${tag} has no SOURCE, which names what it was built from`);
      // A program that also runs on its own has files for that in the same release, <name>-<version>-….
      files = [...sums.keys()].filter((f) => f !== 'SOURCE' && !f.startsWith(`${name}-${version}-`)).sort();
      const stranger = files.find((f) => !PROGRAM.test(f) || !f.startsWith(`${name}.`));
      if (stranger) refuse(`${name} ${tag} holds ${stranger}, which is not a program of ${name}`);
      if (files.length < 1 || files.length > MAX_PROGRAMS) refuse(`${name} ${tag} holds ${files.length} programs; 1 to ${MAX_PROGRAMS}`);
    }
    const lines = [];
    for (const f of files) {
      const path = join(draft, f);
      await download(`${release}/${f}`, path, MAX_PROGRAM_BYTES);
      const actual = await digestOf('sha256', path);
      if (other) {
        if ((await digestOf('sha512', path)) !== sums.get(f)) refuse(`${f} of ${name} ${tag} is not the file its SHA512SUMS names`);
      } else if (actual !== entry.programs[f].sha256) {
        refuse(`${f} of ${name} ${tag} is not the program the lock file names: its SHA-256 is ${actual}, the lock file has ${entry.programs[f].sha256}`);
      }
      chmodSync(path, 0o755);
      lines.push(`${actual}  ${f}\n`);
    }
    await download(`${release}/SOURCE`, join(draft, 'SOURCE'), MAX_RECORD_BYTES);
    if (other && (await digestOf('sha512', join(draft, 'SOURCE'))) !== sums.get('SOURCE')) {
      refuse(`SOURCE of ${name} ${tag} is not the file its SHA512SUMS names`);
    }
    const source = readSource(join(draft, 'SOURCE'), name);
    if (commit !== undefined && source.commit !== commit) refuse(`${name} ${tag} was built from ${source.commit}, not from ${commit}`);
    if (source.version !== version) refuse(`${name} ${tag} says it is ${source.version === undefined ? 'no version' : `version ${source.version}`}`);
    writeFileSync(join(draft, 'SHA256SUMS'), lines.join(''));
    rmSync(folder, { recursive: true, force: true });
    renameSync(draft, folder);
    console.log(`subsystems: ${name} ${called(source)}: ${files.join(', ')}, from ${entry.repository} ${tag}`);
  } finally {
    rmSync(draft, { recursive: true, force: true });
  }
};

const fetchAll = async (lockFile, out, names, { other, from }) => {
  const lock = readLock(lockFile);
  const wanted = names.length ? names : Object.keys(lock.subsystems);
  // Before anything is fetched.
  for (const name of wanted) {
    const entry = own(lock.subsystems, name);
    if (!entry) refuse(`${show(lockFile)} has no entry for ${name}`);
    if (!other && entry.version === undefined) {
      refuse(`${show(lockFile)} names no version of ${name}, but a build of ${short(entry.commit)} from a checkout, which no release holds; packages people install take betas and stable versions`);
    }
  }
  for (const name of wanted) await fetchOne(out, name, lock.subsystems[name], from, other);
  return 0;
};

const main = async (argv) => {
  const options = {
    lock: join(root, 'subsystems.lock'),
    out: join(root, 'out'),
    allowAbsent: false,
    packages: undefined,
    commit: undefined,
    version: undefined,
    from: undefined,
  };
  const words = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--lock' || arg === '--out') {
      const value = argv[++i];
      if (value === undefined) throw new BadCall(`${arg} needs a value`);
      options[arg.slice(2)] = resolve(value);
    } else if (arg === '--packages') {
      const value = argv[++i];
      if (value === undefined) throw new BadCall('--packages needs a list');
      options.packages = value.split(',');
      for (const p of options.packages) if (!PACKAGES.has(p)) throw new BadCall(`${JSON.stringify(p)} is not a package`);
    } else if (arg === '--commit') {
      options.commit = argv[++i];
      if (!COMMIT.test(options.commit ?? '')) throw new BadCall('--commit needs the 40 hexadecimal digits of a commit');
    } else if (arg === '--version') {
      options.version = argv[++i];
      if (!VERSION.test(options.version ?? '')) throw new BadCall('--version needs three numbers, 1.4.0, or a beta or dev build of them, 1.4.0-beta.1');
    } else if (arg === '--from') {
      options.from = argv[++i];
      if (!/^https?:\/\/[^\s?#]+[^\s?#/]$/.test(options.from ?? '')) throw new BadCall('--from needs an address, without a slash at its end');
    } else if (arg === '--allow-absent') options.allowAbsent = true;
    else if (arg === '-h' || arg === '--help') {
      console.log(USAGE);
      return 0;
    } else if (arg.startsWith('-')) throw new BadCall(`unknown option ${arg}`);
    else words.push(arg);
  }
  const [command, ...rest] = words;
  if (options.commit && !options.version && command === 'fetch') throw new BadCall('--commit goes with --version');
  const other = options.version || options.commit ? { version: options.version, commit: options.commit } : undefined;
  if (command !== 'fetch' && (other || options.from)) throw new BadCall('--version, --commit and --from belong to fetch');
  if (command === 'fetch') {
    for (const name of rest) if (!NAME.test(name)) throw new BadCall(`${JSON.stringify(name)} is not a subsystem's name`);
    if (options.allowAbsent || options.packages) throw new BadCall('--allow-absent and --packages belong to check');
    if (other && rest.length !== 1) throw new BadCall('--version and --commit go with one name');
    return fetchAll(options.lock, options.out, rest, { other, from: options.from ?? 'https://github.com' });
  }
  if (command === 'check') {
    for (const name of rest) if (!NAME.test(name)) throw new BadCall(`${JSON.stringify(name)} is not a subsystem's name`);
    if (options.allowAbsent && options.packages) {
      throw new BadCall('--allow-absent and --packages do not go together: packages people install leave no subsystem out');
    }
    return check(options.lock, options.out, rest, options);
  }
  if (command === 'update') {
    const [name, repository, ...more] = rest;
    if (!name || more.length) throw new BadCall('update takes one name, and a repository for a new subsystem');
    if (!NAME.test(name)) throw new BadCall(`${JSON.stringify(name)} is not a subsystem's name`);
    if (repository !== undefined && !REPOSITORY.test(repository)) throw new BadCall(`${JSON.stringify(repository)} is not owner/name`);
    if (options.allowAbsent || options.packages) throw new BadCall('--allow-absent and --packages belong to check');
    return update(options.lock, options.out, name, repository);
  }
  throw new BadCall(command ? `unknown command ${command}` : 'no command');
};

try {
  process.exitCode = await main(process.argv.slice(2));
} catch (e) {
  if (e instanceof Refusal) {
    console.error(`subsystems: ${e.message}`);
    process.exitCode = 1;
  } else if (e instanceof BadCall) {
    console.error(`subsystems: ${e.message}\n${USAGE}`);
    process.exitCode = 2;
  } else throw e;
}
