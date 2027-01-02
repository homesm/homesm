// What the statistics did to the hours counted, in words (docs/development/
// ui.md, "Energy"): a sentence for every word of the contract's
// `StatisticFlag` with its number of hours, said under "What it cost" for
// the period's `flags` and by the bill check for the bill's days. Shared by
// the two chunks, so that neither carries the other.
import type { EnergyUse, StatisticFlag } from '../api/types';
import { t, type Key } from '../text/t';

/** A text for every word of the contract's `StatisticFlag`, in its order. */
export const FLAGS: Record<StatisticFlag, Key> = {
  noise: 'energy.flag_noise',
  rebased: 'energy.flag_rebased',
  reset: 'energy.flag_reset',
  suspect: 'energy.flag_suspect',
  too_fast: 'energy.flag_too_fast',
  older: 'energy.flag_older',
  spread: 'energy.flag_spread',
  gap: 'energy.flag_gap',
  no_power: 'energy.flag_no_power',
  restarted: 'energy.flag_restarted',
  replaced: 'energy.flag_replaced',
  brought_in: 'energy.flag_brought_in',
  corrected: 'energy.flag_corrected',
};

/** A sentence for each flag some hour has, with its number of hours ("2 hours hold energy spread across a gap."), in the contract's order. */
export function flagLines(flags: EnergyUse['flags']): string[] {
  return (Object.entries(FLAGS) as [StatisticFlag, Key][]).flatMap(([word, key]) => {
    const n = flags?.[word];
    return n ? [t(key, { count: n })] : [];
  });
}
