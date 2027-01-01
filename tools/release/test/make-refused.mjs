#!/usr/bin/env node
// Makes the refused cases of contracts/examples/updates/refused/ from the
// contract's example of a channel file, dev.channel.json, each changed in one
// thing:
//
//   node tools/release/test/make-refused.mjs
//
// Each case is a file <name>.file, and a line of cases.tsv:
//
//   <file>  <channel>  <word>
//
// <channel> is the channel asked for, <word> the word a reader refuses the
// file with (docs/contracts/update-files.md, "What a reader checks"). The
// reader takes files from where a home does, HomeSM's own releases. The
// crate's tests (crates/homesm-lists) and the release tool's tests both read
// this folder, so that the home and the tool cannot drift apart. Run it again
// when the example changes.
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const examples = join(dirname(fileURLToPath(import.meta.url)), '..', '..', '..', 'contracts', 'examples', 'updates');
const out = join(examples, 'refused');
const good = readFileSync(join(examples, 'dev.channel.json'), 'utf8');
const release = readFileSync(join(examples, '0.1.0.release.json'), 'utf8');
const FROM = 'https://github.com/homesm/homesm/releases/download/';
const FILE = 'v0.1.0/homesm-0.1.0-linux-x86_64.tar.gz';

const cases = [];
const add = (name, content, word, channel = 'dev') => cases.push({ name, content: Buffer.from(content), channel, word });
/** The first occurrence of `from` in the example replaced. */
const goodWith = (from, to) => {
  if (!good.includes(from)) throw new Error(`the example holds no ${from}`);
  return good.replace(from, () => to);
};
/** The example with a change made to the document. */
const changed = (change) => {
  const document = JSON.parse(good);
  change(document);
  return `${JSON.stringify(document, null, 2)}\n`;
};

// The file: one JSON object, in UTF-8, no member twice, within its size.
add('member-twice-version', goodWith('"version": "0.1.0",', '"version": "0.1.0",\n  "version": "9.9.9",'), 'malformed');
add('member-twice-files', goodWith('"files": [', '"files": [],\n  "files": ['), 'malformed');
add('member-twice-url', goodWith('"url": "', `"url": "${FROM}${FILE}",\n      "url": "`), 'malformed');
add('member-twice-unknown', goodWith('{\n  "kind"', '{\n  "later": 1,\n  "later": 1,\n  "kind"'), 'malformed');
add('member-twice-escaped-name', goodWith('"build": "5728ccb",', '"build": "5728ccb",\n  "buil\\u0064": "5728ccb",'), 'malformed');
add('trailing-bytes', `${good}x`, 'malformed');
add('second-object', `${good}{}`, 'malformed');
add('byte-order-mark', Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), Buffer.from(good)]), 'malformed');
add('a-list', `[${good}]`, 'malformed');
add('nothing', '', 'malformed');
{
  const bytes = Buffer.from(goodWith('{\n  "kind"', '{\n  "later": "AB",\n  "kind"'));
  const at = bytes.indexOf('"AB"');
  bytes[at + 1] = 0xff;
  bytes[at + 2] = 0xfe;
  add('not-utf-8', bytes, 'malformed');
}
add('too-large', `${good.trimEnd().slice(0, -1)}${' '.repeat(128 * 1024)}}\n`, 'too_large');

// Whose document it is.
add('a-release-document', release, 'kind');
add('another-kind', goodWith('"kind": "channel"', '"kind": "catalogue"'), 'kind');
add('no-kind', goodWith('"kind": "channel",', ''), 'kind');
add('kind-as-a-number', goodWith('"kind": "channel"', '"kind": 1'), 'kind');
add('another-channel', good, 'channel', 'stable');
add('no-channel', goodWith('"channel": "dev",', ''), 'channel');
add('a-channel-nobody-has', goodWith('"channel": "dev"', '"channel": "nightly"'), 'channel');

// The document's fields and limits.
add('version-of-two-numbers', goodWith('"version": "0.1.0"', '"version": "0.1"'), 'document');
add('build-that-is-no-commit', goodWith('"build": "5728ccb"', '"build": "not-hex"'), 'document');
add('no-made', goodWith('"made": 1794560400,', ''), 'document');
add('made-after-released', goodWith('"made": 1794560400', '"made": 1794560401'), 'document');
add('released-after-issued', goodWith('"released": 1794560400', '"released": 1794560401'), 'document');
add('made-with-a-fraction', goodWith('"made": 1794560400', '"made": 1794560400.0'), 'document');
add('made-as-text', goodWith('"made": 1794560400', '"made": "1794560400"'), 'document');
add('notes-over-http', goodWith('"notes": "https://', '"notes": "http://'), 'document');
add('changes-of-nothing', changed((d) => (d.changes = '')), 'document');
add('changes-over-4000-characters', changed((d) => (d.changes = 'x'.repeat(4001))), 'document');
add('no-files', changed((d) => (d.files = [])), 'document');
add('seventeen-files', changed((d) => (d.files = Array.from({ length: 17 }, (_, i) => ({ ...d.files[0], platform: `test${i}-linux-musl` })))), 'document');
add('a-platform-twice', goodWith('"platform": "aarch64-linux-musl"', '"platform": "x86_64-linux-musl"'), 'document');
add('size-of-nothing', changed((d) => (d.files[0].size = 0)), 'document');
add('size-over-1-gib', changed((d) => (d.files[0].size = 1024 ** 3 + 1)), 'document');
add('sha512-in-capitals', changed((d) => (d.files[0].sha512 = d.files[0].sha512.toUpperCase())), 'document');
add('sha256-in-its-place', changed((d) => (d.files[0].sha512 = d.files[0].sha512.slice(0, 64))), 'document');
add('no-sha512', changed((d) => delete d.files[0].sha512), 'document');

// Where the files come from. One entry elsewhere, also of another platform than the reader's,
// refuses the whole document.
const url = (value) => changed((d) => (d.files.find((f) => f.platform === 'x86_64-linux-musl').url = value));
add('address-over-http', url(`http://github.com/homesm/homesm/releases/download/${FILE}`), 'document');
add('address-with-a-backslash', url(`${FROM}..\\..\\..\\..\\x\\y\\releases\\download\\${FILE}`), 'document');
add('address-over-500-characters', url(`${FROM}v0.1.0/${'x'.repeat(500)}`), 'document');
add('address-of-another-repository', url(`https://github.com/homesm/another/releases/download/${FILE}`), 'address');
add('address-of-a-repository-with-a-similar-name', url(`https://github.com/homesm/homesm-x/releases/download/${FILE}`), 'address');
add('address-of-an-account-with-a-similar-name', url(`https://github.com/homesm-x/homesm/releases/download/${FILE}`), 'address');
add('address-of-another-account', url(`https://github.com/another/homesm/releases/download/${FILE}`), 'address');
add('address-in-the-repository-but-no-release', url(`https://github.com/homesm/homesm/raw/main/${FILE}`), 'address');
add('address-of-another-host', url(`https://downloads.example.org/homesm/homesm/releases/download/${FILE}`), 'address');
add('address-of-a-host-that-begins-the-same', url(`https://github.com.example.org/homesm/homesm/releases/download/${FILE}`), 'address');
add('address-on-another-port', url(`https://github.com:8443/homesm/homesm/releases/download/${FILE}`), 'address');
add('address-in-capitals', url(`https://GitHub.com/homesm/homesm/releases/download/${FILE}`), 'address');
add('address-with-a-user', url(`https://github.com@downloads.example.org/homesm/homesm/releases/download/${FILE}`), 'address');
add('address-with-a-user-that-holds-the-path', url(`https://github.com%2Fhomesm%2Fhomesm%2Freleases%2Fdownload%2F@downloads.example.org/${FILE}`), 'address');
add('address-that-steps-up', url(`${FROM}../../../../another/homesm/releases/download/${FILE}`), 'address');
add('address-that-steps-up-at-its-end', url(`${FROM}v0.1.0/..`), 'address');
add('address-that-steps-up-escaped', url(`${FROM}%2e%2E/%2e./.%2e/%2e%2e/another/homesm/releases/download/${FILE}`), 'address');
add('address-with-an-escaped-slash', url(`${FROM}..%2F..%2F..%2F..%2Fanother/homesm/releases/download/${FILE}`), 'address');
add('address-with-an-escaped-backslash', url(`${FROM}..%5C..%5Canother/${FILE}`), 'address');
add('address-with-a-part-of-one-dot', url(`${FROM}./${FILE}`), 'address');
add('address-with-an-empty-part', url(`${FROM}/${FILE}`), 'address');
add('address-with-a-query', url(`${FROM}${FILE}?from=elsewhere`), 'address');
add('address-with-a-fragment', url(`${FROM}${FILE}#elsewhere`), 'address');
add('address-of-the-folder-itself', url(FROM), 'address');
add('address-of-another-platform-s-file', changed((d) => (d.files[2].url = `https://downloads.example.org/${FILE}`)), 'address');

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
const lines = ['# file\tchannel\tword'];
for (const c of cases) {
  writeFileSync(join(out, `${c.name}.file`), c.content);
  lines.push([`${c.name}.file`, c.channel, c.word].join('\t'));
}
writeFileSync(join(out, 'cases.tsv'), `${lines.join('\n')}\n`);
console.log(`${cases.length} refused cases in ${out}`);
