#!/usr/bin/env node
// What `cargo deny --format json check advisories` said of one checkout, a line for each crate and
// advisory (tools/neighbour-advisories.sh, which runs it):
//
//   node tools/neighbour-advisories.mjs <every feature's output> <the module's output>
//
// Exits 1 when cargo deny said no summary for every feature: the checkout could not be looked at.
import { readFileSync } from 'node:fs';

const [all, module] = process.argv.slice(2).map((f) =>
  readFileSync(f, 'utf8')
    .split('\n')
    .filter((l) => l.startsWith('{'))
    .map((l) => JSON.parse(l)),
);
if (!all.some((m) => m.type === 'summary')) {
  process.stderr.write(readFileSync(process.argv[2], 'utf8').slice(-2000));
  console.error('cargo deny could not look at this checkout');
  process.exit(1);
}
const found = (messages) => {
  const rows = new Map();
  for (const { type, fields } of messages) {
    if (type !== 'diagnostic' || !fields.graphs?.length) continue;
    for (const { Krate: crate } of fields.graphs) {
      const id = fields.advisory?.id ?? fields.code;
      const fix = (fields.notes ?? []).find((n) => n.startsWith('Solution: '))?.slice('Solution: '.length).split('\n')[0];
      rows.set(`${id} ${crate.name} ${crate.version}`, {
        what: [fields.code, fields.advisory?.id].filter(Boolean).join('  '),
        crate: `${crate.name} ${crate.version}`,
        title: fields.advisory?.title ?? 'this version was taken back',
        fix,
      });
    }
  }
  return rows;
};
const shipped = found(module);
const rows = [...found(all)];
for (const [key, r] of rows) {
  console.log(`${shipped.has(key) ? 'shipped  ' : 'elsewhere'}  ${r.what}  ${r.crate}: ${r.title}${r.fix ? ` (${r.fix})` : ''}`);
}
console.log(rows.length === 0 ? 'nothing known' : `${rows.length} found, ${rows.filter(([k]) => shipped.has(k)).length} of them in what HomeSM ships`);
