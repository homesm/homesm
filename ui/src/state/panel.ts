// Wall-panel mode: this browser shows one page of the home screen full
// screen, without menus, for a tablet on a wall. It is kept in this browser
// (localStorage), turned on in Settings › This browser or by opening the
// address with `?panel` (the home screen) or `?panel=<page id>` (a page of
// one's own). An administrator may also make it a panel known to the hub
// (`id`): the hub keeps its name, what it starts on, its clock, its PIN and
// its own layer of the home screen. Leaving it takes a long press and
// someone signing in, or the panel's PIN (shell/Panel.tsx); the address
// cannot turn it off.
import { signal } from '@preact/signals';

export interface PanelChoice {
  /** A page of one's own by id; the home screen when empty. */
  page: string;
  /** The panel the hub knows it as, when an administrator named it. */
  id?: string;
}

const KEY = 'homesm.panel';

function store(p: PanelChoice | null) {
  try {
    if (p) localStorage.setItem(KEY, JSON.stringify(p));
    else localStorage.removeItem(KEY);
  } catch {
    /* storage may be off: the mode lasts while the page is open */
  }
}

const plain = (s: string, max: number) => s.replace(/[^a-z0-9_]/g, '').slice(0, max);

function initial(): PanelChoice | null {
  const q = new URLSearchParams(location.search);
  if (q.has('panel')) {
    const p = { page: plain(q.get('panel') ?? '', 32) };
    store(p);
    return p;
  }
  try {
    const raw = localStorage.getItem(KEY);
    const p = raw ? (JSON.parse(raw) as Partial<PanelChoice>) : null;
    if (!p || typeof p.page !== 'string') return null;
    return typeof p.id === 'string' && p.id.startsWith('pn_') ? { page: p.page, id: plain(p.id, 64) } : { page: p.page };
  } catch {
    return null;
  }
}

/** The wall panel's page, or null when this browser is not a wall panel. */
export const panel = signal<PanelChoice | null>(initial());

/** Whether the panel's clock stands over what it shows (shell/Panel.tsx): nothing under it is looked at. */
export const covered = signal(false);

export function setPanel(p: PanelChoice | null) {
  store(p);
  panel.value = p;
}
