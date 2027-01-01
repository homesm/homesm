// Tests of .github/updates.mjs: node --test .github/updates.test.mjs (Linux,
// Node.js 24). GitHub's command line is a stand-in in a temporary folder, and
// its repository a bare one there, which git writes for real. Each list is
// read as a home reads it. Nothing is asked of a network.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { read } from '../tools/release/lib.mjs';
import { plain, served, write } from './updates.mjs';

const work = mkdtempSync(join(tmpdir(), 'homesm-updates-test-'));
after(() => rmSync(work, { recursive: true, force: true }));
const T0 = 1798700000; // 2026-12-31
const repository = 'homesm/homesm';
const sha = (kind, text) => createHash(kind).update(text).digest('hex');
const commit = (n) => sha('sha1', `commit ${n}`);
const realGit = execFileSync('sh', ['-c', 'command -v git'], { encoding: 'utf8' }).trim();
const git = (...args) => execFileSync(realGit, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });

const bin = join(work, 'bin');
mkdirSync(bin);
const standIn = (command, script) => {
  writeFileSync(join(bin, command), script);
  chmodSync(join(bin, command), 0o755);
};
standIn('gh', `#!${process.execPath}
const fs = require('node:fs'), words = process.argv.slice(2);
fs.appendFileSync(process.env.STANDIN + '/calls', words.slice(0, 2).join(' ') + '\\n');
const of = (tag) => JSON.parse(fs.readFileSync(process.env.STANDIN + '/' + tag + '.json', 'utf8'));
const at = 'repos/' + process.env.REPOSITORY + '/releases/tags/';
if (words[0] === 'api' && words[1].startsWith(at)) console.log(JSON.stringify(of(words[1].slice(at.length)).release));
else if (words.join(' ') === 'release download ' + words[2] + ' --repo ' + process.env.REPOSITORY + ' --pattern SHA512SUMS --output -') process.stdout.write(of(words[2]).sums);
else { console.error('gh stand-in: unknown call ' + words.join(' ')); process.exit(1); }
`);
// git itself, but the first push after a test left a script there: that runs before it, as another release's job.
standIn('git', `#!/bin/sh
case " $* " in *" push "*)
  if [ -f "$STANDIN/meanwhile.sh" ]; then mv "$STANDIN/meanwhile.sh" "$STANDIN/now.sh"; sh "$STANDIN/now.sh"; fi ;;
esac
exec "${realGit}" "$@"
`);
process.env.PATH = `${bin}${delimiter}${process.env.PATH}`;
process.env.REPOSITORY = repository;

let hubs = 0;
/** HomeSM's repository on GitHub, without a release and without the branch `updates`. */
function github() {
  const folder = join(work, `hub${++hubs}`);
  const bare = join(folder, repository);
  git('init', '--quiet', '--bare', bare);
  const remote = `file://${bare}`;
  const said = [];
  const self = {
    folder, said,
    /** The release of commit n under a number, as the shared release publishes it. */
    release(n, number, at, body = '') {
      const tag = `v${number}`;
      const what = `${number} of commit ${n}`;
      const files = { [`homesm-${number}-linux-riscv64.tar.gz`]: `riscv ${what}`, [`homesm-${number}-linux-x86_64.tar.gz`]: `linux ${what}`, [`homesm-server-${number}-android.apk`]: `app ${what}`, [`homesm_${number}-1_riscv64.ipk`]: `hub ${what}`, 'install.sh': `install ${what}` };
      const page = `https://github.com/${repository}/releases`;
      writeFileSync(join(folder, `${tag}.json`), JSON.stringify({
        release: {
          body, html_url: `${page}/tag/${tag}`, published_at: new Date(at * 1000).toISOString(),
          assets: [...Object.keys(files), 'SHA512SUMS'].map((name) => ({ name, size: (files[name] ?? '').length, browser_download_url: `${page}/download/${tag}/${name}` })),
        },
        sums: Object.entries(files).map(([name, text]) => `${sha('sha512', text)}  ${name}\n`).join(''),
      }));
      return { tag, commit: commit(n) };
    },
    list(release, now, more = {}) {
      process.env.STANDIN = folder;
      write({ ...release, repository, remote, now, say: (line) => said.push(line), ...more });
    },
    text: (channel) => git('-C', bare, 'show', `updates:${channel}.json`),
    offers: (channel) => read(Buffer.from(self.text(channel)), { kind: 'channel', channel }),
    files: () => git('-C', bare, 'ls-tree', '-r', '--name-only', 'updates').split('\n').filter(Boolean),
    commits: () => git('-C', bare, 'log', '--reverse', '--format=%s', 'updates').split('\n').filter(Boolean),
  };
  return self;
}

test('a build on dev makes the branch that is missing, and a list says what the release says', () => {
  const g = github();
  g.list(g.release(1, '0.1.0-dev.1', T0, "## What's Changed\n* Lists open faster by @amy in https://github.com/homesm/homesm/pull/7\n"), T0 + 60);
  assert.deepEqual(g.files(), ['dev.json']);
  const name = 'homesm-0.1.0-dev.1-linux-x86_64.tar.gz';
  const d = g.offers('dev');
  assert.deepEqual({ ...d, files: d.files.map((f) => f.platform) }, {
    kind: 'channel', channel: 'dev', version: '0.1.0-dev.1', build: commit(1).slice(0, 12), made: T0, released: T0 + 60, issued: T0 + 60,
    notes: 'https://github.com/homesm/homesm/releases/tag/v0.1.0-dev.1', changes: '- Lists open faster', files: ['riscv64-linux-musl', 'x86_64-linux-musl', 'android-app'],
  });
  const text = 'linux 0.1.0-dev.1 of commit 1';
  assert.deepEqual(d.files[1], { platform: 'x86_64-linux-musl', url: `https://github.com/homesm/homesm/releases/download/v0.1.0-dev.1/${name}`, sha512: sha('sha512', text), size: text.length });
});

test('a beta goes on beta, and a stable release on beta and stable, with a beta before it or without', () => {
  const g = github();
  // Made of a build on dev: no list of beta is there yet.
  g.list(g.release(1, '0.1.0', T0), T0 + 1);
  assert.deepEqual(g.files(), ['beta.json', 'stable.json']);
  for (const channel of ['beta', 'stable']) assert.deepEqual([g.offers(channel).version, 'changes' in g.offers(channel)], ['0.1.0', false]);
  const stable = g.text('stable');
  g.list(g.release(2, '0.2.0-beta.1', T0 + 10), T0 + 11);
  assert.deepEqual([g.offers('beta').version, g.text('stable')], ['0.2.0-beta.1', stable]);
  g.list(g.release(2, '0.2.0', T0 + 20), T0 + 21);
  assert.deepEqual(['beta', 'stable'].map((channel) => g.offers(channel).version), ['0.2.0', '0.2.0']);
  assert.deepEqual(g.commits(), ['v0.1.0 on beta and stable', 'v0.2.0-beta.1 on beta', 'v0.2.0 on beta and stable']);
});

test('no list goes back, and a job that is run again writes nothing twice', () => {
  const g = github();
  const first = g.release(1, '0.1.0-dev.9', T0);
  const second = g.release(2, '0.1.0-dev.10', T0 + 10);
  g.list(second, T0 + 11);
  const before = g.text('dev');
  g.list(first, T0 + 20);
  g.list(second, T0 + 30);
  assert.equal(g.text('dev'), before);
  assert.equal(g.commits().length, 1);
  assert.deepEqual(g.said.slice(-2), ['::warning::dev offers 0.1.0-dev.10, which is higher than 0.1.0-dev.9: its list stays', 'dev offers 0.1.0-dev.10 already']);

  // Beta is further than the stable release: stable gets it alone.
  g.list(g.release(3, '0.3.0-beta.1', T0 + 40), T0 + 41);
  g.list(g.release(2, '0.2.0', T0 + 50), T0 + 51);
  assert.deepEqual(['beta', 'stable'].map((channel) => g.offers(channel).version), ['0.3.0-beta.1', '0.2.0']);
});

test('two releases that end at once are both listed, and the higher one stays where they meet', () => {
  const module = JSON.stringify(new URL('updates.mjs', import.meta.url).href);
  /** Lists `mine`; just before its push another job lists `theirs`. */
  const both = (g, mine, theirs) => {
    const given = JSON.stringify({ ...theirs, repository, remote: `file://${join(g.folder, repository)}`, now: T0 + 5 });
    writeFileSync(join(g.folder, 'meanwhile.mjs'), `const { write } = await import(${module});\nwrite({ ...${given}, say: () => {} });\n`);
    writeFileSync(join(g.folder, 'meanwhile.sh'), `"${process.execPath}" "${join(g.folder, 'meanwhile.mjs')}"\n`);
    g.list(mine, T0 + 5);
    assert.ok(g.said.includes('The branch updates was not taken: it is fetched and written again.'));
  };
  // Each of them finds no branch.
  let g = github();
  both(g, g.release(1, '0.1.0-dev.1', T0), g.release(1, '0.1.0-beta.1', T0));
  assert.deepEqual([g.files(), g.commits()], [['beta.json', 'dev.json'], ['v0.1.0-beta.1 on beta', 'v0.1.0-dev.1 on dev']]);
  // On the same lists.
  both(g, g.release(2, '0.1.0-beta.2', T0), g.release(2, '0.1.0', T0));
  assert.deepEqual(['beta', 'stable'].map((channel) => g.offers(channel).version), ['0.1.0', '0.1.0']);
  g = github();
  both(g, g.release(2, '0.1.0', T0), g.release(2, '0.1.0-beta.2', T0));
  assert.deepEqual(['beta', 'stable'].map((channel) => g.offers(channel).version), ['0.1.0', '0.1.0']);
});

test('what cannot be right is not listed', () => {
  const g = github();
  const one = g.release(1, '0.1.0-dev.1', T0);
  const file = join(g.folder, 'v0.1.0-dev.1.json');
  const { release, sums } = JSON.parse(readFileSync(file, 'utf8'));
  // A package without its sum, and a release with nothing to install.
  writeFileSync(file, JSON.stringify({ release, sums: sums.split('\n').slice(1).join('\n') }));
  assert.throws(() => g.list(one, T0), /sha512 must be/);
  writeFileSync(file, JSON.stringify({ release: { ...release, assets: release.assets.slice(-2) }, sums }));
  assert.throws(() => g.list(one, T0), /files: 1 to 16 entries/);
  // A repository that does not answer is not one without the branch.
  writeFileSync(file, JSON.stringify({ release, sums }));
  assert.throws(() => g.list(one, T0, { remote: `file://${work}/nowhere` }), /ls-remote/);
  assert.throws(() => g.files(), /updates/);
});

test("GitHub's notes become what a person reads before an update", () => {
  const notes = [
    '<!-- Release notes generated using configuration in .github/release.yml at v1.1.0 -->', '',
    "## What's Changed",
    '* The calendar shows a week on a phone by @amy in https://github.com/homesm/homesm/pull/12',
    '* Lists by `name`, and **faster**, see [the page](https://home-sm.com/docs/) by @mark-1 in https://github.com/homesm/homesm/pull/13', '', '',
    '### Repairs', '- A lamp by the door stays off by @app/ted in https://github.com/homesm/homesm/pull/14', '',
    '## New Contributors', '* @amy made their first contribution in https://github.com/homesm/homesm/pull/12', '',
    '**Full Changelog**: https://github.com/homesm/homesm/compare/v1.0.0...v1.1.0',
  ];
  const text = '- The calendar shows a week on a phone\n- Lists by name, and faster, see the page\n\nRepairs\n- A lamp by the door stays off';
  for (const end of ['\n', '\r\n']) assert.equal(plain(notes.join(end)), text);
  // Nothing was merged: there is nothing to say.
  assert.equal(plain(notes.at(-1)), '');
  assert.equal(plain(''), '');

  // Cut at the end of a line, in characters.
  assert.equal(plain('- one\n- two\n- three', 11), '- one\n- two');
  assert.equal(plain('- one\n- two\n- three', 10), '- one');
  assert.equal(plain('\u{1F4A1}'.repeat(12), 10), '\u{1F4A1}'.repeat(10));
  const long = plain(Array.from({ length: 200 }, (_, n) => `* Number ${n} of the many changes of a release`).join('\n'));
  assert.ok(long.length <= 4000 && long.length > 3900 && long.endsWith(' of the many changes of a release'), String(long.length));
});

test('the job waits until a home gets the lists, for as long as GitHub keeps an old answer', async () => {
  const g = github();
  g.list(g.release(1, '0.1.0', T0), T0 + 1);
  const said = [];
  const asked = [];
  const answers = (...list) => async (address) => {
    asked.push(address);
    const next = list.length > 1 ? list.shift() : list[0];
    if (next instanceof Error) throw next;
    return new Response(next ?? 'no', { status: next === undefined ? 404 : 200 });
  };
  const look = (tag, ask) => served({ tag, repository, ask, pause: 0, say: (line) => said.push(line) });
  const [old, now] = [g.text('beta'), g.text('stable')];
  await look('v0.1.0-beta.1', answers(undefined, new Error('no network'), old));
  assert.deepEqual(asked, Array(3).fill('https://raw.githubusercontent.com/homesm/homesm/updates/beta.json'));
  assert.deepEqual(said, ['https://raw.githubusercontent.com/homesm/homesm/updates/beta.json offers 0.1.0']);
  await assert.rejects(look('v0.2.0-beta.1', answers(old)), /beta\.json offers 0\.1\.0 and not 0\.2\.0-beta\.1/);
  await assert.rejects(look('v0.1.0', answers(old, undefined)), /stable\.json offers nothing and not 0\.1\.0/);
  await look('v0.1.0', answers(old, now));
});

test('the command asks for a tag and its commit', () => {
  const program = fileURLToPath(new URL('updates.mjs', import.meta.url));
  for (const wrong of [[], ['v0.1.0'], ['v0.1.0', 'abc'], ['v0.1.0', commit(1), 'more']]) {
    const r = spawnSync(process.execPath, [program, ...wrong], { encoding: 'utf8', env: { ...process.env, GITHUB_REPOSITORY: repository, GITHUB_SERVER_URL: 'https://github.com' } });
    assert.equal(r.status, 1);
    assert.match(r.stderr, /^::error::updates\.mjs: a tag, its commit/);
  }
});
