// Tests of tools/subsystems.mjs, each in a folder of its own with small
// stand-in programs:   node --test tools/subsystems.test.mjs
// Needs Node.js 22 or newer and no package.

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const tool = join(dirname(fileURLToPath(import.meta.url)), 'subsystems.mjs');
const sum = (text) => createHash('sha256').update(text).digest('hex');
// Commits as a build records them, and as a line of output names them.
const COMMIT = 'ea2627fb0acdac920da5be8bc4d8cfec7f628f36';
const OTHER = 'aa8fd17a99020a3dd571081ce3a87dad05c67ca4';
const SHORT = 'ea2627fb0acd';

// A folder with out/ in it; `run` calls the tool on it.
const place = (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'subsystems-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const lock = join(dir, 'subsystems.lock');
  const out = join(dir, 'out');
  mkdirSync(out);
  const run = (...args) => {
    const r = spawnSync(process.execPath, [tool, '--lock', lock, '--out', out, ...args], { encoding: 'utf8' });
    return { status: r.status, text: r.stdout + r.stderr };
  };
  return { dir, lock, out, run };
};

// What packaging/module.sh leaves in out/<name>/: the programs, SHA256SUMS and SOURCE.
const build = (out, name, programs, { commit = COMMIT, profile = 'module', version, mark = '*' } = {}) => {
  const folder = join(out, name);
  mkdirSync(folder, { recursive: true });
  for (const [file, text] of Object.entries(programs)) writeFileSync(join(folder, file), text);
  writeFileSync(
    join(folder, 'SHA256SUMS'),
    Object.entries(programs)
      .map(([file, text]) => `${sum(text)} ${mark}${file}\n`)
      .join(''),
  );
  writeFileSync(join(folder, 'SOURCE'), `${name} ${commit} 2026-11-09 A subject line of the commit\nprofile ${profile}\n${version ? `version ${version}\n` : ''}`);
  return folder;
};
const three = (name) => ({ [`${name}.exe`]: `${name} for Windows`, [`${name}.riscv64`]: `${name} for an SMHUB`, [`${name}.x86_64`]: `${name} for Linux` });
// What packages take of a subsystem: the programs, and the licence texts of its libraries.
const packable = (name) => ({ ...three(name), [`${name}.licences`]: `the licence texts of ${name}'s libraries` });

test('update writes an entry from out/<name>/, and check then passes', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'));
  const first = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(first.status, 0, first.text);
  assert.deepEqual(JSON.parse(readFileSync(p.lock, 'utf8')), {
    format: 1,
    subsystems: {
      zwsm: {
        repository: 'homesm/zwsm',
        commit: COMMIT,
        profile: 'module',
        programs: {
          'zwsm.exe': { sha256: sum('zwsm for Windows') },
          'zwsm.riscv64': { sha256: sum('zwsm for an SMHUB') },
          'zwsm.x86_64': { sha256: sum('zwsm for Linux') },
        },
      },
    },
  });
  // One program a line, and a final newline.
  assert.match(readFileSync(p.lock, 'utf8'), /\n        "zwsm\.exe": \{ "sha256": "[0-9a-f]{64}" \},\n/);
  assert.ok(readFileSync(p.lock, 'utf8').endsWith('}\n'));
  const check = p.run('check');
  assert.equal(check.status, 0, check.text);
  assert.match(check.text, new RegExp(`zwsm ${SHORT}: zwsm\\.exe, zwsm\\.riscv64, zwsm\\.x86_64`));
  const again = p.run('update', 'zwsm');
  assert.equal(again.status, 0, again.text);
  assert.match(again.text, /already says so/);
});

test('update writes the version a released build names, and a build from a checkout has none', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'), { version: '1.4.0' });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  const entry = () => JSON.parse(readFileSync(p.lock, 'utf8')).subsystems.zwsm;
  assert.deepEqual(Object.keys(entry()), ['repository', 'version', 'commit', 'profile', 'programs']);
  assert.equal(entry().version, '1.4.0');
  assert.match(p.run('check').text, /zwsm 1\.4\.0: zwsm\.exe/);
  build(p.out, 'zwsm', three('zwsm'), { commit: OTHER });
  assert.equal(p.run('update', 'zwsm').status, 0);
  assert.equal(Object.hasOwn(entry(), 'version'), false);
  build(p.out, 'zwsm', three('zwsm'), { version: '1.4' });
  const r = p.run('update', 'zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /SOURCE: "1\.4" is not a version/);
});

test('update keeps the repository and the other entries', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'));
  build(p.out, 'tssm', three('tssm'), { commit: OTHER });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  assert.equal(p.run('update', 'tssm', 'homesm/tssm').status, 0);
  const tssm = JSON.parse(readFileSync(p.lock, 'utf8')).subsystems.tssm;
  // A new build of zwsm from another commit, with sha256sum's text mark.
  const full = '0123456789abcdef0123456789abcdef01234567';
  build(p.out, 'zwsm', { 'zwsm.riscv64': 'a newer zwsm' }, { commit: full, profile: 'module-dev', mark: ' ' });
  rmSync(join(p.out, 'zwsm', 'zwsm.exe'));
  rmSync(join(p.out, 'zwsm', 'zwsm.x86_64'));
  const r = p.run('update', 'zwsm');
  assert.equal(r.status, 0, r.text);
  const after = JSON.parse(readFileSync(p.lock, 'utf8'));
  assert.deepEqual(after.subsystems.zwsm, {
    repository: 'homesm/zwsm',
    commit: full,
    profile: 'module-dev',
    programs: { 'zwsm.riscv64': { sha256: sum('a newer zwsm') } },
  });
  assert.deepEqual(after.subsystems.tssm, tssm);
  assert.equal(tssm.commit, OTHER);
  assert.deepEqual(Object.keys(after.subsystems), ['zwsm', 'tssm']);
  assert.equal(p.run('check').status, 0);
});

test('check --packages asks for a program for each package and the licence texts, built in the profile module', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', packable('zwsm'));
  build(p.out, 'zeesm', { 'zeesm.exe': 'zeesm for Windows', 'zeesm.licences': 'the licence texts of its libraries', 'zeesm.riscv64': 'zeesm for an SMHUB' }, { commit: OTHER });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  assert.equal(p.run('update', 'zeesm', 'homesm/zeesm').status, 0);

  let r = p.run('check', '--packages', 'windows,smhub');
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /with one of each subsystem for: windows, smhub/);
  // What is in out/ fits the lock file, and the Linux archive would still lack zeesm.
  assert.equal(p.run('check').status, 0);
  r = p.run('check', '--packages', 'windows,linux,smhub');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /1 mismatch between/);
  assert.match(r.text, /zeesm: the lock file names no zeesm\.x86_64, which the Linux archive for x86-64 takes/);
  assert.equal(p.run('check', '--packages', 'linux', 'zwsm').status, 0);
  // The archives for ARM and Android take programs of their own.
  r = p.run('check', '--packages', 'linux-aarch64,android-armv7', 'zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /zwsm: the lock file names no zwsm\.aarch64, which the Linux archive for ARM 64-bit takes/);
  assert.match(r.text, /zwsm: the lock file names no zwsm\.android_armv7, which the Android archive for ARM 32-bit takes/);
  assert.equal(p.run('check', '--packages', 'linux-riscv64', 'zwsm').status, 0);

  // A build in another profile is for a test package only.
  build(p.out, 'zwsm', packable('zwsm'), { profile: 'module-dev' });
  assert.equal(p.run('update', 'zwsm').status, 0);
  assert.equal(p.run('check', 'zwsm').status, 0);
  r = p.run('check', '--packages', 'smhub', 'zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /zwsm: built in the profile module-dev; packages people install take the profile module/);

  // An entry without a profile stands for the profile module.
  const lock = JSON.parse(readFileSync(p.lock, 'utf8'));
  delete lock.subsystems.zwsm.profile;
  writeFileSync(p.lock, JSON.stringify(lock));
  assert.equal(p.run('check', '--packages', 'windows,linux,smhub', 'zwsm').status, 0);

  // Every package takes the licence texts of the libraries built into the programs.
  build(p.out, 'zwsm', three('zwsm'));
  rmSync(join(p.out, 'zwsm', 'zwsm.licences'));
  assert.equal(p.run('update', 'zwsm').status, 0);
  assert.equal(p.run('check', 'zwsm').status, 0);
  r = p.run('check', '--packages', 'linux', 'zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /zwsm: the lock file names no zwsm\.licences, the licence texts of its libraries, which every package takes/);
});

test('check refuses a changed, a missing and an unnamed program', (t) => {
  const p = place(t);
  const folder = build(p.out, 'thsm', three('thsm'));
  assert.equal(p.run('update', 'thsm', 'homesm/thsm').status, 0);

  writeFileSync(join(folder, 'thsm.exe'), 'another program');
  let r = p.run('check');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /1 mismatch between/);
  assert.match(r.text, new RegExp(`thsm\\.exe: not the program the lock file names for thsm at ${SHORT}:`));
  assert.ok(r.text.includes(sum('another program')) && r.text.includes(sum('thsm for Windows')));

  rmSync(join(folder, 'thsm.exe'));
  r = p.run('check', 'thsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /thsm\.exe: missing/);

  writeFileSync(join(folder, 'thsm.exe'), 'thsm for Windows');
  assert.equal(p.run('check').status, 0);
  writeFileSync(join(folder, 'thsm.aarch64'), 'built, but not in the lock file');
  r = p.run('check');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /thsm\.aarch64: the lock file does not name it/);
});

test('check refuses a subsystem the lock file has no entry for', (t) => {
  const p = place(t);
  build(p.out, 'mtsm', three('mtsm'));
  assert.equal(p.run('update', 'mtsm', 'homesm/mtsm').status, 0);
  build(p.out, 'zeesm', three('zeesm'));
  let r = p.run('check', 'mtsm', 'zeesm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /zeesm: .* has no entry for it/);
  // A name every object answers to is still only a name.
  r = p.run('check', 'constructor');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /constructor: .* has no entry for it/);
});

test('check --allow-absent leaves out a subsystem that is not there at all, and nothing else', (t) => {
  const p = place(t);
  const folder = build(p.out, 'zwsm', three('zwsm'));
  build(p.out, 'tssm', three('tssm'));
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  assert.equal(p.run('update', 'tssm', 'homesm/tssm').status, 0);
  rmSync(join(p.out, 'tssm'), { recursive: true });

  let r = p.run('check');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /3 mismatches/);
  r = p.run('check', '--allow-absent');
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /tssm: no program in .*; left out/);
  assert.match(r.text, new RegExp(`zwsm ${SHORT}:`));

  // Records without programs are not there either; a part of the programs is a mismatch.
  rmSync(join(folder, 'zwsm.exe'));
  r = p.run('check', '--allow-absent');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /zwsm\.exe: missing/);
  rmSync(join(folder, 'zwsm.riscv64'));
  rmSync(join(folder, 'zwsm.x86_64'));
  assert.equal(p.run('check', '--allow-absent').status, 0);
});

test('update refuses a build whose records do not fit its programs', (t) => {
  const p = place(t);
  const folder = build(p.out, 'zwsm', three('zwsm'));

  writeFileSync(join(folder, 'zwsm.exe'), 'changed after the sums were written');
  let r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /SHA256SUMS does not agree with zwsm\.exe/);

  build(p.out, 'zwsm', three('zwsm'));
  rmSync(join(folder, 'zwsm.x86_64'));
  r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /SHA256SUMS names zwsm\.x86_64, which is not there/);

  build(p.out, 'zwsm', three('zwsm'));
  writeFileSync(join(folder, 'notes.txt'), 'not a program');
  r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /notes\.txt is not a program of zwsm/);
  rmSync(join(folder, 'notes.txt'));

  writeFileSync(join(folder, 'SOURCE'), `mtsm ${OTHER} 2026-11-09 Another program\nprofile module\n`);
  r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /SOURCE is about "mtsm", not zwsm/);

  writeFileSync(join(folder, 'SOURCE'), 'zwsm main 2026-11-09 A branch is not a commit\n');
  r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /names no commit/);

  // A shortened commit names a commit only while nothing else begins so.
  writeFileSync(join(folder, 'SOURCE'), 'zwsm ea2627f 2026-11-09 A subject line of the commit\nprofile module\n');
  r = p.run('update', 'zwsm', 'homesm/zwsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /SOURCE names the shortened commit ea2627f; the lock file takes all 40 digits/);

  // Nothing was written by any of them.
  assert.equal(p.run('check').status, 1);
  assert.match(p.run('check').text, /subsystems\.lock is not there/);

  r = p.run('update', 'thsm', 'homesm/thsm');
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /thsm\/ is not there; fetch puts a release's programs there/);
});

test('a lock file the tool cannot trust is refused', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'));
  const entry = { repository: 'homesm/zwsm', commit: COMMIT, programs: { 'zwsm.exe': { sha256: sum('zwsm for Windows') } } };
  const cases = [
    ['not JSON', 'is not JSON'],
    [JSON.stringify({ format: 2, subsystems: { zwsm: entry } }), 'has format 2; this tool reads format 1'],
    [JSON.stringify({ format: 1 }), 'has no subsystems'],
    [JSON.stringify({ format: 1, subsystems: { '../zwsm': entry } }), 'is not a subsystem\'s name'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, repository: 'zwsm' } } }), 'repository must be owner/name'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, commit: 'main' } } }), 'commit must be the 40 hexadecimal digits of a commit'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, commit: 'ea2627f' } } }), 'commit must be the 40 hexadecimal digits of a commit'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, version: 'v1.4.0' } } }), 'version must be three numbers, 1.4.0'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, version: '1.4.0-rc.1' } } }), 'version must be three numbers, 1.4.0'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, version: '1.4.0-beta.0' } } }), 'version must be three numbers, 1.4.0'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, dev_until_beta: false } } }), 'dev_until_beta is true or not there'],
    [JSON.stringify({ format: 1, later: {}, subsystems: { zwsm: entry } }), 'has the field "later", which format 1 does not have'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, tag: 'v1.0.0' } } }), 'zwsm has the field "tag", which format 1 does not have'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, programs: { 'zwsm.exe': { sha256: sum('x'), size: 1 } } } } }), 'zwsm: zwsm.exe has the field "size", which format 1 does not have'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, programs: {} } } }), 'names 0 programs'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, programs: { '../../etc/passwd': { sha256: sum('x') } } } } }), 'is not a program\'s file name'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, programs: { 'zwsm.exe': { sha256: 'ABC' } } } } }), 'has no SHA-256'],
    [JSON.stringify({ format: 1, subsystems: { zwsm: { ...entry, programs: { 'zwsm.exe': sum('x') } } } }), 'has no SHA-256'],
  ];
  for (const [text, message] of cases) {
    writeFileSync(p.lock, text);
    for (const args of [['check'], ['update', 'zwsm']]) {
      const r = p.run(...args);
      assert.equal(r.status, 1, `${text}: ${r.text}`);
      assert.ok(r.text.includes(message), `${text}: ${r.text}`);
    }
    assert.equal(readFileSync(p.lock, 'utf8'), text);
  }
});

test('a file where a subsystem\'s folder should be is refused', (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'));
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  rmSync(join(p.out, 'zwsm'), { recursive: true });
  writeFileSync(join(p.out, 'zwsm'), 'not a folder');
  for (const args of [['check'], ['check', '--allow-absent'], ['update', 'zwsm']]) {
    const r = p.run(...args);
    assert.equal(r.status, 1, r.text);
    assert.doesNotMatch(r.text, /\n\s+at /, 'a refusal, not a fault with its stack');
  }
});

test('a call it cannot read ends with status 2 and the usage', (t) => {
  const p = place(t);
  for (const args of [[], ['bundle'], ['update'], ['update', 'zwsm', 'zwsm'], ['update', 'zwsm', 'a/b', 'c'], ['check', '../zwsm'], ['check', '--strict'], ['update', '--allow-absent', 'zwsm'], ['check', '--lock'], ['check', '--packages'], ['check', '--packages', 'macos'], ['check', '--packages', 'linux,'], ['check', '--packages', 'linux', '--allow-absent'], ['update', '--packages', 'linux', 'zwsm']]) {
    const r = p.run(...args);
    assert.equal(r.status, 2, `${args.join(' ')}: ${r.text}`);
    assert.match(r.text, /Usage:/);
  }
});

// A stand-in for GitHub: the files of one release of homesm/zwsm, each behind
// the redirect GitHub answers with. `run` calls the tool without blocking it.
const VERSION = '1.4.0';
const RELEASES = '/homesm/zwsm/releases/download/';
const sum512 = (text) => createHash('sha512').update(text).digest('hex');
const github = async (t, p, files, { tag = `v${VERSION}`, hiccups = 0 } = {}) => {
  let failing = hiccups;
  const asked = [];
  const server = createServer((request, answer) => {
    asked.push(request.url);
    const file = request.url.replace(`${RELEASES}${tag}/`, '').replace('/assets/', '');
    if (!Object.hasOwn(files, file)) return answer.writeHead(404).end();
    if (request.url.startsWith(RELEASES)) return answer.writeHead(302, { location: `/assets/${file}` }).end();
    if (failing > 0) {
      failing -= 1;
      return answer.writeHead(503).end();
    }
    return answer.writeHead(200).end(files[file]);
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => server.close());
  const from = `http://127.0.0.1:${server.address().port}`;
  const run = (...args) =>
    new Promise((done) => {
      const child = spawn(process.execPath, [tool, '--lock', p.lock, '--out', p.out, 'fetch', '--from', from, ...args]);
      let text = '';
      child.stdout.on('data', (d) => (text += d));
      child.stderr.on('data', (d) => (text += d));
      child.on('close', (status) => done({ status, text }));
    });
  return { run, asked };
};
const source = (commit = COMMIT, version = VERSION) => `zwsm ${commit} 2026-11-09 A subject line of the commit\nprofile module\n${version ? `version ${version}\n` : ''}`;
const published = (files) => ({ ...files, SHA512SUMS: Object.entries(files).map(([f, text]) => `${sum512(text)}  ${f}\n`).join('') });

test('fetch puts the programs of the lock file into out/<name>/, and check then passes', async (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'), { version: VERSION });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  // What was there before is replaced as a whole.
  writeFileSync(join(p.out, 'zwsm', 'zwsm.armv7'), 'a program of an earlier build');
  writeFileSync(join(p.out, 'zwsm', 'zwsm.exe'), 'another build');
  const g = await github(t, p, { ...three('zwsm'), SOURCE: source() }, { hiccups: 1 });
  const r = await g.run();
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /zwsm 1\.4\.0: zwsm\.exe, zwsm\.riscv64, zwsm\.x86_64, from homesm\/zwsm v1\.4\.0/);
  assert.deepEqual(readdirSync(join(p.out, 'zwsm')).sort(), ['SHA256SUMS', 'SOURCE', 'zwsm.exe', 'zwsm.riscv64', 'zwsm.x86_64']);
  const check = p.run('check');
  assert.equal(check.status, 0, check.text);
  assert.match(p.run('update', 'zwsm').text, /already says so/);
});

test('fetch refuses what is not the lock file\'s, and leaves out/<name>/ as it was', async (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'), { version: VERSION });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  const cases = [
    [{ ...three('zwsm'), 'zwsm.riscv64': 'another program', SOURCE: source() }, /zwsm\.riscv64 of zwsm v1\.4\.0 is not the program the lock file names/],
    [{ 'zwsm.exe': 'zwsm for Windows', SOURCE: source() }, /zwsm\.riscv64 is not there/],
    [three('zwsm'), /SOURCE is not there/],
    [{ ...three('zwsm'), SOURCE: source(`${SHORT}${'0'.repeat(28)}`) }, /was built from ea2627fb0acd0{28}, not from/],
    [{ ...three('zwsm'), SOURCE: source(COMMIT, '1.5.0') }, /zwsm v1\.4\.0 says it is version 1\.5\.0/],
    [{ ...three('zwsm'), SOURCE: source(COMMIT, null) }, /zwsm v1\.4\.0 says it is no version/],
  ];
  for (const [files, message] of cases) {
    const g = await github(t, p, files);
    const r = await g.run('zwsm');
    assert.equal(r.status, 1, r.text);
    assert.match(r.text, message);
    assert.equal(p.run('check').status, 0);
    assert.equal(existsSync(join(p.out, '.zwsm.fetching')), false);
  }
  const nameless = await (await github(t, p, {})).run('mtsm');
  assert.equal(nameless.status, 1, nameless.text);
  assert.match(nameless.text, /no entry for mtsm/);
});

test('fetch refuses an entry without a version before it fetches anything', async (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'), { version: VERSION });
  build(p.out, 'mtsm', three('mtsm'));
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  assert.equal(p.run('update', 'mtsm', 'homesm/mtsm').status, 0);
  const g = await github(t, p, { ...three('zwsm'), SOURCE: source() });
  const r = await g.run();
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, new RegExp(`names no version of mtsm, but a build of ${SHORT} from a checkout`));
  assert.deepEqual(g.asked, []);
  assert.equal((await g.run('zwsm')).status, 0);
});

test('packages take betas and stable versions, and a dev build only until the first beta where the entry says so', (t) => {
  const p = place(t);
  const entry = () => JSON.parse(readFileSync(p.lock, 'utf8')).subsystems.mtsm;
  const packed = () => p.run('check', '--packages', 'windows,linux,smhub', 'mtsm');
  const take = (version) => {
    build(p.out, 'mtsm', packable('mtsm'), { version });
    const r = p.run('update', 'mtsm', 'homesm/mtsm');
    assert.equal(r.status, 0, r.text);
  };
  take('0.1.0-dev.4');
  assert.equal(p.run('check').status, 0);
  const r = packed();
  assert.equal(r.status, 1, r.text);
  assert.match(r.text, /mtsm: 0\.1\.0-dev\.4 is a dev build; packages people install take betas and stable versions of it/);

  const lock = JSON.parse(readFileSync(p.lock, 'utf8'));
  lock.subsystems.mtsm.dev_until_beta = true;
  writeFileSync(p.lock, JSON.stringify(lock));
  assert.equal(packed().status, 0);
  // Another dev build and a build from a checkout leave the exception.
  take('0.1.0-dev.5');
  assert.deepEqual(Object.keys(entry()), ['repository', 'dev_until_beta', 'version', 'commit', 'profile', 'programs']);
  assert.equal(packed().status, 0);
  take(undefined);
  assert.equal(entry().dev_until_beta, true);

  // The first beta ends it, for good.
  for (const version of ['0.1.0-beta.1', '0.1.0']) {
    take(version);
    assert.equal(entry().version, version);
    assert.equal(Object.hasOwn(entry(), 'dev_until_beta'), false);
    assert.equal(packed().status, 0);
  }
  take('0.1.1-dev.1');
  assert.equal(packed().status, 1);
});

test('fetch --version takes another version for update to write', async (t) => {
  const p = place(t);
  build(p.out, 'zwsm', three('zwsm'), { version: VERSION });
  assert.equal(p.run('update', 'zwsm', 'homesm/zwsm').status, 0);
  const newer = { ...three('zwsm'), 'zwsm.armv7': 'zwsm for ARM 32-bit', SOURCE: source(OTHER, '1.5.0') };
  // The files of zwsm on its own, in the same release, are no programs of a package.
  const alone = { 'zwsm-1.5.0-beta.2-x86_64-linux-musl.tar.zst': 'zwsm alone', 'zwsm-1.5.0-beta.2-x86_64-windows.exe': 'zwsm alone on Windows' };
  const beta = await github(t, p, published({ ...three('zwsm'), ...alone, SOURCE: source(OTHER, '1.5.0-beta.2') }), { tag: 'v1.5.0-beta.2' });
  const taken = await beta.run('--version', '1.5.0-beta.2', 'zwsm');
  assert.equal(taken.status, 0, taken.text);
  assert.deepEqual(readdirSync(join(p.out, 'zwsm')).sort(), [...Object.keys(three('zwsm')), 'SHA256SUMS', 'SOURCE'].sort());
  const g = await github(t, p, published(newer), { tag: 'v1.5.0' });
  const r = await g.run('--version', '1.5.0', '--commit', OTHER, 'zwsm');
  assert.equal(r.status, 0, r.text);
  const update = p.run('update', 'zwsm');
  assert.equal(update.status, 0, update.text);
  const entry = JSON.parse(readFileSync(p.lock, 'utf8')).subsystems.zwsm;
  assert.deepEqual([entry.version, entry.commit], ['1.5.0', OTHER]);
  assert.equal(entry.programs['zwsm.armv7'].sha256, sum('zwsm for ARM 32-bit'));

  const refused = async (files, message) => {
    const bad = await (await github(t, p, files, { tag: 'v1.5.0' })).run('--version', '1.5.0', '--commit', OTHER, 'zwsm');
    assert.equal(bad.status, 1, bad.text);
    assert.match(bad.text, message);
    assert.equal(p.run('check').status, 0);
  };
  await refused({ ...published(newer), 'zwsm.exe': 'changed after the sums' }, /zwsm\.exe of zwsm .* is not the file its SHA512SUMS names/);
  await refused({ ...published(newer), SOURCE: `${source(OTHER, '1.5.0')}more\n` }, /SOURCE of zwsm .* is not the file its SHA512SUMS names/);
  await refused(published({ ...newer, 'mtsm.exe': 'a stranger' }), /holds mtsm\.exe, which is not a program of zwsm/);
  await refused(published({ ...newer, 'zwsm-1.4.0-x86_64-windows.exe': 'of another version' }), /holds zwsm-1\.4\.0-x86_64-windows\.exe, which is not a program of zwsm/);
  await refused(published(three('zwsm')), /has no SOURCE/);
  await refused(published({ ...newer, SOURCE: source(COMMIT, '1.5.0') }), /was built from ea2627f[0-9a-f]+, not from aa8fd17/);
  await refused({ ...published(newer), SHA512SUMS: `${sum512('x')}  ../../escape\n` }, /not a sum and a plain file name/);
  await refused(newer, /SHA512SUMS is not there/);
});

test('fetch refuses a call it cannot read', (t) => {
  const p = place(t);
  for (const args of [
    ['fetch', '--commit', SHORT, 'zwsm'],
    ['fetch', '--commit', COMMIT],
    ['fetch', '--commit', COMMIT, 'zwsm'],
    ['fetch', '--version', 'v1.4.0', 'zwsm'],
    ['fetch', '--version', '1.4.0'],
    ['check', '--version', '1.4.0'],
    ['fetch', '--from', 'file:///etc'],
    ['fetch', '--allow-absent'],
    ['check', '--commit', COMMIT],
    ['fetch', '../zwsm'],
  ]) {
    const r = p.run(...args);
    assert.equal(r.status, 2, r.text);
    assert.match(r.text, /Usage:/);
  }
});
