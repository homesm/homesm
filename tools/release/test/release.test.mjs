// Tests of the release tools: what they refuse exactly as a home does (the contract's refused
// cases and the rule of where files may lie), what they write, promotion, and the command
// lines. node --test "tools/release/test/*.test.mjs". Everything is written in a temporary folder.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  Fail, HOMESM, LIMITS, checkChannel, checkDocument, checkNotOlder, checkRelease, compareVersions, fileText, liesBelow, platformOf, read, sourcesOf,
} from '../lib.mjs';
import { promote } from '../promote.mjs';
import { describeRelease } from '../release.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const tools = join(here, '..');
const examples = join(here, '..', '..', '..', 'contracts', 'examples', 'updates');
const work = mkdtempSync(join(tmpdir(), 'homesm-release-test-'));
after(() => rmSync(work, { recursive: true, force: true }));

const NOW = 1794560400; // 2026-11-13 09:00 UTC
const DAY = 86400;
const refused = (code) => (e) => e instanceof Fail && e.code === code;
let folders = 0;
const folder = () => {
  const dir = join(work, `d${++folders}`);
  mkdirSync(dir);
  return dir;
};
function distFolder() {
  const dir = folder();
  for (const [name, text] of [
    ['install.sh', '#!/bin/sh\n'],
    ['homesm-0.1.0-linux-aarch64.tar.gz', 'arm'],
    ['homesm-0.1.0-linux-riscv64.tar.gz', 'risc-v'],
    ['homesm-0.1.0-linux-x86_64.tar.gz', 'x86-64'],
    ['homesm-0.1.0-windows-x86_64.zip', 'windows'],
    ['homesm_0.1.0-1_riscv64.ipk', 'hub'],
  ])
    writeFileSync(join(dir, name), text);
  return dir;
}
const RELEASE = {
  version: '0.1.0',
  build: '5728ccb',
  baseUrl: 'https://github.com/homesm/homesm/releases/download/v0.1.0/',
  notes: 'https://github.com/homesm/homesm/releases/tag/v0.1.0',
};
const node = (script, args) => spawnSync(process.execPath, [join(tools, script), ...args], { encoding: 'utf8' });
const example = (name) => JSON.parse(readFileSync(join(examples, name), 'utf8'));
const channelExample = () => example('dev.channel.json');
const releaseExample = () => example('0.1.0.release.json');
const bytesOf = (document) => Buffer.from(JSON.stringify(document));
const DEV = { kind: 'channel', channel: 'dev' };

// ---- Reading as a home reads -------------------------------------------------

test('every refused case of the contract is refused with its word, by the library and by verify.mjs', () => {
  const dir = join(examples, 'refused');
  const lines = readFileSync(join(dir, 'cases.tsv'), 'utf8').split('\n').filter((l) => l && !l.startsWith('#'));
  assert.ok(lines.length >= 60, String(lines.length));
  const files = readdirSync(dir).filter((n) => n.endsWith('.file'));
  assert.equal(files.length, lines.length, 'every file has its line, every line its file');
  for (const line of lines) {
    const [file, channel, word] = line.split('\t');
    assert.throws(() => read(readFileSync(join(dir, file)), { kind: 'channel', channel }), refused(word), file);
  }
  // The command line, for one of each word: one line with the word, exit code 1.
  const seen = new Set();
  for (const line of lines) {
    const [file, channel, word] = line.split('\t');
    if (seen.has(word)) continue;
    seen.add(word);
    const r = node('verify.mjs', ['--file', join(dir, file), '--channel', channel]);
    assert.equal(r.status, 1, file);
    assert.match(r.stderr, new RegExp(`^refused \\(${word}\\): [^\\n]*\\n$`), file);
  }
  assert.deepEqual([...seen].sort(), ['address', 'channel', 'document', 'kind', 'malformed', 'too_large']);
});

test("the contract's examples are read and written again as they are", () => {
  for (const name of ['dev.channel.json', 'stable.channel.json', '0.1.0.release.json']) {
    const document = example(name);
    checkDocument(document);
    checkDocument(document, { reading: true });
    assert.deepEqual(read(readFileSync(join(examples, name))), document, name);
    assert.deepEqual(read(Buffer.from(fileText(document))), document, name);
  }
});

test('a release is taken from HomeSM\'s repository alone, or from the place that is named', () => {
  const [ours] = HOMESM.files;
  const at = (url) => ({ ...channelExample(), files: [{ ...channelExample().files[0], url }] });
  assert.ok(read(bytesOf(at(`${ours}v1.0.0/homesm-1.0.0-linux-x86_64.tar.gz`)), DEV));
  for (const url of [
    'https://github.com/homesm/another/releases/download/v1.0.0/x',
    'https://github.com/homesm-x/homesm/releases/download/v1.0.0/x',
    'https://github.com/homesm/homesm/raw/main/x',
    'https://downloads.example.org/homesm/homesm/releases/download/v1.0.0/x',
    'https://github.com@downloads.example.org/homesm/homesm/releases/download/x',
    `${ours}../../../../x/y`,
    `${ours}%2e%2E/x`,
    `${ours}v1.0.0/x?y`,
    ours,
  ])
    for (const act of [() => read(bytesOf(at(url)), DEV), () => fileText(at(url))]) assert.throws(act, refused('address'), url);
  assert.throws(() => read(bytesOf(at(ours.replace('https:', 'http:'))), DEV), refused('document'));

  // A server's channel files and files lie on its own site; HomeSM's repository is not that place.
  const from = sourcesOf('https://servers.example.org/');
  const there = at('https://servers.example.org/servers/relay/1.0.0-abc/relay-x86_64-linux-musl');
  assert.ok(read(bytesOf(there), { ...DEV, from }));
  assert.throws(() => read(bytesOf(there), DEV), refused('address'));
  assert.throws(() => read(bytesOf(channelExample()), { ...DEV, from }), refused('address'));
  assert.ok(!liesBelow('https://servers.example.org.example.net/x', from.files));
  for (const bad of ['http://servers.example.org', 'servers.example.org', 'https://servers.example.org/?x', ''])
    assert.throws(() => sourcesOf(bad), refused('malformed'), bad);
});

test('a reader passes over a field it does not know; a writer writes none', () => {
  const more = { ...channelExample(), added_later: [1, 2.5] };
  more.files = more.files.map((f) => ({ ...f, mirror: 'https://mirror.example.org/x' }));
  assert.throws(() => fileText(more), refused('document'));
  assert.deepEqual(read(bytesOf(more), DEV).added_later, [1, 2.5]);
  // A document whose meaning changes takes a new kind, which an older reader refuses.
  const later = bytesOf({ ...channelExample(), kind: 'channel-2' });
  assert.throws(() => read(later, DEV), refused('kind'));
  assert.throws(() => read(later), refused('kind'));
});

test('the order of the checks: the kind and the channel come before the document, the document before the addresses', () => {
  const bad = { ...channelExample(), build: 'not-hex', files: [{ ...channelExample().files[0], url: 'https://downloads.example.org/x' }] };
  assert.throws(() => read(bytesOf(bad), { kind: 'release' }), refused('kind'));
  assert.throws(() => read(bytesOf(bad), { kind: 'channel', channel: 'beta' }), refused('channel'));
  assert.throws(() => read(bytesOf(bad), DEV), refused('document'));
  assert.throws(() => read(bytesOf({ ...bad, build: '5728ccb' }), DEV), refused('address'));
  // Without its files: refused, never a fault of the tool.
  const { files: _, ...noFiles } = channelExample();
  assert.throws(() => read(bytesOf(noFiles), DEV), refused('document'));
});

test('each kind has its own size, also when no kind is named', () => {
  const padded = (document, size) => Buffer.from(JSON.stringify(document).padEnd(size, ' '));
  assert.ok(read(padded(channelExample(), LIMITS.channelBytes)));
  assert.throws(() => read(padded(channelExample(), LIMITS.channelBytes + 1)), refused('too_large'));
  assert.ok(read(padded(releaseExample(), LIMITS.releaseBytes)));
  assert.throws(() => read(padded(releaseExample(), LIMITS.releaseBytes + 1)), refused('too_large'));
});

test('the marketplace catalogue is no update file: the tool writes none and reads none', () => {
  const catalogue = { kind: 'catalogue', issued: NOW - DAY, items: [], withdrawn: [] };
  assert.throws(() => fileText(catalogue), refused('document'));
  assert.throws(() => read(bytesOf(catalogue)), refused('kind'));
  const path = join(folder(), 'catalogue.json');
  writeFileSync(path, bytesOf(catalogue));
  const r = node('verify.mjs', ['--file', path, '--kind', 'catalogue']);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /--kind is one of channel, release/);
});

// ---- Writing ------------------------------------------------------------------

test('a document that is not one of its kind is not written', () => {
  const doc = channelExample();
  const bad = [
    { ...doc, kind: 'licence' },
    { ...doc, channel: 'nightly' },
    { ...doc, version: '1.0' },
    { ...doc, version: '1.0.1234567890' },
    { ...doc, build: 'main' },
    { ...doc, made: undefined },
    { ...doc, issued: undefined },
    { ...doc, issued: doc.issued + 0.5 },
    { ...doc, made: doc.released + 1 },
    { ...doc, released: doc.issued + 1 },
    { ...doc, notes: 'http://github.com/homesm/homesm/releases/tag/v0.1.0' },
    { ...doc, notes: 'https://github.com/nötes' },
    { ...doc, files: [] },
    { ...doc, files: [doc.files[0], doc.files[0]] },
    { ...doc, files: [{ ...doc.files[0], sha512: 'ABC' }] },
    { ...doc, files: [{ ...doc.files[0], sha512: 'a'.repeat(64) }] },
    { ...doc, files: [{ ...doc.files[0], sha256: 'a'.repeat(64) }] },
    { ...doc, files: [{ ...doc.files[0], size: 0 }] },
    { ...doc, files: [{ ...doc.files[0], url: 'ftp://x/y' }] },
    { ...doc, changes: '' },
    { ...doc, changes: ['- A point.'] },
    { ...doc, changes: 'x'.repeat(LIMITS.changesCharacters + 1) },
    { ...doc, extra: true },
  ];
  for (const d of bad) assert.throws(() => fileText(d, { now: NOW }), refused('document'), JSON.stringify(d).slice(0, 80));
  assert.ok(fileText(releaseExample(), { now: NOW }));
  // Characters are counted, not the units a computer keeps them in.
  const changes = '\u{1F4A1}'.repeat(LIMITS.changesCharacters);
  assert.equal(read(Buffer.from(fileText({ ...doc, changes })), DEV).changes, changes);
  const { changes: _, ...without } = doc;
  assert.ok(fileText(without));
});

test('a document is not issued later than it is written', () => {
  const doc = channelExample();
  const later = { ...doc, released: NOW + 365 * DAY, issued: NOW + 365 * DAY };
  assert.ok(checkChannel(later));
  assert.throws(() => fileText(later, { now: NOW }), refused('document'));
  assert.throws(() => fileText(doc, { now: doc.issued - 1 }), refused('document'));
});

test('verify.mjs says what a file holds, or prints it', () => {
  const file = join(examples, 'dev.channel.json');
  let r = node('verify.mjs', ['--file', file, '--channel', 'dev']);
  assert.equal(r.status, 0, r.stderr);
  assert.match(r.stdout, /^OK channel dev: 0\.1\.0 build 5728ccb, \d+ file\(s\)\n$/);
  r = node('verify.mjs', ['--file', file, '--print']);
  assert.deepEqual(JSON.parse(r.stdout), channelExample());
  r = node('verify.mjs', ['--file', join(examples, '0.1.0.release.json')]);
  assert.match(r.stdout, /^OK release 0\.1\.0 build 5728ccb, \d+ file\(s\)\n$/);
  r = node('verify.mjs', ['--file', file, '--place', 'https://servers.example.org']);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(address\)/);
  r = node('verify.mjs', []);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /--file is needed/);
});

// ---- release.mjs and promote.mjs -----------------------------------------------

test('a release from a folder of built files: SHA512SUMS, the release document, the dev channel', () => {
  const dist = distFolder();
  const { sums, release, channel } = describeRelease({ folder: dist, ...RELEASE, now: NOW });
  const names = readdirSync(dist).sort();
  assert.deepEqual(sums.split('\n').filter(Boolean).map((line) => line.split('  ')[1]), names);
  assert.match(sums, /\n[0-9a-f]{128} {2}install\.sh\n$/);
  checkRelease(release);
  checkChannel(channel);
  assert.deepEqual(release.files.map((f) => f.name), names);
  assert.equal(release.files.find((f) => f.name === 'install.sh').platform, undefined);
  assert.equal(release.files[0].url, `${RELEASE.baseUrl}homesm-0.1.0-linux-aarch64.tar.gz`);
  assert.equal(release.files[0].size, 3);
  // One entry for each platform, and only for files a platform installs. The RISC-V archive is
  // the one an SMHUB installs too; the SMHUB package brings the first install only.
  assert.deepEqual(channel.files.map((f) => f.platform), ['aarch64-linux-musl', 'riscv64-linux-musl', 'x86_64-linux-musl', 'x86_64-windows']);
  assert.equal(channel.files.find((f) => f.platform === 'riscv64-linux-musl').url, `${RELEASE.baseUrl}homesm-0.1.0-linux-riscv64.tar.gz`);
  assert.equal(release.files.find((f) => f.name === 'homesm_0.1.0-1_riscv64.ipk').platform, undefined);
  assert.equal(channel.channel, 'dev');
  assert.deepEqual([channel.made, channel.released, channel.issued], [NOW, NOW, NOW]);
  assert.equal(release.made, channel.made, 'the channel document carries the release document\'s time');
  for (const f of channel.files) {
    const built = release.files.find((r) => r.platform === f.platform);
    assert.deepEqual([f.url, f.sha512, f.size], [built.url, built.sha512, built.size]);
  }
  // The checksums are the files' own.
  for (const f of release.files) assert.equal(f.sha512, createHash('sha512').update(readFileSync(join(dist, f.name))).digest('hex'));
  if (process.platform !== 'win32') {
    writeFileSync(join(dist, 'SHA512SUMS'), sums);
    execFileSync('sha512sum', ['-c', 'SHA512SUMS'], { cwd: dist, stdio: 'pipe' });
  }
});

test('every package of a release has its platform by its name, and no other file has one', () => {
  const names = {
    'homesm-1.0.0-dev.1-linux-armv7.tar.gz': 'armv7-linux-musl',
    'homesm-1.0.0-macos-aarch64.tar.gz': 'aarch64-macos',
    'homesm-1.0.0-macos-x86_64.tar.gz': 'x86_64-macos',
    'homesm-1.0.0-android-aarch64.tar.gz': 'aarch64-android',
    'homesm-1.0.0-android-armv7.tar.gz': 'armv7-android',
    'homesm-server-1.0.0-beta.1-android.apk': 'android-app',
    'homesm-server-1.0.0-android-unsigned.apk': undefined,
    SHA512SUMS: undefined,
  };
  for (const [name, platform] of Object.entries(names)) assert.equal(platformOf(name), platform, name);
});

test('a release is refused when the folder has nothing to install, or two files for one platform', () => {
  const empty = folder();
  assert.throws(() => describeRelease({ folder: empty, ...RELEASE, now: NOW }), refused('document'));
  writeFileSync(join(empty, 'README.txt'), 'x');
  assert.throws(() => describeRelease({ folder: empty, ...RELEASE, now: NOW }), refused('document'));
  const twice = distFolder();
  writeFileSync(join(twice, 'homesm-0.1.1-linux-x86_64.tar.gz'), 'another');
  const { channel } = describeRelease({ folder: twice, ...RELEASE, now: NOW });
  assert.throws(() => checkChannel(channel), refused('document'));
});

test('the command line: release, then promote dev to beta to stable; the same files all the way', () => {
  const dist = distFolder();
  const made = ['--files', dist, '--version', '0.1.0', '--build', '5728ccb', '--notes', RELEASE.notes, '--now', String(NOW)];
  // Files that no home would take: nothing is written, not even the checksums.
  let r = node('release.mjs', [...made, '--base-url', 'https://downloads.example.org/v0.1.0/']);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(address\)/);
  assert.ok(!existsSync(join(dist, 'SHA512SUMS')) && !existsSync(join(dist, 'dev.json')));
  r = node('release.mjs', [...made, '--base-url', RELEASE.baseUrl]);
  assert.equal(r.status, 0, r.stderr);
  for (const name of ['SHA512SUMS', 'release.json', 'dev.json']) assert.ok(existsSync(join(dist, name)), name);
  assert.ok(!existsSync(join(dist, 'SHA256SUMS')));
  const dev = read(readFileSync(join(dist, 'dev.json')), DEV);
  const release = read(readFileSync(join(dist, 'release.json')), { kind: 'release' });
  assert.equal(release.files.length, 6, 'the tool lists the built files, not its own');

  const io = ['--release', join(dist, 'release.json'), '--files', dist];
  const step = (from, to, out, now, ...more) => node('promote.mjs', ['--from', join(dist, from), '--to', to, '--out', join(dist, out), '--now', String(now), ...io, ...more]);
  // The tool is told what the channel offers now, or that it offers nothing yet.
  r = step('dev.json', 'beta', 'beta.json', NOW + DAY);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(malformed\): say what beta offers now/);
  assert.ok(!existsSync(join(dist, 'beta.json')));
  r = step('dev.json', 'beta', 'beta.json', NOW + DAY, '--first');
  assert.equal(r.status, 0, r.stderr);
  r = step('beta.json', 'stable', 'stable.json', NOW + 8 * DAY, '--first');
  assert.equal(r.status, 0, r.stderr);
  // --first where the channel's file is there to be read.
  r = step('dev.json', 'beta', 'beta.json', NOW + 2 * DAY, '--first');
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(malformed\): --first/);
  const beta = read(readFileSync(join(dist, 'beta.json')), { kind: 'channel', channel: 'beta' });
  const stable = read(readFileSync(join(dist, 'stable.json')), { kind: 'channel', channel: 'stable' });
  for (const doc of [beta, stable]) {
    assert.deepEqual(doc.files, dev.files, 'promotion points at the same files');
    assert.deepEqual([doc.version, doc.build, doc.notes], [dev.version, dev.build, dev.notes]);
  }
  assert.deepEqual([beta.released, stable.released], [NOW + DAY, NOW + 8 * DAY]);
  assert.deepEqual([beta.issued, stable.issued], [NOW + DAY, NOW + 8 * DAY]);
  assert.deepEqual([dev.made, beta.made, stable.made], [NOW, NOW, NOW], 'the build\'s own time, the same on every channel');

  // A stable release needs no beta before it.
  r = step('dev.json', 'stable', 'straight.json', NOW + 8 * DAY, '--first');
  assert.equal(r.status, 0, r.stderr);
  assert.deepEqual(read(readFileSync(join(dist, 'straight.json'))), stable);

  // A step a release does not take: back, or to the channel it is on.
  for (const [from, to] of [['stable.json', 'beta'], ['stable.json', 'stable'], ['dev.json', 'dev']]) {
    r = step(from, to, 'x.json', NOW + 9 * DAY, '--first');
    assert.equal(r.status, 1, `${from} to ${to}`);
    assert.match(r.stderr, /^refused \(channel\)/);
  }
  assert.ok(!existsSync(join(dist, 'x.json')));

  // A file changed after the release: promotion refuses.
  writeFileSync(join(dist, 'homesm-0.1.0-linux-x86_64.tar.gz'), 'rebuilt');
  r = step('dev.json', 'beta', 'beta2.json', NOW + DAY, '--current', join(dist, 'beta.json'));
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(checksum\).*homesm-0\.1\.0-linux-x86_64\.tar\.gz/);
  assert.ok(!existsSync(join(dist, 'beta2.json')));

  // An input that names a file of another repository.
  writeFileSync(join(dist, 'elsewhere.json'), readFileSync(join(dist, 'dev.json'), 'utf8').replaceAll('homesm/homesm/releases', 'homesm-x/homesm/releases'));
  r = step('elsewhere.json', 'beta', 'beta3.json', NOW + DAY, '--first');
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(address\)/);
});

test('the command line for a site of its own: files below the place that is named, through every step', () => {
  const dist = folder();
  writeFileSync(join(dist, 'homesm-0.1.0-linux-x86_64.tar.gz'), 'the archive');
  const place = ['--place', 'https://servers.example.org'];
  const made = ['--files', dist, '--version', '0.1.0', '--build', '5728ccb', '--notes', RELEASE.notes, '--now', String(NOW), '--base-url', 'https://servers.example.org/releases/0.1.0'];
  let r = node('release.mjs', made);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(address\)/);
  r = node('release.mjs', [...made, ...place]);
  assert.equal(r.status, 0, r.stderr);
  const io = ['--from', join(dist, 'dev.json'), '--to', 'beta', '--release', join(dist, 'release.json'), '--out', join(dist, 'beta.json'), '--first', '--now', String(NOW)];
  assert.match(node('promote.mjs', io).stderr, /^refused \(address\)/);
  r = node('promote.mjs', [...io, ...place]);
  assert.equal(r.status, 0, r.stderr);
  const beta = read(readFileSync(join(dist, 'beta.json')), { kind: 'channel', channel: 'beta', from: sourcesOf('https://servers.example.org') });
  assert.deepEqual(beta.files.map((f) => f.platform), ['x86_64-linux-musl']);
});

test('an earlier build is never put on a channel over a later one of the same version', () => {
  // Two builds of one version: A is made on day 0, B on day 3.
  const release = (build, now) => {
    const dist = distFolder();
    writeFileSync(join(dist, 'homesm-0.1.0-linux-x86_64.tar.gz'), `x86-64 of ${build}`);
    const r = node('release.mjs', ['--files', dist, '--version', '0.1.0', '--build', build, '--base-url', RELEASE.baseUrl, '--notes', RELEASE.notes, '--now', String(now)]);
    assert.equal(r.status, 0, r.stderr);
    return dist;
  };
  const a = release('aaaaaaa', NOW);
  const b = release('bbbbbbb', NOW + 3 * DAY);
  const beta = join(folder(), 'beta.json');
  const toBeta = (dist, now, ...more) =>
    node('promote.mjs', ['--from', join(dist, 'dev.json'), '--to', 'beta', '--out', beta, '--release', join(dist, 'release.json'), '--now', String(now), ...more]);
  // B reaches beta first.
  let r = toBeta(b, NOW + 4 * DAY, '--first');
  assert.equal(r.status, 0, r.stderr);
  // A afterwards: every beta home with B would see A, the earlier build, as the newer one.
  r = toBeta(a, NOW + 5 * DAY);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(older\): beta offers build bbbbbbb of 0\.1\.0/);
  const offered = read(readFileSync(beta), { kind: 'channel', channel: 'beta' });
  assert.deepEqual([offered.build, offered.made, offered.released], ['bbbbbbb', NOW + 3 * DAY, NOW + 4 * DAY], 'beta still offers B');
  // The other order is the order of things: A on beta, then B over it.
  rmSync(beta);
  assert.equal(toBeta(a, NOW + 4 * DAY, '--first').status, 0);
  r = toBeta(b, NOW + 5 * DAY);
  assert.equal(r.status, 0, r.stderr);
  // The document of another channel is not what beta offers.
  r = toBeta(b, NOW + 6 * DAY, '--current', join(a, 'dev.json'));
  assert.equal(r.status, 1);
  assert.match(r.stderr, /^refused \(channel\)/);

  // The rule itself: a lower version never, the same build always, a build made later only.
  const current = { channel: 'beta', version: '0.2.0', build: 'ccccccc', made: NOW };
  assert.throws(() => checkNotOlder({ version: '0.1.9', build: 'ddddddd', made: NOW + DAY }, current), refused('older'));
  assert.throws(() => checkNotOlder({ version: '0.2.0-rc.1', build: 'ddddddd', made: NOW + DAY }, current), refused('older'));
  assert.throws(() => checkNotOlder({ version: '0.2.0', build: 'ddddddd', made: NOW }, current), refused('older'));
  assert.throws(() => checkNotOlder({ version: '0.2.0', build: 'ddddddd', made: NOW - 1 }, current), refused('older'));
  checkNotOlder({ version: '0.2.0', build: 'ddddddd', made: NOW + 1 }, current);
  checkNotOlder({ version: '0.2.0', build: 'ccccccc0123', made: NOW }, current);
  checkNotOlder({ version: '0.2.1', build: 'ddddddd', made: NOW - DAY }, current);
});

test('versions are ordered as the home orders them', () => {
  const ascending = [
    '0.1.0', '0.1.1', '0.2.0', '0.10.0', '1.0.0-alpha', '1.0.0-alpha.1', '1.0.0-alpha.beta', '1.0.0-beta', '1.0.0-beta.2', '1.0.0-beta.11',
    '1.0.0-rc.1', '1.0.0', '1.0.1', '2.0.0', '10.0.0',
  ];
  ascending.forEach((a, i) => ascending.forEach((b, j) => assert.equal(compareVersions(a, b), Math.sign(i - j), `${a} and ${b}`)));
  assert.equal(compareVersions('1.0.0-1', '1.0.0-01'), 0);
});

test('promotion refuses a channel document that names another file than the release document, and keeps what is new', () => {
  const dist = distFolder();
  const { release, channel } = describeRelease({ folder: dist, ...RELEASE, now: NOW });
  const changes = '- Lists open faster.';
  assert.deepEqual(promote({ from: { ...channel, changes }, release, to: 'stable', now: NOW + DAY }), { ...channel, changes, channel: 'stable', released: NOW + DAY, issued: NOW + DAY });
  assert.throws(() => promote({ from: { ...channel, made: channel.made - 1 }, release, to: 'beta', now: NOW }), refused('document'));
  const otherSum = { ...channel, files: channel.files.map((f, i) => (i === 0 ? { ...f, sha512: 'f'.repeat(128) } : f)) };
  assert.throws(() => promote({ from: otherSum, release, to: 'beta', now: NOW }), refused('checksum'));
  const otherSize = { ...channel, files: channel.files.map((f, i) => (i === 1 ? { ...f, size: f.size + 1 } : f)) };
  assert.throws(() => promote({ from: otherSize, release, to: 'beta', now: NOW }), refused('checksum'));
  const otherAddress = { ...channel, files: channel.files.map((f, i) => (i === 2 ? { ...f, url: 'https://elsewhere.example.org/file.zip' } : f)) };
  assert.throws(() => promote({ from: otherAddress, release, to: 'beta', now: NOW }), refused('document'));
  assert.throws(() => promote({ from: { ...channel, build: 'abcdef0' }, release, to: 'beta', now: NOW }), refused('document'));
  assert.throws(() => promote({ from: { ...channel, version: '0.2.0' }, release, to: 'beta', now: NOW }), refused('document'));
  const missing = { ...release, files: release.files.filter((f) => f.platform !== 'x86_64-windows') };
  assert.throws(() => promote({ from: channel, release: missing, to: 'beta', now: NOW }), refused('document'));
  // A file missing from the folder.
  rmSync(join(dist, 'homesm-0.1.0-linux-riscv64.tar.gz'));
  assert.throws(() => promote({ from: channel, release, to: 'beta', now: NOW, folder: dist }), refused('checksum'));
});
