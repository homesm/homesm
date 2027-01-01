// Writes the framing vectors the Roborock module's unit tests compare with,
// from Node's own MD5, AES-128-ECB and CRC-32 and the framing as described:
// "1.0" | seq | random | timestamp | protocol | length | AES-ECB(payload) | crc32,
// the key MD5(timestamp's digits reordered + local key + salt), the whole
// preceded by its length at home.   node tests/vectors.mjs
import { createCipheriv, createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { crc32 } from 'node:zlib';

const SALT = 'TXdfu$jyZ#TZHsg4';
const localKey = 'qWKYcdQWrbm9hPqe';
const ts = 1800000000;
const hex = ts.toString(16).padStart(8, '0');
const order = [5, 6, 3, 7, 1, 2, 0, 4].map((i) => hex[i]).join('');
const key = createHash('md5').update(order + localKey + SALT).digest();
const payload = '{"dps":{"101":"{\\"id\\":12345,\\"method\\":\\"get_status\\",\\"params\\":[]}"},"t":1800000000}';
const c = createCipheriv('aes-128-ecb', key, null);
const enc = Buffer.concat([c.update(payload, 'utf8'), c.final()]);
const head = Buffer.alloc(19);
head.write('1.0', 0, 'ascii');
head.writeUInt32BE(1, 3);
head.writeUInt32BE(23456, 7);
head.writeUInt32BE(ts, 11);
head.writeUInt16BE(4, 15);
head.writeUInt16BE(enc.length, 17);
const body = Buffer.concat([head, enc]);
const crc = Buffer.alloc(4);
crc.writeUInt32BE(crc32(body) >>> 0, 0);
const msg = Buffer.concat([body, crc]);
const len = Buffer.alloc(4);
len.writeUInt32BE(msg.length, 0);
writeFileSync(new URL('./vectors/request.hex', import.meta.url), Buffer.concat([len, msg]).toString('hex') + '\n');

// Hawk, as Roborock's IoT API takes it: HMAC-SHA256 with the key h over
// "u:s:nonce:ts:md5(path)::", in Base64.
import { createHmac } from 'node:crypto';
const pre = `2Gh4AbCdEfGh:Xy12Zw:abc_DEF1:1800000000:${createHash('md5').update('/user/homes/1234').digest('hex')}::`;
const mac = createHmac('sha256', 'hhhhKey').update(pre).digest('base64');
writeFileSync(
  new URL('./vectors/hawk.txt', import.meta.url),
  `Hawk id="2Gh4AbCdEfGh",s="Xy12Zw",ts="1800000000",nonce="abc_DEF1",mac="${mac}"\n`,
);
