// The words of an hour's fix (`EnergyFix`, docs/development/ui.md, "Energy",
// Corrections), shared by Electricity's hour words (energy/fixes/hours.ts)
// and the correction sheet (FixSheet.tsx): "Corrected on 3 Dec by Amy", or
// for an hour marked wrong "Marked wrong on 3 Dec by Amy", the day in the
// home's time zone, with its year when not this one; the fixes asked of the
// core for a stretch of hours.
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { people } from '../../state/system';
import { dateLocale, formatPrefs } from '../../text/format';
import { t } from '../../text/t';

export type EnergyFix = components['schemas']['EnergyFix'];
export type EnergyFixInput = components['schemas']['EnergyFixInput'];

/** The longest a spread reaches from its hour: 7 days. */
export const REACH = 7 * 86400e3;

/** A fix's words: "Corrected on 3 Dec by Amy", "Marked wrong on 3 Dec by Amy"; without the person when none made it or they are not known here. */
export function fixWords(f: EnergyFix, now = Date.now()): string {
  const tz = formatPrefs.value.timeZone || undefined;
  const year = (v: number) => new Intl.DateTimeFormat('en', { year: 'numeric', timeZone: tz }).format(v);
  const at = Date.parse(f.at);
  const date = new Intl.DateTimeFormat(dateLocale(), { day: 'numeric', month: 'short', timeZone: tz, ...(year(at) !== year(now) ? { year: 'numeric' } : {}) }).format(at);
  const name = f.by ? people.value?.find((p) => p.id === f.by)?.name : undefined;
  const wrong = f.action === 'wrong';
  return name ? t(wrong ? 'efix.wrong_by' : 'efix.corrected_by', { date, name }) : t(wrong ? 'efix.wrong_on' : 'efix.corrected_on', { date });
}

/**
 * The fixes of a device (of one part when given) that touch the hours from `from` to `to`, newest first: asked 7 days wider on each
 * side, the farthest a spread reaches from its own hour, and kept when one of the hours it changed starts in them.
 */
export async function fixesOf(device: string, from: number, to: number, part?: string): Promise<EnergyFix[]> {
  const q = new URLSearchParams({ device, ...(part ? { part } : {}), from: new Date(from - REACH).toISOString(), to: new Date(to + REACH).toISOString() });
  const list = await request<EnergyFix[]>('GET', `/energy/fixes?${q}`);
  return list.filter((f) => f.hours.some((h) => Date.parse(h.start) >= from && Date.parse(h.start) < to)).sort((a, b) => b.at.localeCompare(a.at));
}
