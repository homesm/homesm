// Test vectors for the Tuya module's local protocol, from an implementation
// of its own: Node's crypto (AES-128 ECB, AES-128-GCM, HMAC-SHA256) and zlib's
// CRC-32, following the framing as published (55AA with CRC or HMAC, 6699
// with GCM; the session key of 3.4 and 3.5). The module's tests compare its
// frames with these bytes. Run: node vectors.mjs (writes vectors/*.hex).
import { createCipheriv, createHmac } from 'node:crypto';
import { crc32 } from 'node:zlib';
import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const out = join(dirname(fileURLToPath(import.meta.url)), 'vectors');
mkdirSync(out, { recursive: true });
const save = (name, buf) => writeFileSync(join(out, `${name}.hex`), buf.toString('hex'));

const KEY = Buffer.from('0123456789abcdef');
const u32 = (n) => {
  const b = Buffer.alloc(4);
  b.writeUInt32BE(n >>> 0);
  return b;
};
const ecb = (key, data) => {
  const c = createCipheriv('aes-128-ecb', key, null); // PKCS#7 padding
  return Buffer.concat([c.update(data), c.final()]);
};
const ecbBlock = (key, block) => {
  const c = createCipheriv('aes-128-ecb', key, null);
  c.setAutoPadding(false);
  return Buffer.concat([c.update(block), c.final()]);
};
const gcm = (key, iv, aad, data) => {
  const c = createCipheriv('aes-128-gcm', key, iv);
  if (aad) c.setAAD(aad);
  const ct = Buffer.concat([c.update(data), c.final()]);
  return Buffer.concat([ct, c.getAuthTag()]);
};
const hmac = (key, data) => createHmac('sha256', key).update(data).digest();
const header = (v) => Buffer.concat([Buffer.from(v), Buffer.alloc(12)]);

// 55AA: prefix, seq, cmd, length (from the return code or payload to the
// suffix), [return code], payload, CRC-32 or HMAC, suffix.
function f55aa(seq, cmd, retcode, payload, hmacKey) {
  const check = hmacKey ? 32 : 4;
  const rc = retcode === null ? Buffer.alloc(0) : u32(retcode);
  const len = rc.length + payload.length + check + 4;
  const head = Buffer.concat([u32(0x55aa), u32(seq), u32(cmd), u32(len), rc, payload]);
  const sum = hmacKey ? hmac(hmacKey, head) : u32(crc32(head));
  return Buffer.concat([head, sum, u32(0xaa55)]);
}

// 6699: prefix, 2 reserved bytes, seq, cmd, length (IV to tag), IV,
// GCM(ciphertext + tag) with the 14 bytes after the prefix as AAD, suffix.
function f6699(seq, cmd, retcode, payload, key, iv) {
  const plain = retcode === null ? payload : Buffer.concat([u32(retcode), payload]);
  const len = 12 + plain.length + 16;
  const head = Buffer.concat([u32(0x6699), Buffer.alloc(2), u32(seq), u32(cmd), u32(len)]);
  return Buffer.concat([head, iv, gcm(key, iv, head.subarray(4), plain), u32(0x9966)]);
}

// 3.3: a CONTROL from the client (no return code), the clear header, ECB.
const control33 = Buffer.from(
  '{"devId":"bf0123456789abcdefgh","uid":"bf0123456789abcdefgh","t":"1700000000","dps":{"1":true}}',
);
save('v33_control', f55aa(1, 0x07, null, Buffer.concat([header('3.3'), ecb(KEY, control33)])));
// 3.3: a STATUS push from the device (return code 0).
const status33 = Buffer.from('{"devId":"bf0123456789abcdefgh","dps":{"1":false},"t":1700000001}');
save('v33_status', f55aa(5, 0x08, 0, Buffer.concat([header('3.3'), ecb(KEY, status33)])));

// 3.4: the handshake's first frame: the nonce in ECB with the local key, HMAC.
const local = Buffer.from('0123456789abcdef');
const remote = Buffer.from('fedcba9876543210');
save('v34_start', f55aa(1, 0x03, null, ecb(KEY, local), KEY));
const xor = Buffer.alloc(16);
for (let i = 0; i < 16; i++) xor[i] = local[i] ^ remote[i];
const sk34 = ecbBlock(KEY, xor);
save('v34_session', sk34);
// Then (seq 2 is the finish) a CONTROL_NEW in the session: header and JSON in ECB.
const control34 = Buffer.from('{"protocol":5,"t":1700000000,"data":{"dps":{"1":true}}}');
save('v34_control', f55aa(3, 0x0d, null, ecb(sk34, Buffer.concat([header('3.4'), control34])), sk34));

// 3.5: the first frame with the IV "0123456789ab"; the session key is the
// GCM ciphertext of the XOR with IV = the client nonce's first 12 bytes.
save('v35_start', f6699(1, 0x03, null, local, KEY, Buffer.from('0123456789ab')));
const sk35 = gcm(KEY, local.subarray(0, 12), null, xor).subarray(0, 16);
save('v35_session', sk35);
save('v35_control', f6699(3, 0x0d, null, Buffer.concat([header('3.5'), control34]), sk35, Buffer.from('abcdefghijkl')));

// The cloud's request signing (tuya-device-sharing-sdk's scheme): for request
// id `rid` and refresh token `rt`, hash key = md5(rid + rt) in hex, secret =
// the first 16 hex digits of HMAC-SHA256(key = rid, hash key), body =
// base64(nonce) + base64(GCM(secret, nonce, json)), sign = HMAC-SHA256(hash
// key, the headers then the bodies).
import { createHash } from 'node:crypto';
const rid = '8a6f1c2e-0b7d-4c5e-9f3a-1b2c3d4e5f60';
const rt = 'refresh-token-1';
const hashKey = createHash('md5').update(rid + rt).digest('hex');
const secret = hmac(Buffer.from(rid), Buffer.from(hashKey)).toString('hex').slice(0, 16);
const nonce = Buffer.from('ABCDEFGHJKMN');
const body = Buffer.from('{"commands":[{"code":"switch_1","value":true}]}');
const enc = Buffer.from(
  nonce.toString('base64') + gcm(Buffer.from(secret), nonce, null, body).toString('base64'),
);
const headers = `X-appKey=client-1||X-requestId=${rid}||X-time=1700000000000||X-token=access-1`;
const sign = hmac(Buffer.from(hashKey), Buffer.from(headers + enc.toString())).toString('hex');
writeFileSync(
  join(out, 'cloud.json'),
  JSON.stringify({ rid, rt, hashKey, secret, nonce: nonce.toString(), body: body.toString(), enc: enc.toString(), sign }, null, 2),
);
