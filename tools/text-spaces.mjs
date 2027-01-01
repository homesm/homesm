// Finds a run of spaces inside a text for a person: a string literal under crates/*/src that
// holds four or more spaces (a tab counts as one) between two words, as a line that went on
// without its backslash leaves: on one line of the source ("log in" and "with" with a line's
// indentation between them, or after a \n escape), across a line end of the source itself
// (the text then holds the line end and the next line's indentation), or where two pieces of
// a concat! meet. Where such spaces are meant (a table, a fixed-width column, YAML's
// indentation in a test), the comment
//   // text-spaces: meant
// stands at the end of the line where the literal ends, for that literal alone, or on a line
// of its own just above the line where the literal begins, for every literal there: the
// whole literal is passed over. A statement of SQL is laid out with the source's own line ends,
// which it means.
//   node tools/text-spaces.mjs [root ...]        (no root: every crates/*/src)
// Prints each run as file:line:column and exits 1 when there is one. A file with CRLF line ends
// is read as one with LF.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

export const MARK = '// text-spaces: meant';
const RUN = /\S([ \t]{4,})\S/g;
/**
 * A statement of SQL, which is no text for a person: its lines are laid out with the
 * source's own line ends, so a line end there is meant.
 */
const SQL = /^\s*(?:\{[A-Z_]+\}\s*)?(?:SELECT|INSERT|UPDATE|DELETE|CREATE|WITH|BEGIN|PRAGMA|ALTER|DROP|REPLACE|COMMIT)\b/;
const ident = (c) => c !== undefined && /[A-Za-z0-9_]/.test(c);

/**
 * The string literals of a Rust source: for each, where its text starts and ends (indices
 * into `src`), whether it is a raw string, and its text as written between its quotes,
 * escapes left as they are.
 */
export function literals(src) {
  const out = [];
  let i = 0;
  const n = src.length;
  while (i < n) {
    const c = src[i];
    if (c === '/' && src[i + 1] === '/') {
      while (i < n && src[i] !== '\n') i++;
      continue;
    }
    if (c === '/' && src[i + 1] === '*') {
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') (depth++, (i += 2));
        else if (src[i] === '*' && src[i + 1] === '/') (depth--, (i += 2));
        else i++;
      }
      continue;
    }
    if (c === "'") {
      // A character ('a', '\n', '\u{1F600}', '"') or a lifetime ('a, 'static).
      if (src[i + 1] === '\\') {
        i += 2;
        while (i < n && src[i] !== "'") i++;
        i++;
        continue;
      }
      const cp = src.codePointAt(i + 1);
      const w = cp !== undefined && cp > 0xffff ? 2 : 1;
      if (src[i + 1 + w] === "'") {
        i += 2 + w;
        continue;
      }
      i++;
      continue;
    }
    // A raw string: r"...", r#"..."#, br"...", cr#"..."#.
    if ((c === 'r' || ((c === 'b' || c === 'c') && src[i + 1] === 'r')) && !ident(src[i - 1])) {
      let j = c === 'r' ? i + 1 : i + 2;
      let hashes = 0;
      while (src[j] === '#') (hashes++, j++);
      if (src[j] === '"') {
        const close = '"' + '#'.repeat(hashes);
        const end = src.indexOf(close, j + 1);
        const stop = end < 0 ? n : end;
        out.push({ at: j + 1, end: stop, raw: true, text: src.slice(j + 1, stop) });
        i = stop + close.length;
        continue;
      }
    }
    if (c === '"') {
      let j = i + 1;
      while (j < n && src[j] !== '"') j += src[j] === '\\' ? 2 : 1;
      out.push({ at: i + 1, end: j, raw: false, text: src.slice(i + 1, j) });
      i = j + 1;
      continue;
    }
    // An identifier, so that the r of "for" or "bar" never opens a raw string.
    if (ident(c)) {
      while (i < n && ident(src[i])) i++;
      continue;
    }
    i++;
  }
  return out;
}

/**
 * Each run of four or more spaces between two words in a source's string literals, in a
 * literal not marked as meant: on one line of the source, across a line end of the source
 * that no backslash continues, and where two pieces of a concat! meet.
 */
export function runs(text) {
  // A file with CRLF line ends is read as one with LF: a line end is one, whichever an editor wrote.
  const src = text.replace(/\r\n/g, '\n');
  const lines = src.split('\n');
  const starts = [0];
  for (const l of lines) starts.push(starts[starts.length - 1] + l.length + 1);
  const lineOf = (at) => {
    let lo = 0;
    let hi = lines.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= at) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  };
  const all = literals(src);
  // A mark on a line of its own holds for the literals that begin on the line below it; a
  // mark at the end of a line, for the literal that ends last before it on that line.
  const meant = (lit, k) => {
    const open = lineOf(lit.at);
    if (open > 0 && lines[open - 1].trim().startsWith(MARK)) return true;
    const close = lineOf(lit.end);
    const mark = lines[close].indexOf(MARK, lit.end - starts[close]);
    if (mark < 0) return false;
    const at = starts[close] + mark;
    return !all.slice(k + 1).some((o) => o.at - 1 < at);
  };
  const found = [];
  const say = (at, spaces) => {
    const line = lineOf(at);
    found.push({ line: line + 1, column: at - starts[line] + 1, spaces, text: lines[line].trim() });
  };
  for (const [k, lit] of all.entries()) {
    if (meant(lit, k)) continue;
    let offset = 0;
    const parts = lit.text.split('\n');
    for (const [p, part] of parts.entries()) {
      for (const m of part.matchAll(RUN)) say(lit.at + offset + m.index + 1, m[1].length);
      // The source's own line end, not continued by a backslash: the next line's indentation is in the text.
      const next = parts[p + 1];
      if (!lit.raw && next !== undefined && !SQL.test(lit.text) && !/(^|[^\\])(\\\\)*\\$/.test(part)) {
        const indent = /^[ \t]{4,}(?=\S)/.exec(next);
        if (indent && /\S/.test(part)) say(lit.at + offset + part.length + 1, indent[0].length);
      }
      offset += part.length + 1;
    }
    // Where this piece of a concat! meets the next one.
    const after = all[k + 1];
    if (after && /^"\s*,\s*$/.test(src.slice(lit.end, after.at - 1)) && /concat!\s*\(\s*(?:"[^"]*"\s*,\s*)*$/.test(src.slice(Math.max(0, lit.at - 2000), lit.at - 1)) && !meant(after, k + 1)) {
      const tail = /\S([ \t]*)$/.exec(lit.text);
      const head = /^([ \t]*)\S/.exec(after.text);
      if (tail && head && tail[1].length + head[1].length >= 4) say(after.at, tail[1].length + head[1].length);
    }
  }
  return found;
}

/** Every .rs file under a folder. */
function rustFiles(dir) {
  const out = [];
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...rustFiles(p));
    else if (e.name.endsWith('.rs')) out.push(p);
  }
  return out;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const tree = fileURLToPath(new URL('..', import.meta.url));
  const crates = join(tree, 'crates');
  const roots = process.argv.slice(2).length
    ? process.argv.slice(2)
    : readdirSync(crates)
        .map((c) => join(crates, c, 'src'))
        .filter((p) => statSync(p, { throwIfNoEntry: false })?.isDirectory());
  let files = 0;
  let bad = 0;
  for (const root of roots) {
    for (const f of rustFiles(root)) {
      files++;
      for (const r of runs(readFileSync(f, 'utf8'))) {
        bad++;
        console.log(`${relative(tree, f).replaceAll('\\', '/')}:${r.line}:${r.column}: ${r.spaces} spaces between two words in a text: ${r.text}`);
      }
    }
  }
  if (bad) {
    console.log(`${bad} run(s) of spaces in texts. Put the line's backslash back, or mark where the spaces are meant with "${MARK}".`);
    process.exit(1);
  }
  console.log(`No run of spaces in the texts of ${files} files`);
}
