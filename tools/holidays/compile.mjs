#!/usr/bin/env node
// Compiles the countries' files (holidays/<CC>.toml, holidays/school/<CC>.toml)
// into what the crate homesm-holidays builds in and tests:
//
//   node tools/holidays/compile.mjs           writes them
//   node tools/holidays/compile.mjs --check   writes nothing, and fails when
//                                             they are not what the files give
//
//   crates/homesm-holidays/data/<CC>.json                 the compiled document
//                                                         (docs/contracts/holidays.md)
//   crates/homesm-holidays/tests/vectors/<CC>.tests.json  its test vectors, and
//       each area's SHA-256 of the days the engine gives it from 1990 to 2100
//       (holidays.mjs, engineLines): the crate's engine must give the same
//   .../data/school/, .../tests/vectors/school/           the school holidays',
//       their vectors being each area's SHA-256 of its periods (schoolLines)
//
// Every file is checked first; a problem stops it, and nothing is written.
// Needs Node.js 24 and the packages of tools/contracts (npm ci there).
//
// Exits 0 when written or the same, 1 with the problems, 2 when it was called wrongly.

import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { DIGEST_YEARS, digestsOf, readAll, repoRoot } from './holidays.mjs';

const args = process.argv.slice(2);
if (args.length > 1 || (args.length && args[0] !== '--check')) {
  console.error('usage: node tools/holidays/compile.mjs [--check]');
  process.exit(2);
}
const check = args.length === 1;
const fail = (title, lines) => {
  console.error(title);
  for (const l of lines) console.error(`  ${l}`);
  process.exit(1);
};

const DATA = 'crates/homesm-holidays/data';
const VECTORS = 'crates/homesm-holidays/tests/vectors';
const folders = [
  { from: 'holidays', data: DATA, vectors: VECTORS },
  { from: 'holidays/school', data: `${DATA}/school`, vectors: `${VECTORS}/school` },
];
const wanted = new Map();
const problems = [];
const counts = [];
for (const f of folders) {
  const read = readAll(f.from);
  problems.push(...read.problems);
  counts.push(read.all.length);
  for (const { country, doc, tests } of read.all) {
    wanted.set(`${f.data}/${country}.json`, `${JSON.stringify(doc)}\n`);
    const vectors = doc.kind === 'school_holidays' ? { format: 1, country } : { ...tests, digest_years: DIGEST_YEARS };
    wanted.set(`${f.vectors}/${country}.tests.json`, `${JSON.stringify({ ...vectors, digests: digestsOf(doc) })}\n`);
  }
}
if (problems.length) fail(`Holidays: ${problems.length} problem(s)`, problems);

const here = folders
  .flatMap((f) => [f.data, f.vectors])
  .filter((dir) => existsSync(join(repoRoot, dir)))
  .flatMap((dir) => readdirSync(join(repoRoot, dir)).filter((n) => n.endsWith('.json')).map((n) => `${dir}/${n}`));
const changed = [...wanted].filter(([path, text]) => !here.includes(path) || readFileSync(join(repoRoot, path), 'utf8') !== text).map(([path]) => path);
const gone = here.filter((path) => !wanted.has(path));
const what = `${counts[0]} countries' public holidays and ${counts[1]} countries' school holidays`;
if (check) {
  if (changed.length || gone.length) fail('Holidays: not what the files in holidays/ give; run node tools/holidays/compile.mjs and commit it:', [...changed, ...gone.map((p) => `${p} (no file gives it)`)]);
  console.log(`Holidays: the compiled data is that of ${what}`);
} else {
  for (const f of folders) for (const dir of [f.data, f.vectors]) mkdirSync(join(repoRoot, dir), { recursive: true });
  for (const path of changed) writeFileSync(join(repoRoot, path), wanted.get(path));
  for (const path of gone) rmSync(join(repoRoot, path));
  console.log(`Holidays: ${what}; ${changed.length} file(s) written, ${gone.length} removed`);
}
