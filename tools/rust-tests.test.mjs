// tools/rust-tests.sh with stand-ins for cargo and the test programs: what
// fails twice fails, what fails once by chance passes and is named.
// Run: node --test tools/rust-tests.test.mjs (in a Linux shell).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const script = join(dirname(fileURLToPath(import.meta.url)), 'rust-tests.sh');
const says = (result) => `echo "test result: ${result}. 1 passed; 0 failed; 0 ignored"`;
const PASSES = says('ok');
const FAILS = `echo "thread 'it' panicked at src/lib.rs:1:1:"; echo "broken"; ${says('FAILED')}; exit 101`;
const FAILS_ONCE = `if [ -e "$0.ran" ]; then ${PASSES}; else touch "$0.ran"; ${FAILS}; fi`;

/** Runs the script over programs of these bodies; its exit code and what it printed. */
function run(bodies, doc = PASSES) {
  const dir = mkdtempSync(join(tmpdir(), 'rust-tests-'));
  try {
    const program = (name, body) => {
      const path = join(dir, name);
      writeFileSync(path, `#!/bin/sh\n${body}\n`);
      chmodSync(path, 0o755);
      return path;
    };
    const built = bodies.map((body, i) => {
      mkdirSync(join(dir, `p${i}`));
      return JSON.stringify({
        reason: 'compiler-artifact',
        profile: { test: true },
        executable: program(`t${i}`, body),
        manifest_path: join(dir, `p${i}`, 'Cargo.toml'),
        target: { kind: ['test'], name: `t${i}` },
      });
    });
    writeFileSync(join(dir, 'built'), `${built.join('\n')}\n`);
    program('cargo', `case "$*" in *--doc*) ${doc} ;; *) cat "${join(dir, 'built')}" ;; esac`);
    const { status, stdout, stderr } = spawnSync('sh', [script], { env: { ...process.env, PATH: `${dir}:${process.env.PATH}` }, encoding: 'utf8' });
    return { status, said: stdout + stderr };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('programs that pass run once', () => {
  const { status, said } = run([PASSES, PASSES]);
  assert.equal(status, 0, said);
  assert.match(said, /2 of 2 test programs ran, 2 tests passed/);
  assert.doesNotMatch(said, /second try/);
});

test('a program that fails once passes alone, and is named with what it said', () => {
  const { status, said } = run([PASSES, FAILS_ONCE, PASSES]);
  assert.equal(status, 0, said);
  assert.match(said, /p1\(test:t1\) failed side by side and passed alone[^]*broken/);
  assert.match(said, /1 test programs passed only at the second try/);
});

test('a program that fails twice fails the run, also beside one that failed once', () => {
  for (const bodies of [[FAILS], [FAILS_ONCE, FAILS, PASSES]]) {
    const { status, said } = run(bodies);
    assert.equal(status, 1, said);
    assert.match(said, /FAILED ----[^]*broken[^]*Rust: tests failed/);
  }
});

test('more than three that fail do not run again', () => {
  const { status, said } = run([FAILS_ONCE, FAILS_ONCE, FAILS_ONCE, FAILS_ONCE]);
  assert.equal(status, 1, said);
  assert.doesNotMatch(said, /second try/);
});

test('documentation tests that fail fail the run', () => {
  const { status, said } = run([PASSES], 'echo "broken"; exit 101');
  assert.equal(status, 1, said);
  assert.match(said, /doc tests FAILED/);
});
