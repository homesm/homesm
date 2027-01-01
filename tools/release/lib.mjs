// What the release tools share: the update files (the channel documents and the
// release documents), read as strictly as a home reads them, written only when they
// would be read. The formats are docs/contracts/update-files.md; the home's side of
// them is crates/homesm-lists. No npm packages: Node.js 24.

import { createHash } from 'node:crypto';
import { closeSync, openSync, readFileSync, readSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

export const CHANNELS = ['dev', 'beta', 'stable'];
export const KINDS = ['channel', 'release'];

/**
 * Where a home takes HomeSM's releases from: the files of its one repository's
 * releases. The home's own constant is RELEASES of
 * crates/homesm-core/src/update/mod.rs; a file that names anything else is
 * refused whole.
 */
export const HOMESM = { files: ['https://github.com/homesm/homesm/releases/download/'] };
/**
 * Where the files a tool writes or reads may lie: HomeSM's repository, or below
 * `place` when one is named (`--place`), which a home or a server reads its channel
 * files from instead.
 */
export function sourcesOf(place) {
  if (place === undefined) return HOMESM;
  const files = `${place.replace(/\/+$/, '')}/`;
  if (!isAddress(files) || /[?#]/.test(files)) fail('malformed', '--place is an https address');
  return { files: [files] };
}

/** Every limit of docs/contracts/update-files.md that a tool enforces. */
export const LIMITS = {
  channelBytes: 128 * 1024,
  releaseBytes: 256 * 1024,
  channelFiles: 16,
  releaseFiles: 64,
  fileBytes: 1024 * 1024 * 1024,
  changesCharacters: 4000,
};

// As the home's side reads them (crates/homesm-lists): each number has at most nine digits.
const VERSION = /^\d{1,9}\.\d{1,9}\.\d{1,9}(-[0-9A-Za-z.-]+)?$/;
// Visible ASCII without the quotation mark and the backslash.
const ADDRESS = /^https:\/\/[\x21\x23-\x5b\x5d-\x7e]+$/;
const BUILD = /^[0-9a-f]{7,40}$/;
const SHA512 = /^[0-9a-f]{128}$/;
const PLATFORM = /^[a-z0-9_]+(-[a-z0-9_]+){1,3}$/;
const NAME = /^[A-Za-z0-9_][A-Za-z0-9_.+-]{0,199}$/;

/** The file of each platform, by the names packaging/dist.sh gives them. riscv64-linux-musl is
 * the RISC-V Linux archive's, which an SMHUB installs too: the SMHUB package brings the first
 * install only and has no platform. android-app is the app HomeSM Server, which a person installs. */
const PLATFORMS = [
  [/^homesm-.+-linux-x86_64\.tar\.gz$/, 'x86_64-linux-musl'],
  [/^homesm-.+-linux-aarch64\.tar\.gz$/, 'aarch64-linux-musl'],
  [/^homesm-.+-linux-armv7\.tar\.gz$/, 'armv7-linux-musl'],
  [/^homesm-.+-linux-riscv64\.tar\.gz$/, 'riscv64-linux-musl'],
  [/^homesm-.+-windows-x86_64\.zip$/, 'x86_64-windows'],
  [/^homesm-.+-macos-aarch64\.tar\.gz$/, 'aarch64-macos'],
  [/^homesm-.+-macos-x86_64\.tar\.gz$/, 'x86_64-macos'],
  [/^homesm-.+-android-aarch64\.tar\.gz$/, 'aarch64-android'],
  [/^homesm-.+-android-armv7\.tar\.gz$/, 'armv7-android'],
  [/^homesm-server-.+-android\.apk$/, 'android-app'],
];
/** The platform that installs the file of this name; undefined for a file no home installs. */
export const platformOf = (name) => PLATFORMS.find(([pattern]) => pattern.test(name))?.[1];

/** A refusal with the code the home's side gives the same case (crates/homesm-lists). */
export class Fail extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}
const fail = (code, message) => {
  throw new Fail(code, message);
};

export const nowSeconds = () => Math.floor(Date.now() / 1000);
export const iso = (seconds) => new Date(seconds * 1000).toISOString().replace('.000Z', 'Z');
const isSeconds = (n) => Number.isSafeInteger(n) && n >= 0;
const isAddress = (s) => typeof s === 'string' && s.length <= 500 && ADDRESS.test(s);

// ---- Reading and writing ----------------------------------------------------

/** The deepest a JSON value of a file may be nested, as the home's JSON reader allows. */
const DEPTH_MOST = 128;

/**
 * Checks that `text` is exactly one JSON value, as strictly as the home's reader
 * (crates/homesm-lists): nothing after it, no member of an object given twice at
 * any level, no deeper than the home reads. Any fault is refused with `malformed`.
 */
function strictJson(text) {
  let i = 0;
  const bad = (why) => fail('malformed', `the file is not one JSON object (${why})`);
  const space = () => {
    while (i < text.length && (text[i] === ' ' || text[i] === '\t' || text[i] === '\n' || text[i] === '\r')) i += 1;
  };
  const string = () => {
    const start = i;
    i += 1;
    for (;;) {
      if (i >= text.length) bad('a string does not end');
      const c = text.charCodeAt(i);
      if (c === 0x22) {
        i += 1;
        return JSON.parse(text.slice(start, i));
      }
      if (c < 0x20) bad('a control character in a string');
      if (c === 0x5c) {
        const e = text[i + 1];
        if (e !== undefined && '"\\/bfnrt'.includes(e)) i += 2;
        else if (e === 'u' && /^[0-9a-fA-F]{4}$/.test(text.slice(i + 2, i + 6))) i += 6;
        else bad('a bad escape');
      } else i += 1;
    }
  };
  const NUMBER = /-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?/y;
  const value = (depth) => {
    space();
    const c = text[i];
    if (c === '{' || c === '[') {
      if (depth >= DEPTH_MOST) bad('nested too deep');
      i += 1;
      space();
      const close = c === '{' ? '}' : ']';
      const seen = new Set();
      if (text[i] === close) {
        i += 1;
        return;
      }
      for (;;) {
        space();
        if (c === '{') {
          if (text[i] !== '"') bad('a member without a name');
          const name = string();
          if (seen.has(name)) bad(`the member ${JSON.stringify(name)} is given twice`);
          seen.add(name);
          space();
          if (text[i] !== ':') bad('a member without a value');
          i += 1;
        }
        value(depth + 1);
        space();
        if (text[i] === ',') i += 1;
        else if (text[i] === close) {
          i += 1;
          return;
        } else bad('a list or object does not end');
      }
    }
    if (c === '"') {
      string();
      return;
    }
    for (const word of ['true', 'false', 'null'])
      if (text.startsWith(word, i)) {
        i += word.length;
        return;
      }
    NUMBER.lastIndex = i;
    const m = NUMBER.exec(text);
    if (!m) bad('not a JSON value');
    i += m[0].length;
  };
  value(0);
  space();
  if (i !== text.length) bad('something follows the object');
}

const maxBytesOf = (kind) => (kind === 'release' ? LIMITS.releaseBytes : LIMITS.channelBytes);

/**
 * Whether a file at `url` lies below one of the places: the address begins with the
 * place, letter for letter, and what follows names a file below it, with no step up and
 * nothing a server could read as one. The home's side has the same rule
 * (crates/homesm-lists, `Sources::takes_file`).
 */
export function liesBelow(url, places) {
  return places.some((place) => {
    if (!place.startsWith('https://') || !place.endsWith('/') || !url.startsWith(place)) return false;
    const rest = url.slice(place.length);
    return !/[\\?#]|%2e|%2f|%5c/i.test(rest) && rest.split('/').every((part) => !['', '.', '..'].includes(part));
  });
}
/** Refuses a document whole that names a file from anywhere else than `from` says. */
function checkSources(d, from) {
  for (const f of d.files) if (!liesBelow(f.url, from.files)) fail('address', `the document names ${f.url}, which does not lie below ${from.files.join(' or ')}`);
}

/**
 * Reads a channel file or a release record as a home reads a channel file
 * (crates/homesm-lists), with the home's checks in the home's order: its size, that it is
 * one JSON object, its kind, its channel, the fields of its kind and their limits (a field the
 * reader does not know is passed over), and where its files lie. Returns the document.
 */
export function read(bytes, { kind, channel, from = HOMESM } = {}) {
  const limit = kind === undefined ? Math.max(LIMITS.channelBytes, LIMITS.releaseBytes) : maxBytesOf(kind);
  if (bytes.length > limit) fail('too_large', `the file is larger than ${limit} bytes`);
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    fail('malformed', 'the file is not UTF-8');
  }
  if (text[text.search(/[^ \t\n\r]/)] !== '{') fail('malformed', 'the file is not a JSON object');
  strictJson(text);
  // A whole number is one that is written as one (`2`, never `2.0`), as the home takes it.
  const d = JSON.parse(text, (_, value, { source }) => (Number.isInteger(value) && !/^\d+$/.test(source) ? Number.NaN : value));
  const found = isString(d.kind) ? d.kind : '';
  if (kind !== undefined ? found !== kind : !KINDS.includes(found)) fail('kind', `the file is ${found ? `a ${found} document` : 'of no kind'}, not a ${kind ?? KINDS.join(' or ')} document`);
  // Read without a kind named, the file is held to its own kind's limit once that is known.
  if (bytes.length > maxBytesOf(found)) fail('too_large', `the file is larger than ${maxBytesOf(found)} bytes`);
  if (channel !== undefined && d.channel !== channel) fail('channel', `the file is for ${isString(d.channel) ? `the ${d.channel}` : 'no'} channel, not ${channel}`);
  checkDocument(d, { reading: true });
  checkSources(d, from);
  return d;
}

/**
 * The file of a document, as text. The document is checked first as its schema writes it, and
 * the text is read again as a home reads it before it is given back: nothing a home would refuse
 * is written.
 */
export function fileText(document, { from = HOMESM, now } = {}) {
  checkDocument(document);
  // issued is when the file is written: one that names a later time is not true.
  if (now !== undefined && document.issued > now) fail('document', `the document says it was issued at ${iso(document.issued)}, which is later than now`);
  const text = `${JSON.stringify(document, null, 2)}\n`;
  read(Buffer.from(text), { kind: document.kind, channel: document.channel, from });
  return text;
}

// ---- The documents ---------------------------------------------------------
//
// Each check has two readings. Before a document is written it is checked as its
// schema writes it: no field beside the schema's. A file that is read is
// checked as the home's side checks it (crates/homesm-lists): the same rules
// for the fields a reader knows, and a field it does not know is passed over.

const only = (o, keys, what) => {
  for (const k of Object.keys(o)) if (!keys.includes(k)) fail('document', `${what}: unknown field ${k}`);
};
const need = (ok, what) => {
  if (!ok) fail('document', what);
};
const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const isString = (v) => typeof v === 'string';
const isVersion = (v) => isString(v) && v.length <= 64 && VERSION.test(v);
const isSha512 = (v) => isString(v) && SHA512.test(v);

function checkFile(f, what, { named, reading }) {
  need(isObject(f), `${what} is not an object`);
  if (!reading) only(f, named ? ['name', 'platform', 'url', 'sha512', 'size'] : ['platform', 'url', 'sha512', 'size'], what);
  if (named) need(isString(f.name) && NAME.test(f.name), `${what}: name`);
  if (!named || f.platform !== undefined) need(isString(f.platform) && f.platform.length <= 40 && PLATFORM.test(f.platform), `${what}: platform`);
  need(isAddress(f.url), `${what}: url must be an https address`);
  need(isSha512(f.sha512), `${what}: sha512 must be 128 lower-case hexadecimal digits`);
  need(Number.isSafeInteger(f.size) && f.size >= 1 && f.size <= LIMITS.fileBytes, `${what}: size`);
}
const checkVersionAndBuild = (d) => {
  need(isVersion(d.version), 'version must be a semantic version');
  need(isString(d.build) && BUILD.test(d.build), 'build must be 7 to 40 hexadecimal digits');
};
const onePerPlatform = (files) => {
  const platforms = files.map((f) => f.platform).filter((p) => p !== undefined);
  need(new Set(platforms).size === platforms.length, 'a platform is listed twice');
};

/** A channel document, as channel.schema.json has it. */
export function checkChannel(d, { reading = false } = {}) {
  need(isObject(d) && d.kind === 'channel', 'not a channel document');
  if (!reading) only(d, ['kind', 'channel', 'version', 'build', 'made', 'released', 'issued', 'notes', 'changes', 'files'], 'the channel document');
  need(CHANNELS.includes(d.channel), `channel must be one of ${CHANNELS.join(', ')}`);
  checkVersionAndBuild(d);
  need(
    isSeconds(d.made) && isSeconds(d.released) && isSeconds(d.issued) && d.made <= d.released && d.released <= d.issued,
    'made, released and issued must be seconds since 1970, in this order',
  );
  need(isAddress(d.notes), 'notes must be an https address');
  need(d.changes === undefined || (isString(d.changes) && d.changes !== '' && [...d.changes].length <= LIMITS.changesCharacters), `changes: text of at most ${LIMITS.changesCharacters} characters`);
  need(Array.isArray(d.files) && d.files.length >= 1 && d.files.length <= LIMITS.channelFiles, `files: 1 to ${LIMITS.channelFiles} entries`);
  d.files.forEach((f, i) => checkFile(f, `files/${i}`, { named: false, reading }));
  onePerPlatform(d.files);
  return d;
}
/** A release document, as release.schema.json has it. */
export function checkRelease(d, { reading = false } = {}) {
  need(isObject(d) && d.kind === 'release', 'not a release document');
  if (!reading) only(d, ['kind', 'version', 'build', 'made', 'notes', 'files'], 'the release document');
  checkVersionAndBuild(d);
  need(isSeconds(d.made), 'made must be seconds since 1970');
  need(isAddress(d.notes), 'notes must be an https address');
  need(Array.isArray(d.files) && d.files.length >= 1 && d.files.length <= LIMITS.releaseFiles, `files: 1 to ${LIMITS.releaseFiles} entries`);
  d.files.forEach((f, i) => checkFile(f, `files/${i}`, { named: true, reading }));
  onePerPlatform(d.files);
  return d;
}

/**
 * Checks a document of any kind: as its schema writes it before it is written, as a
 * home reads it with `reading`.
 */
export function checkDocument(d, { reading = false } = {}) {
  need(isObject(d) && KINDS.includes(d.kind), `kind must be one of ${KINDS.join(', ')}`);
  if (d.kind === 'channel') checkChannel(d, { reading });
  else checkRelease(d, { reading });
}

/** The two builds are the same when one commit is the beginning of the other. */
export const sameBuild = (a, b) => a.startsWith(b) || b.startsWith(a);

/** Semantic Versioning's precedence, as the home's side orders versions: below 0, 0, above 0. */
export function compareVersions(a, b) {
  const parts = (v) => {
    const dash = v.indexOf('-');
    const core = dash < 0 ? v : v.slice(0, dash);
    return [core.split('.').map(Number), dash < 0 ? undefined : v.slice(dash + 1).split('.')];
  };
  const [numbersA, preA] = parts(a);
  const [numbersB, preB] = parts(b);
  for (let i = 0; i < 3; i += 1) if (numbersA[i] !== numbersB[i]) return numbersA[i] < numbersB[i] ? -1 : 1;
  // A version with a pre-release part is lower than the same version without it.
  if (!preA || !preB) return preA ? -1 : preB ? 1 : 0;
  const number = (identifier) => (/^\d{1,18}$/.test(identifier) ? BigInt(identifier) : undefined);
  for (let i = 0; i < preA.length && i < preB.length; i += 1) {
    const [x, y] = [number(preA[i]), number(preB[i])];
    let order;
    // Numbers before words; numbers by value, words by their characters.
    if (x !== undefined && y !== undefined) order = x < y ? -1 : x > y ? 1 : 0;
    else if (x !== undefined || y !== undefined) order = x !== undefined ? -1 : 1;
    else order = preA[i] < preB[i] ? -1 : preA[i] > preB[i] ? 1 : 0;
    if (order !== 0) return order;
  }
  return Math.sign(preA.length - preB.length);
}

/**
 * Refuses to put the release of `next` on a channel that offers `current`
 * when a home would have to go back for it: a lower version, or another build
 * of the same version that was not made later
 * (docs/contracts/update-files.md, "Which release is newer").
 */
export function checkNotOlder(next, current) {
  const order = compareVersions(next.version, current.version);
  if (order < 0) fail('older', `${current.channel} offers ${current.version}; ${next.version} is lower, and a home does not go back`);
  if (order === 0 && !sameBuild(next.build, current.build) && next.made <= current.made)
    fail(
      'older',
      `${current.channel} offers build ${current.build} of ${current.version}, made at ${iso(current.made)}; build ${next.build} was made at ${iso(next.made)}, which is not later`,
    );
}

// ---- Files and the command line -------------------------------------------

/** The SHA-512 and the length of a file, read in pieces. */
export function sha512File(file) {
  const hash = createHash('sha512');
  const buffer = Buffer.alloc(1024 * 1024);
  const fd = openSync(file, 'r');
  let size = 0;
  try {
    for (;;) {
      const n = readSync(fd, buffer, 0, buffer.length, null);
      if (n === 0) break;
      hash.update(buffer.subarray(0, n));
      size += n;
    }
  } finally {
    closeSync(fd);
  }
  return { sha512: hash.digest('hex'), size };
}

export const numberOf = (text, what) => {
  if (text === undefined) return undefined;
  if (!/^\d{1,15}$/.test(text)) fail('malformed', `${what} must be a whole number`);
  return Number(text);
};
/**
 * Runs a tool: parses its options, prints what `run` returns, and turns a refusal into one
 * line and exit code 1.
 */
export function main(usage, options, run) {
  try {
    const parsed = parseArgs({ options: { ...options, help: { type: 'boolean', short: 'h' } }, strict: true });
    if (parsed.values.help) {
      console.log(usage.trim());
      return;
    }
    const out = run(parsed.values);
    if (out) console.log(out);
  } catch (e) {
    if (e instanceof Fail) console.error(`refused (${e.code}): ${e.message}`);
    else if (e.code?.startsWith?.('ERR_PARSE_ARGS')) console.error(`${e.message}\n\n${usage.trim()}`);
    else console.error(`refused (error): ${String(e?.message ?? e).split('\n')[0]}`);
    process.exitCode = 1;
  }
}
/** True when the file is the program node was started with. */
export const isMain = (meta) => process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(meta.url);
