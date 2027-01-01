// Choices kept in this browser: whether to show browser notifications and
// how big devices are drawn on the Plan page. Technical details are the
// person's choice, kept on the hub with their menu (state/menu.ts).
import { signal, effect } from '@preact/signals';

function stored<T>(key: string, initial: T) {
  let v = initial;
  try {
    const raw = localStorage.getItem(key);
    if (raw !== null) v = JSON.parse(raw) as T;
  } catch {
    /* storage may be off */
  }
  const s = signal<T>(v);
  effect(() => {
    try {
      localStorage.setItem(key, JSON.stringify(s.value));
    } catch {
      /* storage may be off */
    }
  });
  return s;
}

/** Shows notifications from the system when this tab is in the background. */
export const browserNotices = stored('homesm.notices', false);
/** How big devices are drawn on the Plan page. */
export const planIcons = stored<'big' | 'small'>('homesm.plan.icons', 'big');
