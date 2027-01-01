// Every custom property the styles read is one that is set somewhere: a name
// that is not quietly gives way to its fallback, which no theme follows.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';

const src = new URL('../src/', import.meta.url);

test('the styles read no custom property that nothing sets', () => {
  const files = readdirSync(src, { recursive: true }).map(String).filter((f) => /\.(css|tsx?)$/.test(f) && !f.endsWith('.d.ts'));
  const all = files.map((f) => [f, readFileSync(new URL(f.replaceAll('\\', '/'), src), 'utf8')]);
  // In a style, in an element's style, or by the page's code (`setProperty('--banner-h', …)`).
  const set = new Set(all.flatMap(([, s]) => [...s.matchAll(/(--[a-z][\w-]*)['"]?\]?\s*:|setProperty\('(--[a-z][\w-]*)'/g)].map((m) => m[1] ?? m[2])));
  const unset = all.flatMap(([f, s]) => [...s.matchAll(/var\((--[a-z][\w-]*)(?![\w-]|\$)/g)].filter((m) => !set.has(m[1])).map((m) => `${f}: ${m[1]}`));
  assert.deepEqual(unset, []);
});
