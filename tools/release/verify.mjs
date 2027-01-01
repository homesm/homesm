#!/usr/bin/env node
// Reads a channel file or a release record as a home reads a channel file, and
// says what it holds (docs/contracts/update-files.md).
import { readFileSync } from 'node:fs';
import { CHANNELS, Fail, KINDS, isMain, main, read, sourcesOf } from './lib.mjs';

const usage = `
node tools/release/verify.mjs --file <file> [--kind channel|release] [--channel dev|beta|stable] [--place <https address>] [--print]

    Exit code 0 when a home would read the file: it is one JSON object within
    its size, of the kind and channel asked for, with every field of its kind
    within its limits, and every file it names is HomeSM's own. --place names
    the address the files lie below when that is not HomeSM's repository.
    --print writes the document itself. Exit code 1 with the reason otherwise,
    in one line that begins with the home's word for it.
`;

/** One line about a document. */
export function describe(d) {
  return `${d.kind === 'channel' ? `channel ${d.channel}:` : 'release'} ${d.version} build ${d.build}, ${d.files.length} file(s)`;
}

if (isMain(import.meta))
  main(
    usage,
    {
      file: { type: 'string' },
      kind: { type: 'string' },
      channel: { type: 'string' },
      place: { type: 'string' },
      print: { type: 'boolean' },
    },
    (v) => {
      if (!v.file) throw new Fail('malformed', '--file is needed');
      if (v.kind !== undefined && !KINDS.includes(v.kind)) throw new Fail('malformed', `--kind is one of ${KINDS.join(', ')}`);
      if (v.channel !== undefined && !CHANNELS.includes(v.channel)) throw new Fail('malformed', `--channel is one of ${CHANNELS.join(', ')}`);
      const document = read(readFileSync(v.file), { kind: v.kind ?? (v.channel ? 'channel' : undefined), channel: v.channel, from: sourcesOf(v.place) });
      return v.print ? JSON.stringify(document, null, 2) : `OK ${describe(document)}`;
    },
  );
