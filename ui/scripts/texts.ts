// Splits the UI's texts by where they are used, at build time
// (docs/development/ui.md, "Saying things"). Each text is written once per
// language: English in src/text/en.ts, the others in
// src/text/locales/<code>.json. The build reads which keys every module of
// src/ names, follows the imports from index.html and writes, per language,
// assets/texts/<code>/<part>-<hash>.json:
// - main, the first load's texts: every key the first load's modules name,
//   and every key no module of src/ names (so that a key named in a way the
//   build cannot see still shows); a module nothing imports yet is read for
//   the keys it names, which then go to no part until something imports it;
// - one part for each module loaded later (each import() of a module of
//   src/): the keys it and what it imports name that are not loaded already,
//   neither in main nor on every way to that import().
// Every import() of a module of src/ becomes withTexts(import(...), part)
// (src/text/t.ts): the part in the language shown is read beside the code,
// and the import resolves once both are in, so t() answers at once and never
// shows a key. A text a language lacks is English's. A module that imports
// en.ts itself (for English words it compares with) gets the keys it names
// other than straight in t(), not the whole file.
//
// A module names a key by writing it in quotes ('ed.add_step'), or the fixed
// beginning of keys made at run time (`ed.mode_${m}`, 'helper.type_' + x).
// The build fails on t(), tx() or has() with a key en.ts does not have, on a
// key made at run time without its fixed beginning, on t(), tx() or has() at
// a module's top level (it would run before the texts are in), and on an
// import() of a module named at run time.
//
// `npm run dev` reads every text with the first load; only the build splits.
import { createHash } from 'node:crypto';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { normalizePath, transformWithEsbuild, type Plugin, type Rollup } from 'vite';

const PUBLIC = 'virtual:homesm-texts';
const ID = '\0homesm-texts';
/** The part an import() reads: `\0homesm-texts/load/<module>/from/<importer>`. */
const LOAD = `${ID}/load/`;
/** A text in every language, for a name stored in the language of the one who made it: `\0homesm-texts/every/<key>[,<key>]`. */
const EVERY = `${ID}/every/`;
/** The English texts a module of ours imports en.ts for: `\0homesm-texts/english/<module>`. */
const ENGLISH = `${ID}/english/`;
/** Where `npm run dev` answers with every text of a language. */
const DEV = '/@homesm-texts/';

type Msg = string | Record<string, string>;
type Dict = Record<string, Msg>;
interface Node {
  type: string;
  start: number;
  end: number;
  [k: string]: unknown;
}

/** What is read with what. */
interface Split {
  /** Each part's keys: "main" for the first load, else one part per module loaded later. */
  parts: Map<string, Set<string>>;
  /** The part each import() reads beside its module (by its load module). */
  partOf: Map<string, string>;
}

async function readEnglish(file: string): Promise<Dict> {
  const { code } = await transformWithEsbuild(readFileSync(file, 'utf8'), file, { loader: 'ts', format: 'esm' });
  const m = (await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`)) as { default: Dict };
  return m.default;
}

const FUNCTION = new Set(['FunctionDeclaration', 'FunctionExpression', 'ArrowFunctionExpression']);

/** Visits every node; `inner` tells whether it is inside a function. */
function walk(node: unknown, visit: (n: Node, inner: boolean) => void, inner = false): void {
  if (!node || typeof node !== 'object') return;
  if (Array.isArray(node)) {
    for (const x of node) walk(x, visit, inner);
    return;
  }
  const n = node as Node;
  if (typeof n.type !== 'string') return;
  visit(n, inner);
  const deeper = inner || FUNCTION.has(n.type);
  for (const k in n) if (k !== 'type') walk(n[k], visit, deeper);
}

const cooked = (q: unknown): string => String((q as { value: { cooked?: string | null } }).value.cooked ?? '');

export function texts(): Plugin {
  let root = '';
  let base = '/';
  let assetsDir = 'assets';
  let build = false;
  let enFile = '';
  let tFile = '';
  let localesDir = '';
  let en: Dict = {};
  let keys: string[] = [];
  let all = new Set<string>();
  /** Keys by their first word with its dot ("ed."). */
  let byHead = new Map<string, string[]>();
  let codes: string[] = [];
  let locales = new Map<string, Dict>();
  let inputs: string[] = [];
  /** The keys each module of src/ names. */
  const named = new Map<string, Set<string>>();
  /** The keys a module names other than straight in t(), tx() or has(): what it may look up in en.ts itself. */
  const bare = new Map<string, Set<string>>();
  const loadOf = new Map<string, { target: string; importer: string }>();
  const englishOf = new Map<string, string>();
  const problems: string[] = [];
  /** The split, its files written: each part's file name without `.json`. */
  let files: Promise<{ split: Split; file: Map<string, string> }> | undefined;

  const readTexts = async () => {
    en = await readEnglish(enFile);
    keys = Object.keys(en);
    all = new Set(keys);
    byHead = new Map();
    for (const k of keys) {
      const h = k.slice(0, k.indexOf('.') + 1);
      if (!h) continue;
      const list = byHead.get(h);
      if (list) list.push(k);
      else byHead.set(h, [k]);
    }
    codes = ['en', ...readdirSync(localesDir).filter((f) => f.endsWith('.json')).map((f) => f.slice(0, -5)).sort()];
    locales = new Map();
  };

  /** A language's texts, its file read when first asked for: a test or a page of `npm run dev` needs few of them. */
  const locale = (code: string): Dict | undefined => {
    if (!locales.has(code) && code !== 'en' && codes.includes(code)) locales.set(code, JSON.parse(readFileSync(join(localesDir, `${code}.json`), 'utf8')) as Dict);
    return locales.get(code);
  };

  /** Adds the keys that begin with `s` and answers whether there were any. */
  const begun = (s: string, out?: Set<string>): boolean => {
    const dot = s.indexOf('.');
    if (dot < 1) return false;
    let any = false;
    for (const k of byHead.get(s.slice(0, dot + 1)) ?? []) {
      if (!k.startsWith(s)) continue;
      any = true;
      out?.add(k);
    }
    return any;
  };
  /** A string in the code: a key, or the beginning of keys. */
  const name = (s: string, out: Set<string>) => {
    if (all.has(s)) out.add(s);
    else if (s.length > 2) begun(s, out);
  };

  const dict = (code: string, wanted: (k: string) => boolean): Dict => {
    const own = locale(code);
    const out: Dict = {};
    for (const k of keys) if (wanted(k)) out[k] = own?.[k] ?? (en[k] as Msg);
    return out;
  };
  const isSource = (id: string) => !id.includes('?') && id.startsWith(`${root}/src/`) && /\.tsx?$/.test(id) && !id.endsWith('.d.ts') && id !== enFile;
  const rel = (id: string) => id.slice(root.length + 1);
  const partName = (id: string) => rel(id).replace(/^src\//, '').replace(/\.tsx?$/, '').replace(/[^\w-]+/g, '.');
  const same = (importer: string, source: string, file: string) => source.startsWith('.') && `${normalizePath(join(dirname(importer), source)).replace(/\.ts$/, '')}.ts` === file;
  const index = (folder: string, main: string) => `export const languages = ${JSON.stringify(codes)};\nexport const base = ${JSON.stringify(folder)};\nexport const main = ${JSON.stringify(main)};\n`;

  /** The module graph from index.html, then which keys are read with what. */
  async function computeSplit(ctx: Rollup.PluginContext): Promise<Split> {
    const graph = new Map<string, { imports: readonly string[]; dynamic: readonly string[] }>();
    const visit = async (id: string): Promise<void> => {
      if (graph.has(id) || id.startsWith('\0')) return;
      graph.set(id, { imports: [], dynamic: [] });
      const info = await ctx.load({ id, resolveDependencies: true });
      const node = { imports: info.importedIds, dynamic: info.dynamicallyImportedIds };
      graph.set(id, node);
      await Promise.all([...node.imports, ...node.dynamic].map(visit));
    };
    const entries = (await Promise.all(inputs.map((i) => ctx.resolve(i)))).flatMap((r) => (r ? [r.id] : []));
    await Promise.all(entries.map(visit));
    // A module of src/ that nothing imports yet (a view built before the page that shows it) is read too: the
    // keys it names count as named, so they are not read with the first load, and no part holds them until
    // something imports it. It is not built.
    const under = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? under(`${dir}/${e.name}`) : [`${dir}/${e.name}`]));
    await Promise.all(under(`${root}/src`).filter((id) => isSource(id) && !graph.has(id)).map((id) => ctx.load({ id })));

    const closure = (from: readonly string[]) => {
      const seen = new Set<string>();
      const todo = [...from];
      for (let id = todo.pop(); id !== undefined; id = todo.pop()) {
        if (seen.has(id)) continue;
        seen.add(id);
        todo.push(...(graph.get(id)?.imports ?? []));
      }
      return seen;
    };
    const keysIn = (ids: Iterable<string>) => {
      const s = new Set<string>();
      for (const id of ids) for (const k of named.get(id) ?? []) s.add(k);
      return s;
    };
    const add = (map: Map<string, Set<string>>, k: string, v: string) => {
      const s = map.get(k);
      if (s) s.add(v);
      else map.set(k, new Set([v]));
    };

    // The first load: what index.html loads, and every key no module names.
    const first = closure(entries);
    const firstNamed = keysIn(first);
    const anyNamed = keysIn(named.keys());
    const main = new Set(keys.filter((k) => firstNamed.has(k) || !anyNamed.has(k)));

    // Each module loaded later, with the keys of what it loads beyond the first load.
    const FIRST = '';
    const targets = [...new Set([...graph.values()].flatMap((n) => n.dynamic))].filter((id) => named.has(id));
    const own = new Map<string, Set<string>>();
    const loadedBy = new Map<string, Set<string>>();
    for (const m of first) add(loadedBy, m, FIRST);
    for (const target of targets) {
      const c = closure([target]);
      own.set(target, new Set([...keysIn(c)].filter((k) => !main.has(k))));
      for (const m of c) add(loadedBy, m, target);
    }
    const importers = new Map<string, Set<string>>();
    for (const [m, n] of graph) for (const d of n.dynamic) add(importers, d, m);

    // What is read already when a module's import() is called: the module
    // with the import() runs, so a module loaded later that carries it was
    // loaded before, and its texts read. None when only the module imported
    // carries it (it is there already).
    const before = new Map(targets.map((target) => [target, new Set<string>()]));
    const after = (e: string): Set<string> => (e === FIRST ? new Set() : new Set([...(own.get(e) ?? []), ...(before.get(e) ?? [])]));
    const sureAt = (importer: string, target: string): Set<string> | undefined => {
      let sure: Set<string> | undefined;
      for (const e of loadedBy.get(importer) ?? []) {
        if (e === target) continue;
        const a = after(e);
        sure = sure ? new Set([...sure].filter((k) => a.has(k))) : a;
      }
      return sure;
    };
    for (let changed = true; changed; ) {
      changed = false;
      for (const target of targets) {
        let sure: Set<string> | undefined;
        for (const i of importers.get(target) ?? []) {
          const at = sureAt(i, target);
          if (at) sure = sure ? new Set([...sure].filter((k) => at.has(k))) : at;
        }
        if (sure && sure.size > (before.get(target)?.size ?? 0)) {
          before.set(target, sure);
          changed = true;
        }
      }
    }

    // Each import() reads what its module needs beyond what is read already
    // there. Calls share a part when it holds what they need and not more than
    // twice as much, so that a part is not written twice for a few texts.
    const parts = new Map<string, Set<string>>([['main', main]]);
    const partOf = new Map<string, string>();
    const variants = new Map<string, { part: string; keys: Set<string> }[]>();
    const calls = [...loadOf].map(([load, { target, importer }]) => {
      const at = sureAt(importer, target);
      const mine = at ? new Set([...(own.get(target) ?? [])].filter((k) => !at.has(k))) : new Set<string>();
      return { load, target, mine };
    });
    for (const { load, target, mine } of calls.sort((x, y) => y.mine.size - x.mine.size || x.load.localeCompare(y.load))) {
      if (!mine.size) continue;
      const list = variants.get(target) ?? [];
      variants.set(target, list);
      let v = list.find((x) => x.keys.size <= 2 * mine.size && [...mine].every((k) => x.keys.has(k)));
      if (!v) {
        v = { part: list.length ? `${partName(target)}.${list.length + 1}` : partName(target), keys: mine };
        list.push(v);
        parts.set(v.part, mine);
      }
      partOf.set(load, v.part);
    }
    return { parts, partOf };
  }

  /** Writes each part in each language, named by a hash of its texts in all of them. */
  async function writeFiles(ctx: Rollup.PluginContext) {
    const split = await computeSplit(ctx);
    const file = new Map<string, string>();
    for (const [part, wanted] of split.parts) {
      const sources = codes.map((c) => [c, JSON.stringify(dict(c, (k) => wanted.has(k)))] as const);
      const hash = createHash('sha256');
      for (const [c, s] of sources) hash.update(`${c}\n${s}\n`);
      const stem = `${part}-${hash.digest('base64url').slice(0, 8)}`;
      for (const [c, s] of sources) ctx.emitFile({ type: 'asset', fileName: `${assetsDir}/texts/${c}/${stem}.json`, source: s });
      file.set(part, stem);
    }
    return { split, file };
  }

  return {
    name: 'homesm-texts',
    configResolved(c) {
      root = normalizePath(c.root);
      base = c.base;
      assetsDir = c.build.assetsDir;
      build = c.command === 'build';
      enFile = `${root}/src/text/en.ts`;
      tFile = `${root}/src/text/t.ts`;
      localesDir = `${root}/src/text/locales`;
    },
    configureServer(server) {
      // npm run dev: every text of a language, read again at each request.
      server.middlewares.use(DEV, (req, res, next) => {
        const m = /^\/([\w-]+)\/main\.json$/.exec(req.url ?? '');
        if (!m) return next();
        readTexts().then(
          () => {
            res.setHeader('Content-Type', 'application/json');
            res.end(JSON.stringify(dict(m[1] ?? 'en', () => true)));
          },
          (e: unknown) => next(e),
        );
      });
    },
    async buildStart(options) {
      await readTexts();
      named.clear();
      bare.clear();
      loadOf.clear();
      englishOf.clear();
      problems.length = 0;
      files = undefined;
      const input: unknown = options.input;
      inputs = typeof input === 'string' ? [input] : Array.isArray(input) ? input : input && typeof input === 'object' ? Object.values(input) : [];
    },
    resolveId: {
      order: 'pre',
      handler(source, importer) {
        if (source === PUBLIC || source.startsWith(`${PUBLIC}/`)) return ID + source.slice(PUBLIC.length);
        // A module of ours that imports en.ts itself gets only the keys it names
        // other than straight in t().
        if (build && importer && isSource(importer) && same(importer, source, enFile)) {
          const id = ENGLISH + rel(importer);
          englishOf.set(id, importer);
          return id;
        }
        return null;
      },
    },
    load(id) {
      if (!id.startsWith(ID)) return null;
      if (id.startsWith(ENGLISH)) {
        const mine = bare.get(englishOf.get(id) ?? '') ?? new Set<string>();
        return `export default ${JSON.stringify(dict('en', (k) => mine.has(k)))};\n`;
      }
      if (id.startsWith(EVERY)) {
        const wanted = id.slice(EVERY.length).split(',');
        for (const k of wanted) if (typeof en[k] !== 'string') this.error(`${PUBLIC}/every/${k}: en.ts has no such text`);
        return `export default ${JSON.stringify([...new Set(codes.flatMap((c) => wanted.map((k) => locale(c)?.[k] ?? en[k])))])};\n`;
      }
      if (!build) return index(DEV, 'main');
      // The rest is written by transform (below) once every module is known:
      // a load hook that waited for other modules could hold up Rollup's own
      // loading.
      return id === ID ? index('', '') : 'export default "";\n';
    },
    async transform(code, id) {
      if (build && id === ID) {
        const { file } = await (files ??= writeFiles(this));
        return { code: index(`${base}${assetsDir}/texts/`, file.get('main') ?? ''), map: null };
      }
      if (build && id.startsWith(LOAD)) {
        const { split, file } = await (files ??= writeFiles(this));
        const part = split.partOf.get(id);
        return part ? { code: `export default ${JSON.stringify(file.get(part) ?? '')};\n`, map: null } : null;
      }
      if (!isSource(id)) return null;

      const here = rel(id);
      const ast = this.parse(code) as unknown as { body: Node[] };
      const found = new Set<string>();
      const loose = new Set<string>();
      /** Where a key is written straight in t(), tx() or has(). */
      const direct = new Set<number>();
      const mine: string[] = [];
      const imports: { start: number; end: number; source: string }[] = [];
      // The local names of t(), tx() and has() from text/t.ts.
      const fns = new Map<string, string>();
      for (const s of ast.body) {
        if (s.type !== 'ImportDeclaration' || !same(id, String((s.source as Node).value), tFile)) continue;
        for (const sp of s.specifiers as Node[]) {
          if (sp.type !== 'ImportSpecifier') continue;
          const imported = sp.imported as Node;
          const was = String(imported.name ?? imported.value);
          if (was === 't' || was === 'tx' || was === 'has') fns.set(String((sp.local as Node).name), was);
        }
      }
      const check = (a: Node | undefined, fn: string) => {
        if (!a) return;
        if (a.type === 'Literal' && typeof a.value === 'string') {
          direct.add(a.start);
          if (!all.has(a.value)) mine.push(`${fn}(${JSON.stringify(a.value)}): en.ts has no such key`);
        } else if (a.type === 'TemplateLiteral') {
          const head = cooked((a.quasis as Node[])[0]);
          if (!(a.expressions as Node[]).length) {
            if (!all.has(head)) mine.push(`${fn}(\`${head}\`): en.ts has no such key`);
          } else if (!head) mine.push(`${fn}(\`\${…}…\`): a key made at run time must begin with its fixed part, so that the build knows which texts it needs`);
          // tx() and has() may ask for keys that are not written yet (a module's own flows).
          else if (fn === 't' && !begun(head)) mine.push(`${fn}(\`${head}…\`): no key in en.ts begins so`);
        } else if (a.type === 'ConditionalExpression') {
          check(a.consequent as Node, fn);
          check(a.alternate as Node, fn);
        } else if (a.type === 'LogicalExpression') {
          check(a.left as Node, fn);
          check(a.right as Node, fn);
        }
      };
      walk(ast, (n, inner) => {
        if (n.type === 'Literal' && typeof n.value === 'string') {
          name(n.value, found);
          if (!direct.has(n.start)) name(n.value, loose);
        }
        else if (n.type === 'TemplateLiteral') {
          const head = cooked((n.quasis as Node[])[0]);
          if ((n.expressions as Node[]).length) {
            begun(head, found);
            begun(head, loose);
          } else {
            name(head, found);
            name(head, loose);
          }
        } else if (n.type === 'CallExpression') {
          const callee = n.callee as Node;
          const fn = callee.type === 'Identifier' ? fns.get(String(callee.name)) : undefined;
          if (!fn) return;
          check((n.arguments as Node[])[0], fn);
          if (!inner) mine.push(`${fn}() at the module's top level runs before its texts are in, and does not follow a change of language`);
        } else if (n.type === 'ImportExpression') {
          const s = n.source as Node;
          const source = s.type === 'Literal' && typeof s.value === 'string' ? s.value : s.type === 'TemplateLiteral' && !(s.expressions as Node[]).length ? cooked((s.quasis as Node[])[0]) : null;
          if (source === null) mine.push('import() of a module named at run time: the build cannot read its texts with it');
          else imports.push({ start: n.start, end: n.end, source });
        }
      });
      named.set(id, found);
      bare.set(id, loose);
      for (const p of mine) {
        if (build) problems.push(`${here}: ${p}`);
        else this.warn(p);
      }
      if (!build || !imports.length || id === tFile) return null;

      // Every import() of a module of ours reads that module's texts beside it.
      let out = code;
      const head: string[] = [];
      for (const [i, x] of imports.sort((a, b) => b.start - a.start).entries()) {
        const target = (await this.resolve(x.source, id))?.id;
        if (!target || !isSource(target)) continue;
        const load = `${LOAD}${rel(target)}/from/${here}`;
        loadOf.set(load, { target, importer: id });
        head.push(`import __texts${i} from ${JSON.stringify(PUBLIC + load.slice(ID.length))};`);
        out = `${out.slice(0, x.start)}__withTexts(${out.slice(x.start, x.end)}, __texts${i})${out.slice(x.end)}`;
      }
      if (!head.length) return null;
      return { code: `import { withTexts as __withTexts } from ${JSON.stringify(tFile)};\n${head.join('\n')}\n${out}`, map: null };
    },
    buildEnd(error) {
      if (!error && problems.length) this.error(`texts:\n  ${problems.join('\n  ')}`);
    },
  };
}
