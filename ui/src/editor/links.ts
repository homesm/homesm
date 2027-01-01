// links between paths in the Flow view ("wait for both"), and what is left to wire. Loaded
// with the Flow view and the "to fix" list, not with the rule editor.
import type { Node, Path } from './doc';
import { LOOSE } from './flowstate';

/** A link between paths: a step marks that its path got there (`set` of a `reached_…` variable to
 * true); "wait for both" before a step of another path waits until it is marked. */
export const LINK = /^reached_\d+$/;
export const markOf = (s: Node) => (s?.do === 'set' && typeof s.variable === 'string' && LINK.test(s.variable) ? (s.variable as string) : null);
export const meetOf = (s: Node) => {
  const a = (s?.do === 'wait_until' ? (s.expr as Node | undefined)?.args : undefined) as Node[] | undefined;
  return s?.do === 'wait_until' && (s.expr as Node)?.op === 'eq' && typeof a?.[0]?.var === 'string' && LINK.test(a[0].var as string) && a[1]?.bool === true ? (a[0].var as string) : null;
};

/** The loose chains that hold a step of their own (not only a link's mark or wait), by index. */
export function looseChains(d: unknown): number[] {
  const l = (d as Record<string, unknown> | null)?.[LOOSE];
  if (!Array.isArray(l)) return [];
  return l.flatMap((c, k) => (((c as Node | null)?.steps as Node[] | undefined) ?? []).some((s) => !markOf(s) && !meetOf(s)) ? [k] : []);
}

/** Each "wait for both" in the flow whose mark is not in the flow (it is in a loose chain, or gone):
 * the path would wait for nothing. Where they are. */
export function deadLinks(d: unknown): Path[] {
  const marks = new Set<string>();
  const meets: [string, Path][] = [];
  const walk = (v: unknown, at: Path): void => {
    if (Array.isArray(v)) v.forEach((x, k) => walk(x, [...at, k]));
    else if (v && typeof v === 'object') {
      const o = v as Node;
      const a = markOf(o);
      const b = meetOf(o);
      if (a) marks.add(a);
      if (b) meets.push([b, at]);
      for (const [k, x] of Object.entries(o)) walk(x, [...at, k]);
    }
  };
  walk((d as Node | null)?.then, ['then']);
  return meets.filter(([name]) => !marks.has(name)).map(([, at]) => at);
}
