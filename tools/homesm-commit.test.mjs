// The test of tools/homesm-commit.mjs, with small repositories made for it:
//   node --test tools/homesm-commit.test.mjs
// Needs Node.js 22 or newer, git, and no package.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const tool = join(dirname(fileURLToPath(import.meta.url)), 'homesm-commit.mjs');
const UNKNOWN = 'ea2627fb0acdac920da5be8bc4d8cfec7f628f36';

const git = (at, ...args) => {
  const r = spawnSync('git', ['-C', at, '-c', 'user.name=test', '-c', 'user.email=', ...args], { encoding: 'utf8' });
  assert.equal(r.status, 0, r.stderr);
  return r.stdout.trim();
};

test('the newest commit of main, or one the repository gives, and no other', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'homesm-commit-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  for (const name of ['homesm', 'checkout', 'notes', 'astray']) mkdirSync(join(dir, name));
  git(join(dir, 'homesm'), 'init', '-q', '-b', 'main');
  const commits = ['first', 'second'].map((text) => {
    git(join(dir, 'homesm'), 'commit', '-q', '--allow-empty', '-m', text);
    return git(join(dir, 'homesm'), 'rev-parse', 'HEAD');
  });
  const file = join(dir, 'checkout', 'homesm-commit');
  writeFileSync(file, `${UNKNOWN}\n`);
  // Started in a working copy whose repository is not there, as in a container.
  writeFileSync(join(dir, 'astray', '.git'), 'gitdir: /nowhere/.git/worktrees/astray\n');
  const call = (...args) => {
    const r = spawnSync(process.execPath, [tool, ...args], { cwd: join(dir, 'astray'), encoding: 'utf8', env: { ...process.env, HOMESM_REPOSITORY: join('..', 'homesm') } });
    return { status: r.status, text: r.stdout + r.stderr };
  };
  const checkout = join('..', 'checkout');

  assert.equal(call(checkout).status, 0);
  assert.equal(readFileSync(file, 'utf8'), `${commits[1]}\n`);
  assert.match(call(checkout).text, /names it already/);
  assert.equal(call('--commit', commits[0], checkout).status, 0);
  assert.equal(readFileSync(file, 'utf8'), `${commits[0]}\n`);

  const unknown = call('--commit', UNKNOWN, checkout);
  assert.equal(unknown.status, 1);
  assert.match(unknown.text, new RegExp(`does not give the commit ${UNKNOWN}`));
  assert.equal(call('--commit', 'main', checkout).status, 1);
  assert.match(call(join('..', 'notes')).text, /has no file homesm-commit/);
  assert.equal(readFileSync(file, 'utf8'), `${commits[0]}\n`);
  assert.equal(call().status, 2);
  assert.equal(call('--all', checkout).status, 2);
});
