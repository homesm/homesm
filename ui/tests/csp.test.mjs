// The content security policy's requirement (scripts/csp.ts,
// docs/development/ui.md, "The content security policy"): the page connects
// and frames only its own origin. The Android app loads the page through its
// link's proxy on the phone's loopback address (docs/contracts/app-link.md); a
// looser connect-src or frame-src would let the page reach another port there,
// where the WebView sends the same host's cookies, the app's among them. This test fails if either is
// loosened, or if the policy stops being written.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, test } from 'node:test';
import { done, load } from './harness.mjs';

after(done);

test("connect-src and frame-src are 'self' and nothing else", async () => {
  const { directives, csp } = await load('/scripts/csp.ts');
  const named = new Map(directives);
  assert.equal(named.get('connect-src'), "'self'");
  assert.equal(named.get('frame-src'), "'self'");
  assert.equal(named.get('default-src'), "'self'");
  // Each directive once, and the policy as the build writes it.
  assert.equal(named.size, directives.length);
  assert.ok(csp.includes("connect-src 'self';") && csp.includes("frame-src 'self';"), csp);
  // No wildcard and no scheme that would let a request leave the origin.
  for (const [name, value] of directives) {
    for (const source of value.split(/\s+/)) {
      assert.ok(!source.includes('*'), `${name} ${value}`);
      if (name !== 'img-src') assert.ok(!/^[a-z-]+:$/.test(source), `${name} ${value}`);
    }
  }
});

test('the build writes the policy into the page', () => {
  const config = readFileSync(new URL('../vite.config.ts', import.meta.url), 'utf8');
  assert.match(config, /import \{ csp \} from '\.\/scripts\/csp'/);
  assert.match(config, /'http-equiv': 'Content-Security-Policy', content: csp/);
});
