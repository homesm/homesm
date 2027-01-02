#!/usr/bin/env node
// What .github/workflows/subsystems.yml runs, on `main`: takes the newer
// betas and stable versions of the subsystems (zeesm, zwsm, mtsm, thsm, tssm)
// into subsystems.lock and opens a pull request with them. What a subsystem
// merged after one is left alone until its next one.
//
//   node .github/subsystems.mjs
//
// For each subsystem of the lock file:
// 1. the newest beta or stable version of its repository (v0.9.0-beta.1,
//    v0.9.0). A subsystem whose entry says `dev_until_beta` is taken as its
//    newest dev build (v0.1.0-dev.4) while it has neither. The tag must name a
//    commit on that repository's `main` that follows the lock file's, or the
//    same one: a beta is made of a dev build, a stable version of a beta;
// 2. its programs into out/<name>/, held against the SHA512SUMS published with
//    them (tools/subsystems.mjs fetch), and their provenance: built by the
//    organisation's shared release workflow, from that repository;
// 3. its entry (tools/subsystems.mjs update), which must give every package a
//    program (check --packages).
// Then one commit on the branch `subsystems`, made from the checkout's commit
// each time, and one pull request.
//
// A subsystem without a version, or whose newest is the lock file's, is left
// alone. An entry without a version names a build from a checkout, which no
// release holds: the newest version takes its place, whatever its commit. One
// that is refused is said and left as it is; the others are still taken over,
// and the run ends with status 1, which tells the maintainers.
//
// Needs Node.js 22 or newer, git, and GitHub's command-line tool with a token
// that may push the branch and open the pull request. For the tests,
// SUBSYSTEMS_FROM and SUBSYSTEMS_REMOTE name stand-ins for the server the
// programs come from and for the repository the branch goes to.
// Tests: node --test .github/subsystems.test.mjs

import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { compareVersions } from '../tools/release/lib.mjs';
import { BETA_TAG, DEV_TAG, STABLE_TAG, github } from './release-plan.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const LOCK = join(root, 'subsystems.lock');
const PACKAGES = 'windows,linux,linux-aarch64,linux-armv7,linux-riscv64,smhub,android-aarch64,android-armv7';
const SIGNER = 'homesm/.github/.github/workflows/release.yml';
const BRANCH = 'subsystems';
const BOT = ['-c', 'user.name=github-actions[bot]', '-c', 'user.email=41898282+github-actions[bot]@users.noreply.github.com'];
// Commits listed in the pull request, for each subsystem.
const MAX_COMMITS = 30;
const MAX_OUTPUT = 32 * 1024 * 1024;

const repository = process.env.GITHUB_REPOSITORY || 'homesm/homesm';
const remote = process.env.SUBSYSTEMS_REMOTE || `${process.env.GITHUB_SERVER_URL || 'https://github.com'}/${repository}`;
const from = process.env.SUBSYSTEMS_FROM ? ['--from', process.env.SUBSYSTEMS_FROM] : [];

const run = (command, args) => {
  const r = spawnSync(command, args, { cwd: root, encoding: 'utf8', maxBuffer: MAX_OUTPUT });
  if (r.error) throw r.error;
  return { ok: r.status === 0, out: r.stdout, err: r.stderr.trim() };
};
const must = (command, args) => {
  const r = run(command, args);
  if (!r.ok) throw new Error(`${command} ${args.slice(0, 3).join(' ')} failed: ${r.err || r.out.trim()}`);
  return r.out;
};
// GitHub's answer to a question, or undefined.
const ask = (path) => {
  const r = run('gh', ['api', path]);
  return r.ok ? JSON.parse(r.out) : undefined;
};
// tools/subsystems.mjs, whose output is part of this run's.
const tool = (...args) => {
  const r = run(process.execPath, [join(root, 'tools', 'subsystems.mjs'), ...args]);
  process.stdout.write(r.out);
  if (r.err) console.error(r.err);
  return r.ok;
};
const short = (commit) => commit.slice(0, 8);
const isDev = (version) => DEV_TAG.test(`v${version}`);

// A reason a subsystem's newest release is not taken over.
class Refusal extends Error {}
const refuse = (message) => {
  throw new Refusal(message);
};

// The newest release a package takes: a beta or a stable version, or a dev
// build where the entry allows one and there is neither. Undefined when there
// is none. The files are complete: the shared release publishes a release with
// them.
const newestOf = (home, devUntilBeta) => {
  const hub = github(home);
  let releases;
  try {
    releases = hub.tags().filter(({ tag }) => [DEV_TAG, BETA_TAG, STABLE_TAG].some((form) => form.test(tag)) && hub.release(tag));
  } catch {
    refuse(`the releases of ${home} cannot be read`);
  }
  releases.sort((a, b) => compareVersions(b.tag.slice(1), a.tag.slice(1)));
  return releases.find(({ tag }) => !DEV_TAG.test(tag)) ?? (devUntilBeta ? releases[0] : undefined);
};

// Takes one subsystem's newest version into the lock file; what moved, or
// undefined when nothing did.
const takeOver = (name, { repository: home, version: have, commit: at, dev_until_beta: devUntilBeta }) => {
  const newest = newestOf(home, devUntilBeta);
  if (!newest) {
    console.log(`${name}: ${home} has released ${devUntilBeta ? 'nothing' : 'no beta and no stable version'} yet`);
    return undefined;
  }
  const { tag, commit: want } = newest;
  const version = tag.slice(1);
  // Numbers tell betas and stable versions apart, and dev builds from each
  // other. A beta takes the place of any dev build.
  const older = have && (isDev(have) === isDev(version) ? compareVersions(version, have) <= 0 : isDev(version));
  if (older) {
    console.log(`${name}: the lock file names ${have}, and the newest version is ${version}`);
    return undefined;
  }
  if (!want) refuse(`the tag ${tag} of ${home} names no commit`);
  if (!['identical', 'behind'].includes(ask(`repos/${home}/compare/main...${want}`)?.status)) refuse(`${tag} of ${home} is not on its main`);
  const between = ask(`repos/${home}/compare/${at}...${want}`);
  const follows = between?.status === 'ahead';

  if (!tool('fetch', ...from, '--version', version, '--commit', want, name)) refuse(`the programs of ${tag} were not taken`);
  const folder = join(root, 'out', name);
  for (const file of readdirSync(folder).filter((f) => f === 'SOURCE' || f.startsWith(`${name}.`))) {
    const proof = run('gh', ['attestation', 'verify', join(folder, file), '--repo', home, '--signer-workflow', SIGNER]);
    if (!proof.ok) refuse(`${file} of ${tag} has no provenance from the organisation's release workflow: ${proof.err}`);
  }
  if (!tool('update', name) || !tool('check', '--packages', PACKAGES, name)) refuse(`${tag} does not give every package a program`);
  const what = `${name} ${version}`;
  const moved = have
    ? `**${name}** ${have} to ${version}: ${follows ? `${between.total_commits} commits, <https://github.com/${home}/compare/v${have}...${tag}>` : `<https://github.com/${home}/releases/tag/${tag}>`}`
    : `**${what}**, in place of a build of \`${short(at)}\` from a checkout: <https://github.com/${home}/releases/tag/${tag}>`;
  if (!follows) return { what, text: `${moved}\n` };
  const subjects = between.commits.slice(-MAX_COMMITS).map((c) => `${short(c.sha)} ${c.commit.message.split('\n')[0].replaceAll('`', '').slice(0, 160)}`);
  // Subjects stand in a code block, where GitHub notifies nobody they name.
  return { what, text: `${moved}\n\n\`\`\`\n${subjects.join('\n')}\n\`\`\`\n` };
};

const main = () => {
  let refused = 0;
  const moved = [];
  for (const [name, entry] of Object.entries(JSON.parse(readFileSync(LOCK, 'utf8')).subsystems)) {
    const before = readFileSync(LOCK, 'utf8');
    try {
      const m = takeOver(name, entry);
      if (m) moved.push(m);
    } catch (e) {
      if (!(e instanceof Refusal)) throw e;
      writeFileSync(LOCK, before);
      refused = 1;
      console.log(`::error::${name}: ${e.message}. Its entry is left as it is.`);
    }
  }
  if (moved.length === 0) {
    console.log('subsystems: nothing newer to take over');
    return refused;
  }

  const what = moved.map((m) => m.what).join(', ');
  // The token stays with GitHub's tool, which git asks for it.
  const git = (...args) => must('git', ['-c', 'credential.helper=!gh auth git-credential', ...args]);
  const there = run('git', ['-c', 'credential.helper=!gh auth git-credential', 'fetch', '--quiet', '--depth', '1', remote, `refs/heads/${BRANCH}`]);
  if (there.ok && run('git', ['diff', '--quiet', 'FETCH_HEAD', '--', 'subsystems.lock']).ok) {
    console.log(`subsystems: the branch ${BRANCH} says so already`);
  } else {
    git('checkout', '--quiet', '-B', BRANCH);
    git(...BOT, 'commit', '--quiet', '-m', `The packages take ${what}, from their releases`, '--', 'subsystems.lock');
    git('push', '--quiet', '--force', remote, `HEAD:refs/heads/${BRANCH}`);
  }

  const title = `The packages take ${what}`;
  const work = mkdtempSync(join(tmpdir(), 'homesm-subsystems-'));
  try {
    const body = join(work, 'body');
    writeFileSync(body, `subsystems.lock, written by the workflow \`subsystems\`. Every program was held against the sums and the provenance published with it.\n\n${moved.map((m) => m.text).join('\n')}`);
    const open = JSON.parse(must('gh', ['pr', 'list', '--repo', repository, '--head', BRANCH, '--base', 'main', '--state', 'open', '--json', 'number']));
    if (open.length) must('gh', ['api', `repos/${repository}/pulls/${open[0].number}`, '--method', 'PATCH', '--silent', '-f', `title=${title}`, '-F', `body=@${body}`]);
    else must('gh', ['pr', 'create', '--repo', repository, '--head', BRANCH, '--base', 'main', '--title', title, '--body-file', body]);
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  console.log(`subsystems: ${title}`);
  return refused;
};

process.exitCode = main();
