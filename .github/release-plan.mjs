#!/usr/bin/env node
// Decides what the release workflow builds next and under which number, and
// makes the tag: the first job of .github/workflows/release.yml. Nobody types
// a number, neither a person nor an agent.
//
//   dev      a merge to main whose check has passed: 1.0.0-dev.1, then
//            dev.2. Once 1.0.0 has a beta or is released, merges are of the
//            next patch, 1.0.1-dev.1, so that they come after it.
//   beta     somebody asked for a beta: 1.0.0-beta.1, then beta.2, of the
//            newest build on dev.
//   stable   somebody asked for a stable release: 1.0.0, of the newest beta
//            that is not released as stable yet, or, where none waits, of the
//            newest build on dev. An open issue with the label
//            "blocks-release" holds it back.
//
// Whoever asks may name the build a beta or a stable release is made of. Its
// commit is built once more under the new number. A request that cannot be met
// fails, and says why.
//
// The version in Cargo.toml is the one the work is on its way to. All else is
// read from GitHub's tags and releases; nothing is kept in between, so a run
// that failed is made good by starting it again: a tag without a release is
// built again under the same number.
//
// docs/development/ci.md, "The numbers"
import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { parseArgs } from 'node:util';
import { compareVersions, isMain } from '../tools/release/lib.mjs';

const usage = `
node .github/release-plan.mjs dev --commit <commit>
node .github/release-plan.mjs beta|stable [--commit <the build it is made of: its commit, or its number on dev or beta>]
    --dry-run   say what would be released, and make no tag
    GITHUB_REPOSITORY names the repository. With GITHUB_OUTPUT set, tag,
    commit, channel and previous, the release before it on its channel, are
    written there; without a release they are empty.
`;

const BLOCKING_LABEL = 'blocks-release';
export const DEV_TAG = /^v[0-9]+\.[0-9]+\.[0-9]+-dev\.[1-9][0-9]*$/;
export const BETA_TAG = /^v[0-9]+\.[0-9]+\.[0-9]+-beta\.[1-9][0-9]*$/;
export const STABLE_TAG = /^v[0-9]+\.[0-9]+\.[0-9]+$/;

const numberOf = (tag) => tag.slice(1);
const versionOf = (tag) => numberOf(tag).split('-')[0];
const highest = (tags) => tags.toSorted((a, b) => compareVersions(numberOf(b.tag), numberOf(a.tag)))[0];

/** The next of the numbers that count up behind a version: v1.0.0-beta.3 after beta.2. */
function nextTag(tags, form, version, stage) {
  const last = highest(tags.filter((t) => form.test(t.tag) && versionOf(t.tag) === version));
  return `v${version}-${stage}.${last ? Number(last.tag.split('.').at(-1)) + 1 : 1}`;
}

/** The version a merge's number begins with: the source's, or the next patch once the source's has a beta or is released. */
export function versionForMerges(source, tags) {
  if (!tags.some(({ tag }) => (BETA_TAG.test(tag) || STABLE_TAG.test(tag)) && versionOf(tag) === source)) return source;
  const [major, minor, patch] = source.split('.').map(Number);
  return `${major}.${minor}.${patch + 1}`;
}

class Refused extends Error {}
const refuse = (why) => {
  throw new Refused(why);
};

/** The build of a commit whose check has passed, which somebody named by its number or its commit. */
function named(builds, what) {
  const asked = what.replace(/^v(?=\d)/, '');
  const found = builds.filter((t) => numberOf(t.tag) === asked || (/^[0-9a-f]{7,40}$/.test(asked) && t.commit?.startsWith(asked)));
  return highest(found) ?? refuse(`${what} is no build on dev and no beta: a release is made of a commit whose check has passed on main`);
}

/** A beta or a stable release, which somebody asked for. */
function asked(stage, { hub, commit: what }) {
  const tags = hub.tags();
  const stable = stage === 'stable';
  const released = (...forms) => tags.filter((t) => forms.some((form) => form.test(t.tag)) && hub.release(t.tag));
  // The newest beta waits for its stable release until that one is published.
  const newest = highest([...tags.filter((t) => BETA_TAG.test(t.tag)), ...released(STABLE_TAG)]);
  const waiting = stable && newest && BETA_TAG.test(newest.tag) ? newest : undefined;
  if (!what && waiting && !hub.release(waiting.tag)) refuse(`${waiting.tag} is not published yet: wait for it, or name another build`);
  const build = what ? named(tags.filter((t) => DEV_TAG.test(t.tag) || BETA_TAG.test(t.tag)), what) : (waiting ?? highest(released(DEV_TAG)) ?? refuse('there is no build on dev yet'));
  const { commit } = build;
  if (!commit) refuse(`${build.tag} is an annotated tag, which this workflow does not make`);

  const version = hub.versionAt(commit);
  const itself = tags.find((t) => t.tag === `v${version}`);
  if (itself && hub.release(itself.tag)) {
    if (stable && itself.commit === commit) return { nothing: `${itself.tag} is this build already` };
    refuse(`${version} is released already: raise the version in Cargo.toml first`);
  }
  if (itself && !(stable && itself.commit === commit)) refuse(`${itself.tag} is begun already, of the commit ${itself.commit}: release that one as stable, or raise the version in Cargo.toml`);
  const out = highest(tags.filter((t) => BETA_TAG.test(t.tag) || STABLE_TAG.test(t.tag)));
  if (out && compareVersions(version, versionOf(out.tag)) < 0) refuse(`${numberOf(out.tag)} is out: ${version} would be the lower number, and nobody would be offered it`);
  const last = highest(tags.filter((t) => BETA_TAG.test(t.tag) && versionOf(t.tag) === version));
  if (last && last.commit !== commit && !hub.isAhead(last.commit, commit)) refuse(`${build.tag} is not later than ${last.tag}: a release takes nothing back`);

  if (stable) {
    const blocking = hub.blocking();
    if (blocking.length > 0) refuse(`${version} is not released: an open issue carries the label ${BLOCKING_LABEL} (${blocking.map((n) => `#${n}`).join(', ')})`);
    return { tag: `v${version}`, commit, isNew: !itself };
  }
  if (last?.commit === commit) return hub.release(last.tag) ? { nothing: `${last.tag} is this build already` } : { ...last, isNew: false };
  return { tag: nextTag(tags, BETA_TAG, version, 'beta'), commit, isNew: true };
}

/** The release to build, `{ tag, commit, isNew }`, or `{ nothing: why }`. */
export const plans = {
  dev({ hub, commit }) {
    const tags = hub.tags();
    const own = highest(tags.filter((t) => DEV_TAG.test(t.tag) && t.commit === commit));
    if (own) return hub.release(own.tag) ? { nothing: `${own.tag} is released already` } : { ...own, isNew: false };
    // A check that ended after a later merge's: its commit would have the higher number and be the older code.
    const last = highest(tags.filter((t) => DEV_TAG.test(t.tag) && t.commit));
    if (last && hub.isAhead(commit, last.commit)) return { nothing: `${last.tag} is of a later merge` };
    return { tag: nextTag(tags, DEV_TAG, versionForMerges(hub.versionAt(commit), tags), 'dev'), commit, isNew: true };
  },
  beta: (given) => asked('beta', given),
  stable: (given) => asked('stable', given),
};

/** The tag of the release a channel offers now: the notes of the next one tell what came after it. */
export function previousOn(channel, hub) {
  const forms = { dev: [DEV_TAG], beta: [BETA_TAG, STABLE_TAG], stable: [STABLE_TAG] }[channel];
  return highest(hub.tags().filter((t) => forms.some((form) => form.test(t.tag)) && hub.release(t.tag)))?.tag ?? '';
}

/** GitHub, through its command line. */
export function github(repository) {
  const gh = (...args) => execFileSync('gh', args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] }).trim();
  const lines = (text) => text.split('\n').filter(Boolean).map((line) => JSON.parse(line));
  const madeAt = (commit) => Date.parse(gh('api', `repos/${repository}/commits/${commit}`, '--jq', '.commit.committer.date'));
  let tags;
  let releases;
  return {
    /** Every tag that begins with v. One that is annotated names a tag, not a commit, and none of ours is. */
    tags: () =>
      (tags ??= lines(gh('api', '--paginate', `repos/${repository}/git/matching-refs/tags/v`, '--jq', '.[] | {tag: (.ref | sub("^refs/tags/"; "")), type: .object.type, sha: .object.sha} | tojson'))
        .map(({ tag, type, sha }) => ({ tag, commit: type === 'commit' ? sha : undefined }))),
    /** The published release of a tag. */
    release: (tag) =>
      (releases ??= lines(gh('api', '--paginate', `repos/${repository}/releases?per_page=100`, '--jq', '.[] | {tag: .tag_name, draft} | tojson')).filter((r) => !r.draft))
        .find((r) => r.tag === tag),
    versionAt(commit) {
      const text = gh('api', '-H', 'Accept: application/vnd.github.raw+json', `repos/${repository}/contents/Cargo.toml?ref=${commit}`);
      const version = /^version = "([0-9]+\.[0-9]+\.[0-9]+)"$/m.exec(text)?.[1];
      return version ?? refuse(`Cargo.toml of ${commit} has no version of the form 1.0.0`);
    },
    /** Whether a commit was made after another one. Their dates say so, which holds for a history that was begun anew as well. */
    isAhead: (from, to) => madeAt(to) > madeAt(from),
    blocking: () => JSON.parse(gh('issue', 'list', '--repo', repository, '--state', 'open', '--label', BLOCKING_LABEL, '--limit', '20', '--json', 'number')).map((i) => i.number),
    makeTag: (tag, commit) => gh('api', `repos/${repository}/git/refs`, '--method', 'POST', '--silent', '-f', `ref=refs/tags/${tag}`, '-f', `sha=${commit}`),
  };
}

if (isMain(import.meta)) {
  try {
    const { values, positionals } = parseArgs({ allowPositionals: true, options: { commit: { type: 'string' }, 'dry-run': { type: 'boolean', default: false } } });
    const [channel] = positionals;
    const { GITHUB_REPOSITORY: repository, GITHUB_OUTPUT: output, GITHUB_STEP_SUMMARY: summary } = process.env;
    if (positionals.length !== 1 || !Object.hasOwn(plans, channel) || !repository || (channel === 'dev' && !/^[0-9a-f]{40}$/.test(values.commit ?? ''))) throw new Error(`what to release and GITHUB_REPOSITORY are needed\n${usage}`);
    const hub = github(repository);
    const { tag = '', commit = '', isNew, nothing } = plans[channel]({ hub, commit: values.commit || undefined });
    const release = tag && !values['dry-run'];
    const previous = previousOn(channel, hub);
    if (release && isNew) hub.makeTag(tag, commit);
    const said = nothing ? `${channel}: nothing to release; ${nothing}.` : `${channel}: ${tag} of ${commit}${release ? '' : ' (a dry run: no tag is made)'}`;
    console.log(said);
    if (summary) appendFileSync(summary, `${said}\n`);
    if (output) appendFileSync(output, `tag=${release ? tag : ''}\ncommit=${release ? commit : ''}\nchannel=${release ? channel : ''}\nprevious=${release ? previous : ''}\n`);
  } catch (error) {
    console.error(`::error::${error instanceof Refused ? '' : 'release-plan.mjs: '}${error.message}`);
    process.exitCode = 1;
  }
}
