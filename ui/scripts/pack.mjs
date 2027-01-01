// Makes a built UI ready to be shipped, in place (packaging/dist.sh and
// packaging/image.sh run it on their copy of dist/):
//
//   node ui/scripts/pack.mjs <folder>
//
// - assets/texts/<language>/, some 170 small files, becomes one file,
//   assets/texts/<language>.pack: a line of JSON, {"<file>":[<offset>,<length>], …},
//   then each file compressed with gzip, its offset counted from after the
//   line. Every file on a hub's disk takes whole blocks of 4 KB, which 29
//   languages in 5,000 files would fill three times over.
// - Every other file of text gets a compressed copy beside it (<file>.gz).
//
// The core (crates/homesm-core/src/web.rs) sends either as it is to a browser
// that takes gzip and unpacks a text for one that does not.
import { readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { gzipSync } from 'node:zlib';

const gzip = (data) => gzipSync(data, { level: 9 });

export function pack(folder) {
  const texts = join(folder, 'assets', 'texts');
  for (const language of readdirSync(texts, { withFileTypes: true })) {
    if (!language.isDirectory()) continue;
    const from = join(texts, language.name);
    const index = {};
    const files = [];
    let at = 0;
    for (const name of readdirSync(from).sort()) {
      const file = gzip(readFileSync(join(from, name)));
      index[name] = [at, file.length];
      at += file.length;
      files.push(file);
    }
    writeFileSync(`${from}.pack`, Buffer.concat([Buffer.from(`${JSON.stringify(index)}\n`), ...files]));
    rmSync(from, { recursive: true });
  }
  for (const f of readdirSync(folder, { recursive: true, withFileTypes: true })) {
    const path = join(f.parentPath, f.name);
    if (f.isFile() && /\.(js|css|html|svg|json)$/.test(f.name)) writeFileSync(`${path}.gz`, gzip(readFileSync(path)));
  }
}

if (import.meta.main) {
  if (process.argv.length !== 3) throw new Error('usage: node ui/scripts/pack.mjs <folder of the built UI>');
  pack(process.argv[2]);
}
