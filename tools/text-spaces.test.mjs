// The check of runs of spaces in texts (text-spaces.mjs): five texts that broke in a merge
// are found as they were written, and so is a literal that goes on to the
// next line without its backslash; what is meant, or not a text, is not.
//   node --test tools/text-spaces.test.mjs
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { MARK, literals, runs } from './text-spaces.mjs';

const pad = (n) => ' '.repeat(n);

// As 7c4e56a4 found them: each line went on without its backslash.
const FAULTS = [
  `            let intro = "A built-in description. Change it, then answer to check it; saving it keeps your own copy, \\n${pad(25)}which is used instead.";`,
  `                    "Devices and bridges that can reach the broker encrypted, on a port of its own, and log in${pad(22)}with their account as on port {}.",`,
  `                "Port {port}, with the certificate whose SHA-256 is {fingerprint}.{until} Devices log in with${pad(18)}their account, as on port {}.",`,
  `        "HomeSM makes the device a login of its own, limited to its own topics, and sets it in${pad(10)}the device, which restarts once."`,
  `                    "{what}: a call for the {call} came {after:?} after the answer to a call for${pad(22)}the {named_by} that named a wait of {wait:?}"`,
];

test('the five texts the final merge put right are each found', () => {
  for (const line of FAULTS) {
    const found = runs(`fn f() {\n${line}\n}\n`);
    assert.equal(found.length, 1, line);
    assert.equal(found[0].line, 2);
    assert.ok(found[0].spaces >= 10);
  }
});

test('the same texts with their backslash pass', () => {
  const src = `fn f() {
    let a = "saving it keeps your own copy, \\
             which is used instead.";
    let b = format!(
        "and log in \\
         with their account as on port {}.",
        1
    );
}
`;
  assert.deepEqual(runs(src), []);
});

test('a line marked as meant passes, and a mark above a literal of several lines holds for all of it', () => {
  const table = `fn f() {
    ${MARK}
    let t = "IP address       HW type\\n\\
             192.168.1.30     0x1\\n";
    let yaml = "a:\\n    b: 1"; ${MARK}
    let not = "a:\\n    b: 1";
}
`;
  const found = runs(table);
  assert.equal(found.length, 1);
  assert.equal(found[0].line, 6);
});

test('only string literals are read: comments, characters, lifetimes and raw strings', () => {
  const src = `// a comment    with spaces
/* a block    comment /* nested    */ still    comment */
fn f<'a>(x: &'a str) -> char {
    let c = '"';
    let q = '\\'';
    let r = r#"raw "quoted"    text"#;
    let b = b"bytes    here";
    let ok = "one two three";
    'x'
}
`;
  const texts = literals(src).map((l) => l.text);
  assert.deepEqual(texts, ['raw "quoted"    text', 'bytes    here', 'one two three']);
  assert.deepEqual(
    runs(src).map((r) => [r.line, r.spaces]),
    [
      [6, 4],
      [7, 4],
    ],
  );
});

test('a literal that goes on to the next line without its backslash is found, and passes when marked', () => {
  // The source's own line end, not continued: the text holds it and the next line's indentation.
  const broken = `fn f() {
    let a = "Devices log in
             with their account.";
}
`;
  assert.deepEqual(
    runs(broken).map((r) => [r.line, r.spaces]),
    [[3, 13]],
  );
  const marked = `fn f() {
    ${MARK}
    let a = "usage: homesm
    --data <dir>  data folder";
}
`;
  assert.deepEqual(runs(marked), []);
  // Indentation of fewer than four spaces, or after a backslash, is no run.
  assert.deepEqual(runs(`fn f() {\n    let a = "one\n  two";\n    let b = "one \\\n             two";\n}\n`), []);
  // A statement of SQL keeps its line ends.
  assert.deepEqual(runs(`fn f() {\n    let q = "SELECT id FROM device\n             WHERE home = ?1";\n}\n`), []);
});

test('a mark at the end of a line holds for the literal that ends last before it, no other', () => {
  const src = `fn f() {
    let p = ("a fault${pad(6)}beside", "a:\\n    b: 1"); ${MARK}
    let q = ("a:\\n    b: 1", "fine"); ${MARK}
}
`;
  assert.deepEqual(
    runs(src).map((r) => [r.line, r.spaces]),
    [
      [2, 6],
      [3, 4],
    ],
  );
});

test('a file with CRLF line ends is read as one with LF', () => {
  const dir = mkdtempSync(join(tmpdir(), 'text-spaces-'));
  try {
    const lf = `fn f() {
    let a = "saving it keeps your own copy, \\
             which is used instead.";
    let b = "and log in${pad(10)}with their account.";
}
`;
    writeFileSync(join(dir, 'crlf.rs'), lf.replace(/\n/g, '\r\n'));
    const tool = fileURLToPath(new URL('./text-spaces.mjs', import.meta.url));
    const run = spawnSync(process.execPath, [tool, dir], { encoding: 'utf8' });
    // The line the backslash continues is no run; the one fault is found, at its line and column, once.
    assert.equal(run.status, 1, run.stdout);
    const said = run.stdout.split('\n').filter((l) => l.includes('spaces between two words'));
    assert.equal(said.length, 1, run.stdout);
    assert.match(said[0], /crlf\.rs:4:24: 10 spaces between two words/);
    assert.deepEqual(runs(lf.replace(/\n/g, '\r\n')), runs(lf));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('a run where two pieces of a concat! meet, and a run of tabs, are found', () => {
  const src = `fn f() {
    let a = concat!("Devices log in  ", "  with their account.");
    let b = concat!("one ", "two");
    let c = "one\t\t\t\ttwo";
}
`;
  assert.deepEqual(
    runs(src).map((r) => [r.line, r.spaces]),
    [
      [2, 4],
      [4, 4],
    ],
  );
});
