// Which of the hour bars a person corrected, in words (docs/development/
// ui.md, "Energy", Corrections), a chunk of its own that Electricity loads
// only when the answer counts corrected hours (`flags.corrected`): the fixes
// of the devices the figures come from (with the home's figures its grid,
// home, solar, battery and charger parts, else the parts counted), asked for
// the period, each hour by the newest fix that changed it, "Corrected on
// 3 Dec by Amy". A device whose fixes cannot be read says nothing.
import type { EnergyUse, PartRef } from '../../api/types';
import { deviceById } from '../../home/model';
import { loadPeople } from '../../state/system';
import { fixWords, fixesOf } from './words';

/** The devices of the parts the answer's figures come from, those the person sees. */
export function figureDevices(use: EnergyUse): string[] {
  const refs: PartRef[] = use.home
    ? [...(use.grid?.parts ?? []), ...(use.home.meter ? [use.home.meter] : []), ...(use.solar?.parts ?? []), ...(use.battery?.parts ?? []), ...(use.chargers ?? [])]
    : use.parts;
  return [...new Set(refs.map((r) => r.device))].filter((d) => deviceById.value.has(d));
}

/** Each corrected hour of the period by its start (ms), in the words of the newest fix that changed it. */
export async function correctedHours(use: EnergyUse): Promise<Map<number, string>> {
  const from = Date.parse(use.from);
  const to = Date.parse(use.to);
  const [, read] = await Promise.all([loadPeople(), Promise.allSettled(figureDevices(use).map((d) => fixesOf(d, from, to)))]);
  const fixes = read.flatMap((r) => (r.status === 'fulfilled' ? r.value : [])).sort((a, b) => b.at.localeCompare(a.at));
  const out = new Map<number, string>();
  for (const f of fixes)
    for (const h of f.hours) {
      const at = Date.parse(h.start);
      if (at >= from && at < to && !out.has(at)) out.set(at, fixWords(f));
    }
  return out;
}
