// what the Flow view shares with the editor page, kept small so the page does not load the
// Flow view to use it. Loose steps live in the document under LOOSE while it is edited; they are
// never saved or checked by the core.
import { signal } from '@preact/signals';
import type { Path } from './doc';

export const LOOSE = '__loose';
/** A place to show: the Flow view chooses the step there and brings it into view. */
export const flowFocus = signal<Path | null>(null);
/** Saving found steps not wired yet: the Flow view shows them. */
export const flowAlert = signal(0);

export function withoutLoose<T>(d: T): T {
  if (!d || typeof d !== 'object' || !(LOOSE in (d as object))) return d;
  const { [LOOSE]: _loose, ...rest } = d as Record<string, unknown>;
  return rest as T;
}

/** The loose chains with a step in them. */
export function looseCount(d: unknown): number {
  const l = (d as Record<string, unknown> | null)?.[LOOSE];
  return Array.isArray(l) ? l.filter((c) => ((c as { steps?: unknown[] } | null)?.steps ?? []).length > 0).length : 0;
}

/** Whether the rule has links between paths (their checks are in links.ts, loaded when needed). */
export const hasLinks = (d: unknown) => JSON.stringify((d as { then?: unknown } | null)?.then ?? null).includes('"reached_');

/** A JSON Pointer ("/then/2/expr") as a path. */
export function pathOf(at: string): Path {
  return at
    .split('/')
    .slice(1)
    .map((x) => (/^\d+$/.test(x) ? Number(x) : x.replace(/~1/g, '/').replace(/~0/g, '~')));
}
