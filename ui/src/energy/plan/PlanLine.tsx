// The energy home card's plan line, at its full size (home/cards/energy.tsx),
// a chunk of its own loaded when first shown: the first run of tonight's plan
// that is not left out, else its first best time, in the card's own line
// ("Tonight · The car charges 01:00–04:00 (cheapest)"); nothing when the plan
// has neither or cannot be read, so the card stays calm. A run whose end has
// passed is not said. Read when shown, and again when the next hour begins or
// when what it says changes (a run ends, a best time begins), whichever comes
// first, on an exact timer.
import { useEffect, useState } from 'preact/hooks';
import type { EnergyPlan } from '../../api/types';
import { t } from '../../text/t';
import { firstLine, nextEnd, readPlan } from './words';

const HOUR = 3_600_000;

export function PlanLine() {
  const [plan, setPlan] = useState<EnergyPlan | null>(null);
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () => {
      const now = Date.now();
      const hour = now + HOUR - (now % HOUR) + 5_000;
      readPlan().then(
        (p) => {
          if (!live) return;
          setPlan(p);
          // Again when the next hour begins, or when what it says changes first.
          const end = nextEnd(p);
          clearTimeout(timer);
          timer = setTimeout(read, Math.max(0, Math.min(hour, end === null ? hour : end + 1_000) - Date.now()));
        },
        () => {
          if (!live) return;
          setPlan(null);
          clearTimeout(timer);
          timer = setTimeout(read, Math.max(0, hour - Date.now()));
        },
      );
    };
    read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, []);
  const line = plan && firstLine(plan);
  if (!line) return null;
  return (
    <span class="energy-line energy-plan-line">
      <span class="muted">{t('energy.plan_title')}</span>
      <span>{line}</span>
    </span>
  );
}
