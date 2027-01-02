// The ranked list's Cost | Energy switch and the line saying when the two
// orders differ (energy/rank.ts), above the list of the Overview's card
// (energy/overview.tsx), which shows them only when the answer has a
// currency. The choice is kept in this browser; cost is the first.
import { useState } from 'preact/hooks';
import { Segmented } from '../kit/kit';
import { t } from '../text/t';
import { orderLine, type RankBy, type Ranked } from './rank';

const KEY = 'homesm.energy.rank';

function read(): RankBy {
  try {
    return localStorage.getItem(KEY) === 'energy' ? 'energy' : 'cost';
  } catch {
    return 'cost';
  }
}

/** The order chosen in this browser, by cost at first, and a way to choose: kept where storage allows, for this page alone where not. */
export function useRankBy(): [RankBy, (by: RankBy) => void] {
  const [by, setBy] = useState(read);
  const choose = (v: RankBy) => {
    setBy(v);
    try {
      localStorage.setItem(KEY, v);
    } catch {
      /* storage may be off: the choice lasts while the page is open */
    }
  };
  return [by, choose];
}

/** The switch, and under it the line when the two orders differ; `rows` as the core sent them, so that ties keep its order in both. */
export function RankOrder({ rows, by, onBy, name }: { rows: Ranked[]; by: RankBy; onBy: (by: RankBy) => void; name: (r: Ranked) => string }) {
  const line = orderLine(rows, by, name);
  return (
    <div class="stack-sm">
      <Segmented
        label={t('energy.rank_by')}
        value={by}
        onChange={onBy}
        options={[
          { value: 'cost', label: t('energy.cost') },
          { value: 'energy', label: t('energy.energy') },
        ]}
      />
      {line && <p class="small muted energy-order-line">{line}</p>}
    </div>
  );
}
