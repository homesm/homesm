// A second implementation for the protocol crate's signatures: Node.js 24
// (OpenSSL inside), with no packages of its own.
//
//   node node-cross-check.mjs make     writes node-signed.json: keys Node made, and
//                                      their signatures of a tunnel proof, a signed
//                                      call, a licence token and a signed list of
//                                      keys; tests/vectors.rs verifies them with the crate.
//   node node-cross-check.mjs verify   reads crate-signed.json, which tests/vectors.rs
//                                      writes when HOMESM_WRITE_CRATE_SIGNED=1, and
//                                      verifies its signatures with Node.
//
// Every key here is made when the script runs and is for this test only.
import { createHash, createPublicKey, generateKeyPairSync, sign, verify } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const b64u = (b) => Buffer.from(b).toString('base64url');
const LEN = { 'ml-dsa-65': 1952, 'ml-dsa-87': 2592, ec: 97 };

// A key pair and its raw public key: the uncompressed point, or ML-DSA's bytes.
function make(type) {
  const pair = type === 'ec'
    ? generateKeyPairSync('ec', { namedCurve: 'P-384' })
    : generateKeyPairSync(type);
  const spki = pair.publicKey.export({ format: 'der', type: 'spki' });
  return { ...pair, raw: spki.subarray(spki.length - LEN[type]), prefix: spki.subarray(0, spki.length - LEN[type]) };
}
const signWith = (key, data) =>
  key.type === 'ec'
    ? sign('sha384', data, { key: key.privateKey, dsaEncoding: 'ieee-p1363' })
    : sign(null, data, key.privateKey);
const thumbprint = (ec, ml) => {
  const len = (b) => { const l = Buffer.alloc(4); l.writeUInt32BE(b.length); return l; };
  return b64u(createHash('sha256').update(Buffer.concat([Buffer.from('homesm-key-pair-v1\n'), len(ec), ec, len(ml), ml])).digest());
};

if (process.argv[2] === 'make') {
  const key = (type) => ({ ...make(type), type: type === 'ec' ? 'ec' : 'ml' });
  const home = { ec: key('ec'), ml: key('ml-dsa-65') };
  const relay = { ec: key('ec'), ml: key('ml-dsa-65') };
  const home_tp = thumbprint(home.ec.raw, home.ml.raw);
  const relay_tp = thumbprint(relay.ec.raw, relay.ml.raw);
  const exporter = Buffer.alloc(32, 0x5a);
  const statement = `homesm-tunnel-proof-v1\nhome\n${home_tp}\n${relay_tp}\n${exporter.toString('hex')}\n`;

  // A signed call: POST with a body, both halves over one base.
  const target = 'https://api.brand.example/v1/link-codes';
  const body = JSON.stringify({ public_key: { ec: b64u(home.ec.raw), ml: b64u(home.ml.raw) }, home_name: 'Our home', version: '0.5.0', model: 'SMHUB' });
  const digest = `sha-256=:${createHash('sha256').update(body).digest('base64')}:`;
  const params = `("@method" "@target-uri" "content-digest" "content-type");created=1794009600;keyid="${home_tp}";nonce="Bwc3BwcHBwcHBwcHBwcHBw"`;
  const base = [`"@method": POST`, `"@target-uri": ${target}`, `"content-digest": ${digest}`, `"content-type": application/json`, `"@signature-params": ${params}`].join('\n');

  // A licence token signed by licence keys Node made.
  const lic = { ec: key('ec'), ml: key('ml-dsa-87') };
  const claims = { iss: 'https://api.brand.example', sub: 'h_7xq2m9k4c8v1z6p3t5w0r2', aud: 'homesm-remote-link', iat: 1794009600, exp: 1794355200, name: 'k7f2q9', hub_key: home_tp, licence: { plan: 'remote_link_monthly', features: ['remote_access'], paid_until: 1796601600, state: 'active' } };
  const payload = b64u(JSON.stringify(claims));
  const protectedOf = (alg, kid) => b64u(JSON.stringify({ alg, typ: 'homesm-licence+jwt', kid }));
  const token = { payload, signatures: [['ES384', 'lic-ec-2026-11', lic.ec], ['ML-DSA-87', 'lic-ml-2026-11', lic.ml]].map(([alg, kid, k]) => {
    const p = protectedOf(alg, kid);
    return { protected: p, signature: b64u(signWith(k, Buffer.from(`${p}.${payload}`))) };
  }) };

  // A list of keys signed by root keys Node made.
  const root = { ec: key('ec'), ml: key('ml-dsa-87') };
  const list_payload = Buffer.from(JSON.stringify({ kind: 'service-keys', iss: 'https://api.brand.example', seq: 1, issued: 1794009600, keys: [
    { kid: 'lic-ec-2026-11', alg: 'ES384', use: 'licence', public_key: b64u(lic.ec.raw) },
    { kid: 'lic-ml-2026-11', alg: 'ML-DSA-87', use: 'licence', public_key: b64u(lic.ml.raw) } ] }));
  const list_statement = Buffer.from(`homesm-service-keys-v1\n${createHash('sha512').update(list_payload).digest('hex')}\n`);
  const list = { format: 1, payload: b64u(list_payload), signatures: [
    { kid: 'root-ec-test-node', alg: 'ES384', sig: b64u(signWith(root.ec, list_statement)) },
    { kid: 'root-ml-test-node', alg: 'ML-DSA-87', sig: b64u(signWith(root.ml, list_statement)) } ] };

  const out = {
    about: `TEST ONLY: keys and signatures made by Node.js ${process.version} (OpenSSL ${process.versions.openssl}) with node-cross-check.mjs; nobody may trust these keys.`,
    home: { ec: b64u(home.ec.raw), ml: b64u(home.ml.raw), thumbprint: home_tp },
    relay: { ec: b64u(relay.ec.raw), ml: b64u(relay.ml.raw), thumbprint: relay_tp },
    proof: { exporter: exporter.toString('hex'), statement, proof: b64u(signWith(home.ml, Buffer.from(statement))) },
    call: { target_uri: target, body, content_digest: digest, signature_input: `sig1=${params}, sig2=${params}`,
      signature: `sig1=:${signWith(home.ec, Buffer.from(base)).toString('base64')}:, sig2=:${signWith(home.ml, Buffer.from(base)).toString('base64')}:` },
    token,
    roots: [{ kid: 'root-ec-test-node', alg: 'ES384', public_key: b64u(root.ec.raw) }, { kid: 'root-ml-test-node', alg: 'ML-DSA-87', public_key: b64u(root.ml.raw) }],
    list,
  };
  writeFileSync(join(here, 'node-signed.json'), JSON.stringify(out, null, 2) + '\n');
  console.log('node-signed.json written');
} else if (process.argv[2] === 'verify') {
  const doc = JSON.parse(readFileSync(join(here, 'crate-signed.json'), 'utf8'));
  // The SubjectPublicKeyInfo prefix of each kind, from a key made here.
  const prefix = Object.fromEntries(['ec', 'ml-dsa-65', 'ml-dsa-87'].map((t) => [t, make(t).prefix]));
  const pub = (type, text) => createPublicKey({ key: Buffer.concat([prefix[type], Buffer.from(text, 'base64url')]), format: 'der', type: 'spki' });
  let failed = 0;
  for (const c of doc.checks) {
    const key = pub(c.type, c.public_key);
    const data = Buffer.from(c.message, 'base64url');
    const sig = Buffer.from(c.signature, 'base64url');
    const ok = c.type === 'ec' ? verify('sha384', data, { key, dsaEncoding: 'ieee-p1363' }, sig) : verify(null, data, key, sig);
    const tampered = Buffer.from(data); tampered[0] ^= 1;
    const refused = !(c.type === 'ec' ? verify('sha384', tampered, { key, dsaEncoding: 'ieee-p1363' }, sig) : verify(null, tampered, key, sig));
    console.log(`${ok && refused ? 'ok  ' : 'FAIL'} ${c.what} (${c.type})`);
    if (!(ok && refused)) failed++;
  }
  const t = thumbprint(Buffer.from(doc.pair.ec, 'base64url'), Buffer.from(doc.pair.ml, 'base64url'));
  console.log(`${t === doc.pair.thumbprint ? 'ok  ' : 'FAIL'} the pair's thumbprint`);
  if (t !== doc.pair.thumbprint) failed++;
  process.exit(failed ? 1 : 0);
} else {
  console.error('usage: node node-cross-check.mjs make|verify');
  process.exit(2);
}
