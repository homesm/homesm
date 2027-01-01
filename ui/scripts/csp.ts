// The page's content security policy (docs/development/ui.md, "The content
// security policy"): the build writes it into index.html as a meta tag, so it
// holds whoever serves the files. Nothing is loaded from another site; cards
// run in frames of their own.
//
// `connect-src 'self'` and `frame-src 'self'` are a requirement, not a
// default: the Android app loads the page through its link's proxy on the
// phone's loopback address (docs/contracts/app-link.md), and they keep the
// page from reaching any other port or address there, where the WebView would
// send the same host's cookies, the app's among them. A test
// (tests/csp.test.mjs) fails if either is loosened.
export const directives: ReadonlyArray<readonly [string, string]> = [
  ['default-src', "'self'"],
  ['script-src', "'self'"],
  ['style-src', "'self'"],
  ['img-src', "'self' data: blob:"],
  ['connect-src', "'self'"],
  ['frame-src', "'self'"],
  ['object-src', "'none'"],
  ['base-uri', "'self'"],
  ['form-action', "'self'"],
];

export const csp = directives.map(([name, value]) => `${name} ${value}`).join('; ');
