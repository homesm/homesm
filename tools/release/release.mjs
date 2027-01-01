#!/usr/bin/env node
// Makes a release from a folder of built files: SHA512SUMS, the release
// document and the dev channel document (docs/development/release.md).
import { readdirSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { Fail, fileText, isMain, main, nowSeconds, numberOf, platformOf, sha512File, sourcesOf } from './lib.mjs';

const usage = `
node tools/release/release.mjs --files <folder> --version <x.y.z> --build <commit> --base-url <https address> --notes <https address>
                               [--place <https address>] [--out <folder>] [--now <seconds>]

    Reads every file of <folder> (as packaging/dist.sh leaves out/dist) and
    writes into --out (the same folder when left out):
      SHA512SUMS     every file's SHA-512, as sha512sum writes and checks it
      release.json   the release document: every file, its address under
                     --base-url, its checksum and size
      dev.json       the channel document of the dev channel, one file for
                     each platform
    --build is the commit the files were built from (HOMESM_COMMIT when left
    out). --now sets the time written into the documents. Both are read as a
    home reads them before anything is written: a file whose address does not
    lie in HomeSM's own repository is refused, unless --place names the address
    the files lie below, for a home or a server that reads its channel files
    there.
`;

/** The files this tool and promote.mjs write, which are never part of a release. */
const OWN = new Set(['SHA512SUMS', 'release.json', 'dev.json', 'beta.json', 'stable.json']);

/**
 * The release of the files in `folder`: the text of SHA512SUMS and the two
 * documents.
 */
export function describeRelease({ folder, version, build, baseUrl, notes, now }) {
  const base = baseUrl.replace(/\/+$/, '');
  const names = readdirSync(folder)
    .filter((name) => !OWN.has(name) && statSync(join(folder, name)).isFile())
    .sort();
  if (names.length === 0) throw new Fail('document', `${folder} holds no file`);
  const files = names.map((name) => {
    const { sha512, size } = sha512File(join(folder, name));
    const platform = platformOf(name);
    const url = `${base}/${encodeURIComponent(name)}`;
    return platform ? { name, platform, url, sha512, size } : { name, url, sha512, size };
  });
  const installable = files.filter((f) => f.platform);
  if (installable.length === 0) throw new Fail('document', `${folder} holds no file a platform installs`);
  const release = { kind: 'release', version, build, made: now, notes, files };
  const channel = {
    kind: 'channel',
    channel: 'dev',
    version,
    build,
    // The release document's time: every channel document of this build carries it.
    made: now,
    released: now,
    issued: now,
    notes,
    files: installable.map(({ platform, url, sha512, size }) => ({ platform, url, sha512, size })),
  };
  const sums = files.map((f) => `${f.sha512}  ${f.name}\n`).join('');
  return { sums, release, channel };
}

if (isMain(import.meta))
  main(
    usage,
    {
      files: { type: 'string' },
      version: { type: 'string' },
      build: { type: 'string' },
      'base-url': { type: 'string' },
      notes: { type: 'string' },
      place: { type: 'string' },
      out: { type: 'string' },
      now: { type: 'string' },
    },
    (v) => {
      const build = v.build ?? process.env.HOMESM_COMMIT;
      if (!v.files || !v.version || !build || !v['base-url'] || !v.notes)
        throw new Fail('malformed', '--files, --version, --build, --base-url and --notes are needed');
      const now = numberOf(v.now, '--now') ?? nowSeconds();
      const { sums, release, channel } = describeRelease({
        folder: v.files,
        version: v.version,
        build,
        baseUrl: v['base-url'],
        notes: v.notes,
        now,
      });
      // Both are made and read before anything is written: a refusal leaves no half release behind.
      const from = sourcesOf(v.place);
      const releaseFile = fileText(release, { from, now });
      const channelFile = fileText(channel, { from, now });
      const out = v.out ?? v.files;
      writeFileSync(join(out, 'SHA512SUMS'), sums);
      writeFileSync(join(out, 'release.json'), releaseFile);
      writeFileSync(join(out, 'dev.json'), channelFile);
      return `${out}: SHA512SUMS (${release.files.length} file(s)), release.json, dev.json (${channel.files.map((f) => f.platform).join(', ')})`;
    },
  );
