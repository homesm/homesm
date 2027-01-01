#!/usr/bin/env node
// Moves homesm-remote-link, which is built with HomeSM's source, to a commit of
// HomeSM: the one its file homesm-commit names. The page is
// docs/development/ci.md, "Moving Remote Link to a commit of HomeSM".
//
//   node tools/homesm-commit.mjs [--commit <40 digits>] <checkout>
//       Without --commit, the newest commit of HomeSM's main on GitHub. With
//       it, that commit, once GitHub has given it: a commit that is only on
//       this machine is refused, because no build there could fetch it. It
//       writes homesm-commit and commits nothing.
//
// HOMESM_REPOSITORY names another place than GitHub to ask, as in
// homesm-remote-link's own tools/homesm.sh.
//
// Exit status: 0 done, 1 a refusal, 2 a call it cannot read.
// Needs Node.js 22 or newer, git, and no package.

import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const HOMESM = 'https://github.com/homesm/homesm.git';
const COMMIT = /^[0-9a-f]{40}$/;

class Refused extends Error {}

/**
 * The commit to move to: the newest of HomeSM's main, or the one asked for when the repository has
 * it. git is asked from an empty repository, so nothing set in the folder this was started in counts.
 */
function theCommit(asked, place = process.env.HOMESM_REPOSITORY || HOMESM) {
  if (asked !== undefined && !COMMIT.test(asked)) throw new Refused(`${asked} is no commit of 40 hexadecimal digits`);
  const from = existsSync(place) ? resolve(place) : place;
  const folder = mkdtempSync(join(tmpdir(), 'homesm-commit-'));
  const git = (...args) => {
    const r = spawnSync('git', args, { cwd: folder, encoding: 'utf8' });
    return { status: r.error ? null : r.status, out: r.stdout ?? '', said: (r.error?.message ?? r.stderr ?? '').trim() };
  };
  try {
    git('init', '-q', '--bare', '.');
    if (asked === undefined) {
      const r = git('ls-remote', '--exit-code', from, 'refs/heads/main');
      const commit = r.out.split(/\s/)[0];
      if (r.status !== 0 || !COMMIT.test(commit)) throw new Refused(`${from} names no commit for main: ${r.said || 'it has no branch main'}`);
      return commit;
    }
    const r = git('fetch', '-q', '--depth', '1', '--filter=tree:0', from, asked);
    if (r.status !== 0) throw new Refused(`${from} does not give the commit ${asked}: ${r.said}`);
    return asked;
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}

function main(args) {
  const asked = args[0] === '--commit' ? args[1] : undefined;
  const [checkout, ...more] = args[0] === '--commit' ? args.slice(2) : args;
  if (!checkout || checkout.startsWith('-') || more.length > 0) {
    console.error('node tools/homesm-commit.mjs [--commit <40 digits>] <checkout>');
    return 2;
  }
  const file = join(checkout, 'homesm-commit');
  if (!existsSync(file)) throw new Refused(`${checkout} has no file homesm-commit`);
  const commit = theCommit(asked);
  const named = readFileSync(file, 'utf8').trim() === commit;
  if (!named) writeFileSync(file, `${commit}\n`);
  console.log(`homesm-commit ${named ? 'names it already:' : 'now names'} ${commit}`);
  return 0;
}

try {
  process.exitCode = main(process.argv.slice(2));
} catch (error) {
  if (!(error instanceof Refused)) throw error;
  console.error(`homesm-commit: ${error.message}`);
  process.exitCode = 1;
}
