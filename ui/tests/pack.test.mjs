// The UI as it is shipped (scripts/pack.mjs): one file a language with every
// text in it, and a compressed copy of everything else.
import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { gunzipSync } from 'node:zlib';
import { pack } from '../scripts/pack.mjs';

test('a language is one file, from which each of its texts is read', () => {
  const dir = mkdtempSync(join(tmpdir(), 'homesm-pack-'));
  try {
    const texts = join(dir, 'assets', 'texts');
    const files = { 'main-abcd1234.json': '{"a":"Übersicht"}', 'pages.Energy-xyz98765.json': '{"b":"Енергія"}' };
    mkdirSync(join(texts, 'de'), { recursive: true });
    for (const [name, said] of Object.entries(files)) writeFileSync(join(texts, 'de', name), said);
    writeFileSync(join(dir, 'index.html'), '<!doctype html>');
    writeFileSync(join(dir, 'assets', 'icon.png'), 'png');
    pack(dir);
    assert.ok(!existsSync(join(texts, 'de')));
    const packed = readFileSync(join(texts, 'de.pack'));
    const start = packed.indexOf('\n') + 1;
    const index = JSON.parse(packed.subarray(0, start).toString());
    assert.deepEqual(Object.keys(index), Object.keys(files));
    for (const [name, [at, length]] of Object.entries(index)) assert.equal(gunzipSync(packed.subarray(start + at, start + at + length)).toString(), files[name]);
    assert.equal(gunzipSync(readFileSync(join(dir, 'index.html.gz'))).toString(), '<!doctype html>');
    assert.ok(!existsSync(join(dir, 'assets', 'icon.png.gz')));
  } finally {
    rmSync(dir, { recursive: true });
  }
});
