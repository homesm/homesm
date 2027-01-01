// Tests of .github/subsystems.mjs: node --test .github/subsystems.test.mjs
// (Linux, Node.js 22 or later). Each works on a copy of the two tools in a git
// repository of its own, with stand-ins: GitHub's command line answers from a
// file, a small server has the releases' files, and a bare repository takes
// the branch. Nothing outside the temporary folder is touched, and nothing is
// asked of a network.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { delimiter, dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const OLD = 'a'.repeat(40);
const NEW = 'b'.repeat(40);
const NEWER = 'c'.repeat(40);
const MACHINES = ['android_aarch64', 'android_armv7', 'armv7', 'aarch64', 'exe', 'licences', 'riscv64', 'x86_64'];
const hash = (algorithm, text) => createHash(algorithm).update(text).digest('hex');
const programs = (name, commit) => Object.fromEntries(MACHINES.map((m) => [`${name}.${m}`, `${name} for ${m} of ${commit}`]));

// The files of a release, as the shared release publishes them.
const release = (name, commit, version, files = programs(name, commit)) => {
  const all = { ...files, SOURCE: `${name} ${commit} 2026-12-30 A change\nprofile module\nversion ${version}\n` };
  return { ...all, SHA512SUMS: Object.entries(all).map(([f, text]) => `${hash('sha512', text)}  ${f}\n`).join('') };
};

const place = async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'homesm-subsystems-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const tree = join(dir, 'tree');
  const git = (cwd, ...args) => {
    const r = spawnSync('git', ['-c', 'user.name=test', '-c', 'user.email=', ...args], { cwd, encoding: 'utf8' });
    assert.equal(r.status, 0, `git ${args.join(' ')}: ${r.stderr}`);
    return r.stdout.trim();
  };
  mkdirSync(join(tree, '.github'), { recursive: true });
  mkdirSync(join(tree, 'tools'));
  cpSync(join(root, '.github', 'subsystems.mjs'), join(tree, '.github', 'subsystems.mjs'));
  cpSync(join(root, '.github', 'release-plan.mjs'), join(tree, '.github', 'release-plan.mjs'));
  cpSync(join(root, 'tools', 'subsystems.mjs'), join(tree, 'tools', 'subsystems.mjs'));
  cpSync(join(root, 'tools', 'release', 'lib.mjs'), join(tree, 'tools', 'release', 'lib.mjs'));
  writeFileSync(join(tree, '.gitignore'), 'out/\n');
  const entry = (name) => ({
    repository: `homesm/${name}`,
    version: '1.0.0',
    commit: OLD,
    profile: 'module',
    programs: Object.fromEntries(Object.entries(programs(name, OLD)).map(([f, text]) => [f, { sha256: hash('sha256', text) }])),
  });
  writeFileSync(join(tree, 'subsystems.lock'), `${JSON.stringify({ format: 1, subsystems: { mtsm: entry('mtsm'), zwsm: entry('zwsm') } }, null, 2)}\n`);
  git(dir, 'init', '--quiet', '--initial-branch', 'main', 'tree');
  git(tree, 'add', '--all');
  git(tree, 'commit', '--quiet', '-m', 'one');
  git(dir, 'init', '--quiet', '--bare', '--initial-branch', 'main', 'remote.git');

  // The releases' files, by /<owner>/<name>/releases/download/<tag>/<file>.
  const files = {};
  const server = createServer((request, answer) => {
    const text = files[request.url];
    if (text === undefined) answer.writeHead(404).end();
    else answer.writeHead(200).end(text);
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  t.after(() => server.close());

  // GitHub's answers: `api` by path, what has no provenance, the open pull
  // requests, and what the script did to them.
  const hub = { api: {}, unproven: [], open: [], did: [] };
  const hubFile = join(dir, 'hub.json');
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  writeFileSync(
    join(bin, 'gh'),
    `#!${process.execPath}
const fs = require('node:fs');
const file = ${JSON.stringify(hubFile)};
const hub = JSON.parse(fs.readFileSync(file, 'utf8'));
const args = process.argv.slice(2);
const value = (flag) => args[args.indexOf(flag) + 1];
if (args[0] === 'api' && args.includes('PATCH')) {
  const body = args[args.indexOf('-F') + 1].replace('body=@', '');
  hub.did.push({ what: 'edit', number: args[1].split('/').at(-1), title: value('-f').replace('title=', ''), body: fs.readFileSync(body, 'utf8') });
  fs.writeFileSync(file, JSON.stringify(hub));
} else if (args[0] === 'api' && args[1] === '--paginate') {
  const list = hub.api[args[2]];
  if (list === undefined) { console.error('gh: Not Found (HTTP 404)'); process.exit(1); }
  for (const one of list) console.log(JSON.stringify(one));
} else if (args[0] === 'api') {
  const answer = hub.api[args[1]];
  if (answer === undefined) { console.error('gh: Not Found (HTTP 404)'); process.exit(1); }
  console.log(JSON.stringify(answer));
} else if (args[0] === 'attestation') {
  if (value('--signer-workflow') !== 'homesm/.github/.github/workflows/release.yml') process.exit(1);
  if (hub.unproven.some((name) => args[2].endsWith('/' + name))) { console.error('no attestations found'); process.exit(1); }
} else if (args[0] === 'pr' && args[1] === 'list') console.log(JSON.stringify(hub.open));
else if (args[0] === 'pr') {
  hub.did.push({ what: args[1], title: value('--title'), body: fs.readFileSync(value('--body-file'), 'utf8') });
  fs.writeFileSync(file, JSON.stringify(hub));
} else process.exit(2);
`,
    { mode: 0o755 },
  );

  // The lists of a subsystem that has released nothing.
  const empty = (name) => {
    hub.api[`repos/homesm/${name}/releases?per_page=100`] ??= [];
    hub.api[`repos/homesm/${name}/git/matching-refs/tags/v`] ??= [];
  };
  // One release of a subsystem: its tag, its commit and its files.
  const publish = (name, commit, version, { content = release(name, commit, version), onMain = 'behind', follows = commit === OLD ? 'identical' : 'ahead', draft = false } = {}) => {
    const tag = `v${version}`;
    const repo = `repos/homesm/${name}`;
    empty(name);
    hub.api[`${repo}/releases?per_page=100`].push({ tag, draft, published_at: '2026-12-30T10:00:00Z' });
    hub.api[`${repo}/git/matching-refs/tags/v`].push({ tag, type: 'commit', sha: commit });
    hub.api[`${repo}/compare/main...${commit}`] = { status: onMain };
    hub.api[`${repo}/compare/${OLD}...${commit}`] = {
      status: follows,
      total_commits: 1,
      commits: [{ sha: commit, commit: { message: 'A change by `@someone`\n\nMore of it' } }],
    };
    for (const [f, text] of Object.entries(content)) files[`/homesm/${name}/releases/download/${tag}/${f}`] = text;
  };
  const run = async () => {
    writeFileSync(hubFile, JSON.stringify(hub));
    git(tree, 'checkout', '--quiet', 'main');
    const child = spawn(process.execPath, [join(tree, '.github', 'subsystems.mjs')], {
      env: {
        ...process.env,
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        GITHUB_REPOSITORY: 'homesm/homesm',
        SUBSYSTEMS_FROM: `http://127.0.0.1:${server.address().port}`,
        SUBSYSTEMS_REMOTE: join(dir, 'remote.git'),
      },
    });
    let text = '';
    child.stdout.on('data', (d) => (text += d));
    child.stderr.on('data', (d) => (text += d));
    const status = await new Promise((done) => child.on('close', done));
    hub.did = JSON.parse(readFileSync(hubFile, 'utf8')).did;
    return { status, text };
  };
  const pushed = () => JSON.parse(git(join(dir, 'remote.git'), 'show', 'subsystems:subsystems.lock')).subsystems;
  const branch = () => existsSync(join(dir, 'remote.git', 'refs', 'heads', 'subsystems'));
  // The lock file on main, changed before a run.
  const relock = (change) => {
    const file = join(tree, 'subsystems.lock');
    const lock = JSON.parse(readFileSync(file, 'utf8'));
    change(lock.subsystems);
    writeFileSync(file, `${JSON.stringify(lock, null, 2)}\n`);
    git(tree, 'commit', '--quiet', '--all', '-m', 'the lock file');
  };
  return { hub, empty, publish, run, pushed, branch, git, tree, relock, remote: join(dir, 'remote.git') };
};

test('a newer version becomes a pull request, and a second run leaves it as it is', async (t) => {
  const p = await place(t);
  p.publish('zwsm', NEW, '1.10.0');
  p.empty('mtsm');
  const r = await p.run();
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /mtsm: homesm\/mtsm has released no beta and no stable version yet/);
  assert.deepEqual([p.pushed().zwsm.version, p.pushed().zwsm.commit], ['1.10.0', NEW]);
  assert.equal(p.pushed().zwsm.programs['zwsm.exe'].sha256, hash('sha256', `zwsm for exe of ${NEW}`));
  assert.deepEqual([p.pushed().mtsm.version, p.pushed().mtsm.commit], ['1.0.0', OLD]);
  assert.equal(p.git(p.remote, 'log', '--format=%an|%s', 'subsystems').split('\n')[0], 'github-actions[bot]|The packages take zwsm 1.10.0, from their releases');
  assert.equal(p.hub.did.length, 1);
  assert.equal(p.hub.did[0].what, 'create');
  assert.equal(p.hub.did[0].title, 'The packages take zwsm 1.10.0');
  assert.match(p.hub.did[0].body, /\*\*zwsm\*\* 1\.0\.0 to 1\.10\.0: 1 commits, <https:\/\/github\.com\/homesm\/zwsm\/compare\/v1\.0\.0\.\.\.v1\.10\.0>/);
  assert.match(p.hub.did[0].body, /```\nbbbbbbbb A change by @someone\n```/);

  const at = p.git(p.remote, 'rev-parse', 'subsystems');
  p.hub.open = [{ number: 7 }];
  const again = await p.run();
  assert.equal(again.status, 0, again.text);
  assert.match(again.text, /says so already/);
  assert.equal(p.git(p.remote, 'rev-parse', 'subsystems'), at);
  assert.deepEqual([p.hub.did[1].what, p.hub.did[1].number], ['edit', '7']);
});

test('what was merged after the version the lock file names is left alone', async (t) => {
  const p = await place(t);
  p.publish('zwsm', OLD, '1.0.0');
  p.publish('mtsm', OLD, '1.0.0');
  // Builds of later merges, and a beta whose files are not all there yet.
  p.publish('zwsm', NEW, '1.0.1-dev.1');
  p.publish('zwsm', NEWER, '1.0.1-dev.2');
  p.publish('zwsm', NEWER, '1.0.1-beta.1', { draft: true });
  const r = await p.run();
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /zwsm: the lock file names 1\.0\.0, and the newest version is 1\.0\.0/);
  assert.match(r.text, /nothing newer to take over/);
  assert.equal(p.branch(), false);
  assert.deepEqual(p.hub.did, []);
});

test('versions are compared number by number, and an older one is never taken', async (t) => {
  const p = await place(t);
  p.relock((s) => {
    s.zwsm.version = '1.10.0';
    s.mtsm.version = '1.9.3';
  });
  p.publish('zwsm', NEW, '1.9.9');
  p.publish('mtsm', NEW, '1.10.0');
  const r = await p.run();
  assert.equal(r.status, 0, r.text);
  assert.equal(p.pushed().zwsm.version, '1.10.0');
  assert.equal(p.pushed().mtsm.version, '1.10.0');
  assert.equal(p.hub.did[0].title, 'The packages take mtsm 1.10.0');
});

test('betas are taken as they come, and the stable version made of the last one', async (t) => {
  const p = await place(t);
  p.relock((s) => (s.zwsm.version = '0.9.0-beta.2'));
  p.empty('mtsm');
  p.publish('zwsm', OLD, '0.9.0-beta.2');
  p.publish('zwsm', NEW, '0.9.0-beta.10');
  p.publish('zwsm', NEWER, '0.9.1-dev.1');
  let r = await p.run();
  assert.equal(r.status, 0, r.text);
  assert.deepEqual([p.pushed().zwsm.version, p.pushed().zwsm.commit], ['0.9.0-beta.10', NEW]);
  assert.equal(p.hub.did[0].title, 'The packages take zwsm 0.9.0-beta.10');

  // Stable: the same commit under its last number.
  const q = await place(t);
  q.relock((s) => (s.zwsm.version = '0.9.0-beta.2'));
  q.empty('mtsm');
  q.publish('zwsm', OLD, '0.9.0-beta.2');
  q.publish('zwsm', OLD, '0.9.0');
  r = await q.run();
  assert.equal(r.status, 0, r.text);
  assert.deepEqual([q.pushed().zwsm.version, q.pushed().zwsm.commit], ['0.9.0', OLD]);
  assert.match(q.hub.did[0].body, /\*\*zwsm\*\* 0\.9\.0-beta\.2 to 0\.9\.0: <https:\/\/github\.com\/homesm\/zwsm\/releases\/tag\/v0\.9\.0>/);
});

test('a dev build is taken only where the entry says so, and only until the first beta', async (t) => {
  const p = await place(t);
  p.relock((s) => {
    for (const name of ['zwsm', 'mtsm']) s[name].version = '0.1.0-dev.2';
    s.mtsm.dev_until_beta = true;
  });
  for (const name of ['zwsm', 'mtsm']) {
    p.publish(name, OLD, '0.1.0-dev.2');
    p.publish(name, NEW, '0.1.0-dev.10');
  }
  let r = await p.run();
  assert.equal(r.status, 0, r.text);
  assert.match(r.text, /zwsm: homesm\/zwsm has released no beta and no stable version yet/);
  assert.equal(p.pushed().zwsm.version, '0.1.0-dev.2');
  assert.deepEqual([p.pushed().mtsm.version, p.pushed().mtsm.dev_until_beta], ['0.1.0-dev.10', true]);

  // The first beta, made of the very build the lock file names, though a later merge has a higher number.
  const q = await place(t);
  q.relock((s) => Object.assign(s.mtsm, { version: '0.1.0-dev.2', dev_until_beta: true }));
  q.empty('zwsm');
  q.publish('mtsm', OLD, '0.1.0-dev.2');
  q.publish('mtsm', OLD, '0.1.0-beta.1');
  q.publish('mtsm', NEW, '0.1.1-dev.1');
  r = await q.run();
  assert.equal(r.status, 0, r.text);
  assert.equal(q.pushed().mtsm.version, '0.1.0-beta.1');
  assert.equal(Object.hasOwn(q.pushed().mtsm, 'dev_until_beta'), false);

  // The first beta takes the place of any dev build, also where the history was begun anew.
  const e = await place(t);
  e.relock((s) => Object.assign(s.mtsm, { version: '0.1.0-dev.9', dev_until_beta: true }));
  e.empty('zwsm');
  e.publish('mtsm', NEW, '0.1.0-beta.1', { follows: 'diverged' });
  r = await e.run();
  assert.equal(r.status, 0, r.text);
  assert.equal(e.pushed().mtsm.version, '0.1.0-beta.1');
  assert.match(e.hub.did[0].body, /\*\*mtsm\*\* 0\.1\.0-dev\.9 to 0\.1\.0-beta\.1: <https:\/\/github\.com\/homesm\/mtsm\/releases\/tag\/v0\.1\.0-beta\.1>/);
});

test('a version takes the place of a build from a checkout, whatever its commit', async (t) => {
  for (const [commit, options, listed] of [
    // The very commit, built again by GitHub.
    [OLD, { follows: 'identical' }, false],
    // A repository whose first push left its history out: GitHub knows no such commit.
    [NEW, { follows: null }, false],
    [NEW, {}, true],
  ]) {
    const p = await place(t);
    p.relock((s) => {
      delete s.zwsm.version;
      s.zwsm.programs['zwsm.exe'].sha256 = hash('sha256', 'built on a PC');
    });
    p.publish('zwsm', commit, '0.1.0', options);
    if (options.follows === null) delete p.hub.api[`repos/homesm/zwsm/compare/${OLD}...${commit}`];
    p.publish('mtsm', OLD, '1.0.0');
    const r = await p.run();
    assert.equal(r.status, 0, r.text);
    assert.deepEqual([p.pushed().zwsm.version, p.pushed().zwsm.commit], ['0.1.0', commit]);
    assert.equal(p.pushed().zwsm.programs['zwsm.exe'].sha256, hash('sha256', `zwsm for exe of ${commit}`));
    assert.match(p.hub.did[0].body, /\*\*zwsm 0\.1\.0\*\*, in place of a build of `aaaaaaaa` from a checkout: <https:\/\/github\.com\/homesm\/zwsm\/releases\/tag\/v0\.1\.0>/);
    assert.equal(p.hub.did[0].body.includes('A change by @someone'), listed);
  }
});

test('a version that cannot be trusted is left alone, and the other subsystem is still taken over', async (t) => {
  const without = (name, commit, file) => {
    const files = programs(name, commit);
    delete files[file];
    return release(name, commit, '1.1.0', files);
  };
  const cases = [
    [(p) => p.hub.unproven.push('zwsm.riscv64'), {}, /zwsm\.riscv64 of v1\.1\.0 has no provenance/],
    [(p) => p.hub.unproven.push('zwsm/SOURCE'), {}, /SOURCE of v1\.1\.0 has no provenance/],
    [() => {}, { onMain: 'diverged' }, /is not on its main/],
    [() => {}, { content: { ...release('zwsm', NEW, '1.1.0'), 'zwsm.exe': 'changed' } }, /the programs of v1\.1\.0 were not taken/],
    [() => {}, { content: release('zwsm', NEW, '1.2.0') }, /the programs of v1\.1\.0 were not taken/],
    [() => {}, { content: without('zwsm', NEW, 'zwsm.armv7') }, /does not give every package a program/],
    [(p) => (p.hub.api['repos/homesm/zwsm/git/matching-refs/tags/v'][0].sha = NEWER), {}, /is not on its main/],
    [(p) => (p.hub.api['repos/homesm/zwsm/git/matching-refs/tags/v'][0].type = 'tag'), {}, /names no commit/],
    [(p) => delete p.hub.api['repos/homesm/zwsm/releases?per_page=100'], {}, /the releases of homesm\/zwsm cannot be read/],
  ];
  await Promise.all(cases.map(async ([change, options, message]) => {
    const p = await place(t);
    p.publish('zwsm', NEW, '1.1.0', options);
    p.publish('mtsm', NEW, '1.1.0');
    change(p);
    const r = await p.run();
    assert.equal(r.status, 1, r.text);
    assert.match(r.text, /::error::zwsm: /);
    assert.match(r.text, message);
    assert.equal(p.pushed().zwsm.commit, OLD);
    assert.equal(p.pushed().mtsm.commit, NEW);
    assert.equal(p.hub.did[0].title, 'The packages take mtsm 1.1.0');
  }));
});
