// The power hunt's line of the size report (scripts/size-report.mjs): what the hunt loads when the
// Kids view opens it, at most 20,000 B as an SMHUB sends it (uncompressed): its chunk (energy/hunt/Hunt.tsx), the chunks
// only it imports (none that the first load, the Calendar tab, the Kids view or the Energy page carries), their styles
// (named after them, or listed for its modules in the build's chunks.json), and its texts (the part energy.hunt.Hunt)
// in the largest language. The parents' card (energy/hunt/HuntCard.tsx) is an Overview card of the Energy page, a chunk
// of its own with its texts listed beside the page (size-report.mjs, ENERGY_CARDS).

/** The hunt's chunk, by its name as built. */
export const HUNT = 'Hunt';
/** Its texts, the part the build reads beside it. */
export const HUNT_PART = 'energy.hunt.Hunt';
export const HUNT_BUDGET = 20_000;
/** The modules that are the hunt's own. */
const OWN = 'src/energy/hunt/';

/**
 * The hunt's line: `roots` its chunk; `others` the paths that other parts carry; `withImports(roots, skip)` the
 * report's walk of static imports with the styles named after them; `held` the build's chunks.json; `texts` with
 * `textSize(part, lang)`, `largestOf(part)` and `largest(part)` as the report has them.
 */
export function huntSize({ files, roots, others, withImports, held, textSize, largestOf, largest }) {
  const all = withImports(roots, others);
  const css = new Set(all.flatMap((f) => (held?.[f.path]?.modules.some((m) => m.startsWith(OWN)) ? held[f.path].css : [])));
  for (const f of files) if (css.has(f.path) && !all.includes(f) && !others.has(f.path)) all.push(f);
  const part = largestOf(HUNT_PART);
  const lang = largest(part);
  const texts = textSize(part, lang);
  const code = all.reduce((s, f) => s + f.size, 0);
  return { files: all, code, part, lang, texts, total: code + texts };
}

/** Why the line fails, naming what is over; none when it holds. `kids` the Kids view's files: none of the hunt's own. */
export function huntProblems(h, { roots, kids, held, name }) {
  const out = [];
  if (!roots.length) out.push(`No power hunt chunk (${HUNT}-*.js) was found.`);
  if (h.total > HUNT_BUDGET)
    out.push(`The power hunt is ${h.total - HUNT_BUDGET} B over its ${HUNT_BUDGET} B: ${h.files.map((f) => `${name(f.path)} ${f.size} B`).join(', ')}, and the texts ${h.part} in ${h.lang} ${h.texts} B.`);
  const inKids = kids.filter((f) => held?.[f.path]?.modules.some((m) => m.startsWith(OWN)));
  if (inKids.length) out.push(`The Kids view's chunks hold the power hunt's code (${inKids.map((f) => f.path).join(', ')}): only its card and a dynamic import belong there.`);
  return out;
}
