// Tests of .github/release-plan.mjs: node --test .github/release-plan.test.mjs.
// The decisions are tried on a GitHub in memory; the command line on a
// stand-in for `gh` in a temporary folder. Nothing is asked of a network.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { compareVersions } from '../tools/release/lib.mjs';
import { plans, previousOn, versionForMerges } from './release-plan.mjs';

const commit = (n) => String(n).padStart(40, 'c');

/** A GitHub in memory: commit n is the nth on main, and has the version of `source`. */
function memory(source = '0.90.0') {
  const tags = [];
  const releases = [];
  const hub = {
    source, issues: [],
    tags: () => tags,
    release: (tag) => releases.find((r) => r.tag === tag),
    versionAt: () => hub.source,
    isAhead: (from, to) => Number(to.replace(/^c+/, '')) > Number(from.replace(/^c+/, '')),
    blocking: () => hub.issues,
    /** Runs a plan, makes its tag, and publishes it unless told not to. */
    go(channel, { n, commit: named, publish = true } = {}) {
      const plan = plans[channel]({ hub, commit: named ?? (n === undefined ? undefined : commit(n)) });
      if (plan.isNew) tags.push({ tag: plan.tag, commit: plan.commit });
      if (plan.tag && publish) releases.push({ tag: plan.tag });
      return plan.nothing ?? plan.tag;
    },
  };
  return hub;
}

test('a version from its first merge to stable', () => {
  const hub = memory();
  assert.equal(hub.go('dev', { n: 1 }), 'v0.90.0-dev.1');
  assert.equal(hub.go('dev', { n: 2 }), 'v0.90.0-dev.2');
  // Of the build that was named, though a later one is there.
  assert.equal(hub.go('beta', { commit: '0.90.0-dev.1' }), 'v0.90.0-beta.1');
  // Merges come after the beta from now on, and so after the stable release.
  assert.equal(hub.go('dev', { n: 3 }), 'v0.90.1-dev.1');
  assert.equal(hub.go('beta'), 'v0.90.0-beta.2');
  // Of the newest beta, though a later build is on dev.
  assert.equal(hub.go('dev', { n: 4 }), 'v0.90.1-dev.2');
  assert.equal(hub.go('stable'), 'v0.90.0');
  const at = (tag) => hub.tags().find((t) => t.tag === tag).commit;
  assert.deepEqual([at('v0.90.0-beta.1'), at('v0.90.0-beta.2'), at('v0.90.0')], [commit(1), commit(3), commit(3)]);

  // The next version, once Cargo.toml says so.
  for (const channel of ['beta', 'stable']) assert.throws(() => hub.go(channel), /0\.90\.0 is released already: raise the version/);
  hub.source = '0.91.0';
  assert.equal(hub.go('dev', { n: 5 }), 'v0.91.0-dev.1');
  assert.equal(hub.go('beta'), 'v0.91.0-beta.1');

  // Every number a channel had is higher than the one before it.
  const order = (form) => hub.tags().map((t) => t.tag.slice(1)).filter((v) => form.test(v));
  for (const list of [order(/-dev/), order(/^[0-9.]+(-beta.*)?$/)]) for (let i = 1; i < list.length; i += 1) assert.ok(compareVersions(list[i - 1], list[i]) < 0, `${list[i - 1]} < ${list[i]}`);
});

test('a stable release needs no beta: it is made of the newest build on dev, or of the one that is named', () => {
  const hub = memory();
  assert.throws(() => hub.go('stable'), /there is no build on dev yet/);
  hub.go('dev', { n: 1 });
  hub.go('dev', { n: 2 });
  hub.go('dev', { n: 3, publish: false });
  assert.equal(hub.go('stable'), 'v0.90.0');
  assert.equal(hub.tags().at(-1).commit, commit(2));
  assert.equal(hub.go('dev', { n: 4 }), 'v0.90.1-dev.1');

  // Named by its number on dev, by its commit or by its number on beta.
  hub.source = '0.91.0';
  for (const n of [5, 6]) hub.go('dev', { n });
  assert.equal(hub.go('stable', { commit: '0.91.0-dev.1' }), 'v0.91.0');
  hub.source = '0.92.0';
  for (const n of [7, 8, 9]) hub.go('dev', { n });
  assert.equal(hub.go('beta', { n: 7 }), 'v0.92.0-beta.1');
  assert.equal(hub.go('stable', { n: 8 }), 'v0.92.0');
  hub.source = '0.93.0';
  hub.go('dev', { n: 10 });
  hub.go('beta');
  hub.go('dev', { n: 11 });
  assert.equal(hub.go('stable', { commit: 'v0.93.0-beta.1' }), 'v0.93.0');
  assert.deepEqual(hub.tags().filter((t) => /^v[0-9.]+$/.test(t.tag)).map((t) => t.commit), [2, 5, 8, 10].map(commit));
});

test('a merge after a release is higher than the release', () => {
  const beta = { tag: 'v0.90.0-beta.1' };
  assert.equal(versionForMerges('0.90.0', []), '0.90.0');
  assert.equal(versionForMerges('0.90.0', [{ tag: 'v0.90.0-dev.7' }, { tag: 'v0.89.0' }]), '0.90.0');
  assert.equal(versionForMerges('0.90.0', [beta]), '0.90.1');
  assert.equal(versionForMerges('0.90.9', [{ tag: 'v0.90.9' }]), '0.90.10');
  assert.ok(compareVersions('0.90.1-dev.1', '0.90.0') > 0);
});

test('a run that failed is made good under its own number', () => {
  const hub = memory();
  assert.equal(hub.go('dev', { n: 1, publish: false }), 'v0.90.0-dev.1');
  assert.throws(() => hub.go('beta'), /there is no build on dev yet/);
  assert.equal(hub.go('dev', { n: 1 }), 'v0.90.0-dev.1');
  assert.match(hub.go('dev', { n: 1 }), /is released already/);
  assert.equal(hub.go('beta', { publish: false }), 'v0.90.0-beta.1');
  assert.throws(() => hub.go('stable'), /v0\.90\.0-beta\.1 is not published yet/);
  assert.equal(hub.go('beta'), 'v0.90.0-beta.1');
  assert.match(hub.go('beta'), /is this build already/);
  // The commit's own dev number stays, though its version has a beta now.
  assert.match(hub.go('dev', { n: 1 }), /v0\.90\.0-dev\.1 is released already/);
  assert.equal(hub.go('stable', { publish: false }), 'v0.90.0');
  assert.equal(hub.go('stable'), 'v0.90.0');
  assert.match(hub.go('stable'), /v0\.90\.0 is this build already/);
  assert.equal(hub.tags().length, 3);

  // A stable release of a build on dev that failed, and a merge since: the number belongs to its commit.
  hub.source = '0.91.0';
  hub.go('dev', { n: 2 });
  assert.equal(hub.go('stable', { publish: false }), 'v0.91.0');
  hub.go('dev', { n: 3 });
  for (const channel of ['stable', 'beta']) assert.throws(() => hub.go(channel), /v0\.91\.0 is begun already, of the commit c+2: release that one as stable/);
  assert.equal(hub.go('stable', { n: 2 }), 'v0.91.0');
});

test('merges are counted up, and a check that ends late makes no number', () => {
  const hub = memory();
  for (let n = 1; n <= 9; n += 1) hub.go('dev', { n });
  assert.equal(hub.go('dev', { n: 11 }), 'v0.90.0-dev.10');
  // Commit 10 is older code than dev.10 is: a higher number would send homes back to it.
  assert.match(hub.go('dev', { n: 10 }), /v0\.90\.0-dev\.10 is of a later merge/);
  assert.equal(hub.go('dev', { n: 12 }), 'v0.90.0-dev.11');
  assert.ok(compareVersions('0.90.0-dev.9', '0.90.0-dev.10') < 0);
});

test('a request that cannot be met is refused, and says why', () => {
  const hub = memory();
  hub.go('dev', { n: 1 });
  hub.issues = [12, 15];
  assert.throws(() => hub.go('stable'), /0\.90\.0 is not released: an open issue carries the label blocks-release \(#12, #15\)/);
  // It holds a stable release back and nothing else.
  assert.equal(hub.go('beta'), 'v0.90.0-beta.1');
  assert.throws(() => hub.go('stable'), /blocks-release/);
  hub.issues = [];
  // A newer beta that is still being built: neither the one before it nor a build on dev takes its place.
  hub.go('dev', { n: 2 });
  hub.go('beta', { publish: false });
  hub.go('dev', { n: 3 });
  assert.throws(() => hub.go('stable'), /v0\.90\.0-beta\.2 is not published yet: wait for it/);
  assert.equal(hub.go('beta', { n: 2 }), 'v0.90.0-beta.2');
  // Somebody's own tag in the way.
  hub.tags().push({ tag: 'v0.90.0', commit: commit(1) });
  assert.throws(() => hub.go('stable'), /v0\.90\.0 is begun already, of the commit c+1:/);
  hub.tags().pop();
  hub.tags().push({ tag: 'v0.91.0-dev.1' });
  assert.throws(() => hub.go('stable', { commit: '0.91.0-dev.1' }), /is an annotated tag/);
});

test('neither a beta nor a stable release goes back', () => {
  for (const channel of ['beta', 'stable']) {
    const hub = memory();
    hub.go('dev', { n: 1 });
    hub.go('dev', { n: 5 });
    for (const what of [commit(3), 'main', '0.90.0-dev.9']) assert.throws(() => hub.go(channel, { commit: what }), /is no build on dev and no beta/);
    assert.equal(hub.go('beta', { n: 5 }), 'v0.90.0-beta.1');
    assert.throws(() => hub.go(channel, { n: 1 }), /v0\.90\.0-dev\.1 is not later than v0\.90\.0-beta\.1: a release takes nothing back/);
    hub.source = '0.89.0';
    hub.go('dev', { n: 6 });
    assert.throws(() => hub.go(channel, { n: 6 }), /0\.90\.0-beta\.1 is out: 0\.89\.0 would be the lower number/);
  }
});

test('the notes of a release tell what came after the one before it on its channel', () => {
  const hub = memory();
  const before = () => ['dev', 'beta', 'stable'].map((channel) => previousOn(channel, hub));
  assert.deepEqual(before(), ['', '', '']);
  hub.go('dev', { n: 1 });
  hub.go('dev', { n: 2, publish: false });
  hub.go('stable');
  assert.deepEqual(before(), ['v0.90.0-dev.1', 'v0.90.0', 'v0.90.0']);
  hub.source = '0.91.0';
  for (let n = 3; n <= 12; n += 1) hub.go('dev', { n });
  hub.go('beta');
  assert.deepEqual(before(), ['v0.91.0-dev.10', 'v0.91.0-beta.1', 'v0.90.0']);
});

// ---- The command line, with a stand-in for gh -----------------------------

const work = mkdtempSync(join(tmpdir(), 'homesm-plan-test-'));
after(() => rmSync(work, { recursive: true, force: true }));
writeFileSync(join(work, 'gh'), `#!${process.execPath}
const fs = require('node:fs');
const hub = JSON.parse(fs.readFileSync(process.env.STANDIN_HUB, 'utf8'));
const words = process.argv.slice(2), all = words.join(' ');
const say = (list) => list.forEach((one) => console.log(JSON.stringify(one)));
const at = 'repos/homesm/homesm/';
if (all.includes(at + 'git/matching-refs/tags/v')) say(hub.tags);
else if (all.includes(at + 'releases?')) say(hub.releases);
else if (all.includes(at + 'contents/Cargo.toml?ref=')) console.log('[workspace.package]\\nversion = "' + hub.version + '"\\n\\n[package]\\nversion = "9.9.9"');
else if (all.includes(at + 'commits/')) console.log(hub.dates[words.find((w) => w.startsWith(at + 'commits/')).at(-1)]);
else if (words[0] === 'issue') console.log(JSON.stringify(hub.issues ?? []));
else if (all.includes(at + 'git/refs --method POST')) fs.appendFileSync(process.env.STANDIN_HUB + '.made', words.filter((w) => /^(ref|sha)=/.test(w)).join(' ') + '\\n');
else { console.error('gh stand-in: unknown call ' + all); process.exit(1); }
`);
chmodSync(join(work, 'gh'), 0o755);
const program = fileURLToPath(new URL('release-plan.mjs', import.meta.url));

test('the command makes the tag and hands on what to build', { skip: process.platform === 'win32' }, () => {
  const standin = join(work, 'hub.json');
  const output = join(work, 'output');
  const run = (hub, ...args) => {
    writeFileSync(standin, JSON.stringify({ version: '0.90.0', tags: [], releases: [], ...hub }));
    rmSync(`${standin}.made`, { force: true });
    writeFileSync(output, '');
    const env = { ...process.env, PATH: `${work}${delimiter}${process.env.PATH}`, STANDIN_HUB: standin, GITHUB_REPOSITORY: 'homesm/homesm', GITHUB_OUTPUT: output, GITHUB_STEP_SUMMARY: '' };
    const r = spawnSync(process.execPath, [program, ...args], { env, encoding: 'utf8' });
    return { ...r, made: existsSync(`${standin}.made`) ? readFileSync(`${standin}.made`, 'utf8') : '', output: readFileSync(output, 'utf8') };
  };
  const c = 'a'.repeat(40);
  let r = run({}, 'dev', '--commit', c);
  assert.equal(r.status, 0, r.stderr);
  assert.equal(r.made, `ref=refs/tags/v0.90.0-dev.1 sha=${c}\n`);
  assert.equal(r.output, `tag=v0.90.0-dev.1\ncommit=${c}\nchannel=dev\nprevious=\n`);

  const tag = 'v0.90.0-dev.1';
  const built = { tags: [{ tag, type: 'commit', sha: c }], releases: [{ tag, draft: false }] };
  r = run(built, 'beta');
  assert.deepEqual([r.made, r.output], [`ref=refs/tags/v0.90.0-beta.1 sha=${c}\n`, `tag=v0.90.0-beta.1\ncommit=${c}\nchannel=beta\nprevious=\n`]);
  r = run(built, 'beta', '--dry-run');
  assert.deepEqual([r.status, r.made, r.output], [0, '', 'tag=\ncommit=\nchannel=\nprevious=\n']);
  assert.match(r.stdout, /v0\.90\.0-beta\.1 of a+ \(a dry run/);
  // Stable, of the build on dev and of the beta; a request that cannot be met fails and says why.
  const stable = [0, `ref=refs/tags/v0.90.0 sha=${c}\n`, `tag=v0.90.0\ncommit=${c}\nchannel=stable\nprevious=\n`];
  const beta = 'v0.90.0-beta.1';
  const out = { tags: [...built.tags, { tag: beta, type: 'commit', sha: c }], releases: [...built.releases, { tag: beta, draft: false }] };
  for (const [hub, ...more] of [[built], [out], [out, '--commit', c]]) {
    r = run(hub, 'stable', ...more);
    assert.deepEqual([r.status, r.made, r.output], stable, r.stderr);
  }
  r = run({ ...out, issues: [{ number: 12 }] }, 'stable');
  assert.deepEqual([r.status, r.made, r.output], [1, '', '']);
  assert.match(r.stderr, /^::error::0\.90\.0 is not released: .*blocks-release \(#12\)/);
  assert.match(run({}, 'stable').stderr, /^::error::there is no build on dev yet/);
  // The next merge, and one whose check ended after a later merge's.
  const next = 'b'.repeat(40);
  r = run({ ...built, dates: { a: '2027-01-01T10:00:00Z', b: '2027-01-01T11:00:00Z' } }, 'dev', '--commit', next);
  assert.deepEqual([r.made, r.output], [`ref=refs/tags/v0.90.0-dev.2 sha=${next}\n`, `tag=v0.90.0-dev.2\ncommit=${next}\nchannel=dev\nprevious=${tag}\n`]);
  r = run({ ...built, dates: { a: '2027-01-01T10:00:00Z', b: '2027-01-01T09:00:00Z' } }, 'dev', '--commit', next);
  assert.deepEqual([r.status, r.made], [0, '']);
  assert.match(r.stdout, /is of a later merge/);
  // A draft is no release, and a tag somebody made by hand names no commit.
  assert.match(run({ ...built, releases: [{ ...built.releases[0], draft: true }] }, 'beta').stderr, /::error::there is no build on dev yet/);
  r = run({ tags: [{ tag, type: 'tag', sha: c }], releases: built.releases }, 'dev', '--commit', c);
  assert.equal(r.made, `ref=refs/tags/v0.90.0-dev.2 sha=${c}\n`);

  for (const wrong of [[], ['dev'], ['dev', '--commit', 'abc'], ['nightly'], ['toString']]) assert.equal(run({}, ...wrong).status, 1, wrong.join(' '));
  assert.equal(execFileSync(process.execPath, ['--check', program], { encoding: 'utf8' }), '');
});
