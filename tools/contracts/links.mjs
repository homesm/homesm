#!/usr/bin/env node
// Checks every relative link in the repository's Markdown files: the file
// exists, and an anchor (#heading) names a heading in it. Links to the web are
// not fetched. Exits 1 and lists every broken link if there is one.

import { readFileSync, readdirSync, statSync, existsSync } from 'node:fs';
import { join, dirname, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const skip = new Set(['.git', 'node_modules', 'target', 'out', 'dist', 'local']);
const walk = (dir) =>
  readdirSync(dir).flatMap((name) => {
    if (skip.has(name)) return [];
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });

// Headings become anchors the way Gitea and GitHub make them.
const slug = (heading) =>
  heading
    .trim()
    .toLowerCase()
    .replace(/<[^>]+>/g, '')
    .replace(/[`*_~]/g, '')
    .replace(/\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .replace(/\s/g, '-');

const anchorsCache = new Map();
const anchors = (file) => {
  if (!anchorsCache.has(file)) {
    const seen = new Map();
    const set = new Set();
    let fence = false;
    for (const line of readFileSync(file, 'utf8').split('\n')) {
      if (/^\s*(```|~~~)/.test(line)) fence = !fence;
      if (fence) continue;
      // An anchor written out where no heading stands.
      for (const a of line.matchAll(/<a id="([^"]+)"/g)) set.add(a[1]);
      const m = /^#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
      if (!m) continue;
      const base = slug(m[1]);
      const n = seen.get(base) ?? 0;
      seen.set(base, n + 1);
      set.add(n ? `${base}-${n}` : base);
    }
    anchorsCache.set(file, set);
  }
  return anchorsCache.get(file);
};

const problems = [];
let count = 0;
for (const file of walk(root).filter((f) => f.endsWith('.md'))) {
  let fence = false;
  readFileSync(file, 'utf8')
    .split('\n')
    .forEach((line, i) => {
      if (/^\s*(```|~~~)/.test(line)) fence = !fence;
      if (fence) return;
      const code = line.replace(/`[^`]*`/g, '');
      for (const m of code.matchAll(/\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g)) {
        const href = m[1];
        if (/^[a-z][a-z0-9+.-]*:/i.test(href)) continue;
        count++;
        const [path, anchor] = href.split('#');
        const target = path ? resolve(dirname(file), decodeURIComponent(path)) : file;
        const where = `${relative(root, file).replaceAll('\\', '/')}:${i + 1}`;
        if (!existsSync(target)) {
          problems.push(`${where}: ${href}: no such file`);
          continue;
        }
        if (anchor && target.endsWith('.md') && !anchors(target).has(anchor)) problems.push(`${where}: ${href}: no such heading`);
      }
    });
}
if (problems.length) {
  console.error(`Link check: ${problems.length} broken of ${count}`);
  for (const p of problems) console.error(`  ${p}`);
  process.exit(1);
}
console.log(`Link check: ${count} links: OK`);
