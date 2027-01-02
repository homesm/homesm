#!/usr/bin/env node
// Offers a release on a later channel: beta or stable. Nothing is built: the
// new channel document points at the same files
// (docs/development/release.md).
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import {
  CHANNELS, Fail, checkChannel, checkNotOlder, checkRelease, fileText, isMain, iso, main, nowSeconds, numberOf, read, sameBuild, sha512File, sourcesOf,
} from './lib.mjs';

const usage = `
node tools/release/promote.mjs --from <channel file> --to beta|stable --release <release.json> --out <file>
                               (--current <channel file> | --first)
                               [--files <folder>] [--place <https address>] [--now <seconds>]

    Writes the channel document of --to with the release that --from offers.
    --to is a channel after --from's: beta or stable from dev, stable from
    beta.
    --current is the document --to offers now; left out, it is --out when
    that file exists. --first says that the channel offers nothing yet.
    Every input file is read as a home reads it; --place names the address
    the files lie below when it is not HomeSM's own repository. It refuses
    when the channel document and the release document disagree about a file or
    about when the build was made; with --files, when a file in that folder has
    another checksum or size; and when --to already offers a higher version, or
    a build of the same version that was made later.
`;

/**
 * The channel document of `to` for the release `from` offers. `current` is
 * the document the channel offers now, left out when it offers nothing.
 * Throws when the step is not one a release takes, when a file differs from
 * the release document or from the file in `folder`, or when a home on the
 * channel would have to go back for this release.
 */
export function promote({ from, release, to, now, folder, current }) {
  checkChannel(from);
  checkRelease(release);
  const at = CHANNELS.indexOf(from.channel);
  const next = CHANNELS.indexOf(to);
  if (next < 0) throw new Fail('channel', `--to is one of ${CHANNELS.join(', ')}`);
  if (next <= at) throw new Fail('channel', `a release moves from ${from.channel} to a later channel, not to ${to}`);
  if (release.version !== from.version || !sameBuild(release.build, from.build))
    throw new Fail('document', `the release document is of ${release.version} build ${release.build}, the channel offers ${from.version} build ${from.build}`);
  if (release.made !== from.made)
    throw new Fail('document', `the release document says the build was made at ${iso(release.made)}, the channel document at ${iso(from.made)}`);
  for (const f of from.files) {
    const built = release.files.find((r) => r.platform === f.platform);
    if (!built) throw new Fail('document', `the release document has no file for ${f.platform}`);
    if (built.sha512 !== f.sha512 || built.size !== f.size)
      throw new Fail('checksum', `${f.platform}: the channel names another file than the release document (checksum or size differs)`);
    if (built.url !== f.url) throw new Fail('document', `${f.platform}: the channel names another address than the release document`);
    if (folder) {
      const file = join(folder, built.name);
      if (!existsSync(file)) throw new Fail('checksum', `${built.name} is not in ${folder}`);
      const { sha512, size } = sha512File(file);
      if (sha512 !== f.sha512 || size !== f.size) throw new Fail('checksum', `${built.name} in ${folder} is not the file that was released (checksum or size differs)`);
    }
  }
  if (current) {
    checkChannel(current, { reading: true });
    if (current.channel !== to) throw new Fail('channel', `--current is the document of ${current.channel}, not of ${to}`);
    checkNotOlder(from, current);
  }
  // made stays: it is the build's own time, the same on every channel, and homes order builds by it.
  return { ...from, channel: to, released: now, issued: now };
}

if (isMain(import.meta))
  main(
    usage,
    {
      from: { type: 'string' },
      to: { type: 'string' },
      release: { type: 'string' },
      out: { type: 'string' },
      current: { type: 'string' },
      first: { type: 'boolean' },
      files: { type: 'string' },
      place: { type: 'string' },
      now: { type: 'string' },
    },
    (v) => {
      if (!v.from || !v.to || !v.release || !v.out) throw new Fail('malformed', '--from, --to, --release and --out are needed');
      const now = numberOf(v.now, '--now') ?? nowSeconds();
      const places = sourcesOf(v.place);
      const from = read(readFileSync(v.from), { kind: 'channel', from: places });
      const release = read(readFileSync(v.release), { kind: 'release', from: places });
      // What the channel offers now: named, or the file about to be replaced.
      const currentFile = v.current ?? (existsSync(v.out) ? v.out : undefined);
      if (v.first && currentFile) throw new Fail('malformed', `--first says that ${v.to} offers nothing yet, but ${currentFile} is what it offers`);
      if (!v.first && !currentFile)
        throw new Fail('malformed', `say what ${v.to} offers now: --current <its channel file>, or --first when it offers nothing yet`);
      const current = currentFile ? read(readFileSync(currentFile), { kind: 'channel', from: places }) : undefined;
      const channel = promote({
        from,
        release,
        to: v.to,
        now,
        folder: v.files,
        current,
      });
      writeFileSync(v.out, fileText(channel, { from: places, now }));
      return `${v.out}: ${channel.channel} offers ${channel.version} build ${channel.build} (from ${basename(v.from)})`;
    },
  );
