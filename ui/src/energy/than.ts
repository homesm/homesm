// The period compared in words (docs/development/ui.md, "Energy", The
// comparison), after "than": what the Overview's totals (energy/compare.tsx)
// and Electricity's faint marks both name it by. A module of its own, so that
// Electricity carries these words and not the totals' sentences.
import { t } from '../text/t';
import type { EnergyContext } from './slots';

/**
 * The compared period after "than", or null with none: while the period runs (the compared answer is `cut`), "the same time
 * yesterday", "the same time last week", "the same time a year before"; for a period that has ended, "the day before", "the week
 * before", "a year before".
 */
export function thanOf({ use, period, query }: Pick<EnergyContext, 'use' | 'period' | 'query'>): string | null {
  const c = use.compare;
  if (!c || !query.compare) return null;
  const whole = c.cut ? '' : '_whole';
  return query.compare === 'last_year' ? t(`energy.than_last_year${whole}`) : t(`energy.than_${period}${whole}`);
}
