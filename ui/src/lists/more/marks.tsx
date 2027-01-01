// What More options set up, drawn for everyone whether their switch is on
// or off (A52: the switch never changes what is drawn): an item's steps
// ("2 of 5"), stars, tags, whose turn it is, its price and photo; a list's
// saved views as tabs, the shopping list's running total and the order of
// the store chosen; items kept out of sight until nearer their date. And the
// one sentence a Simple sheet says of what was set up, the switch itself,
// and the parts that load only while it is on (parts.tsx).
import { computed, signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Switch, cx } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { onTopic } from '../../state/live';
import { homeScreenHides, moreOptions, setChoice } from '../../state/menu';
import { system } from '../../state/system';
import { toast } from '../../state/toasts';
import { list as joined, money, num } from '../../text/format';
import { t } from '../../text/t';
import type { Item, Kind, List } from '../api';
import type { Section } from '../shop/api';
import { personName } from '../todo/who';
import { dayOf, daysBetween, isLate, shownBy, today } from '../todo/words';

export { shownBy };
import { type Store, type View, photoUrl } from './api';
import './more.css';

// ------------------------------------------------------------------ the switch and its parts

/** More options' parts (sheets and editors), once loaded. */
export const parts = signal<typeof import('./parts') | null>(null);
let loading: Promise<void> | null = null;
export function loadParts(): Promise<void> {
  loading ??= import('./parts').then(
    (m) => {
      parts.value = m;
    },
    (e: unknown) => {
      loading = null;
      throw e;
    },
  );
  return loading;
}

/** The parts while the person's switch is on: loaded when it is. */
export function useParts() {
  const on = moreOptions.value;
  useEffect(() => {
    if (on) void loadParts().catch(() => undefined);
  }, [on]);
  return on ? parts.value : null;
}

/** Turns "More options" on or off for the person, in every browser; on, its parts are loaded. */
export async function setMoreOptions(on: boolean) {
  try {
    if (on) await loadParts();
    if (moreOptions.peek() !== on) await setChoice({ more_options: on });
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

/** The switch, as on a list's page and in its settings: the person's own. */
export function MoreSwitch({ hint }: { hint?: boolean }) {
  const on = moreOptions.value;
  // A preset of theirs leaves the switch out, as in the home screen's editor.
  if (homeScreenHides('more_options')) return null;
  return (
    <div class={cx('lmore-switch', on && 'is-on')}>
      <Icon name="layers" size={16} />
      <span class="grow">
        <span id="lmore-switch-label">{t('lmore.switch')}</span>
        {hint && <span class="small muted lmore-switch-hint">{t('lmore.switch_hint')}</span>}
      </span>
      <Switch size="sm" checked={on} labelledBy="lmore-switch-label" onChange={(v) => void setMoreOptions(v)} />
    </div>
  );
}

// ------------------------------------------------------------------ a list's head on its topic

/** The list without its items as its topic sends it when its sections, trip or parts of More options change. */
export function useHead(id: string, list: List | undefined): List | undefined {
  const [head, setHead] = useState<List | undefined>(list);
  useEffect(() => setHead(list), [list]);
  useEffect(
    () =>
      onTopic(`list:${id}`, (m) => {
        if (m.type === 'changed' && m.data && !Array.isArray(m.data)) setHead(m.data as List);
      }),
    [id],
  );
  return head;
}

// ------------------------------------------------------------------ an item's marks

/** The home's currency, set with the price of energy. */
const currency = computed(() => system.value?.energy?.currency);

/** A price in the home's currency and the person's number format; a plain amount without a currency. */
export const priceText = (n: number) => (currency.value ? money(n, currency.value) : num(n, 2, 2));

/** Whose turn it is and whose is next: "Amy this week, then Bo". */
export function turnWords(it: Item): string | null {
  const r = it.rotate;
  if (!r) return null;
  const now = it.for?.length === 1 ? it.for[0]! : r.people[0]!;
  const i = Math.max(0, r.people.indexOf(now));
  const next = r.people[(i + 1) % r.people.length]!;
  return t(`lmore.turn.${r.every}`, { who: personName(now), next: personName(next) });
}

/** The marks under an item's text: its steps, stars, tags and whose turn it is. */
export function ItemMarks({ it }: { it: Item }) {
  const turn = turnWords(it);
  return (
    <>
      {it.steps && (
        <span class={cx('lmore-steps', it.steps.done === it.steps.all && 'is-done')}>
          <Icon name="checklist" size={13} />
          {t('lmore.steps_of', { done: it.steps.done, all: it.steps.all })}
        </span>
      )}
      {it.stars && (
        <span class="lmore-stars" title={t('lmore.stars_give', { count: it.stars })}>
          <Icon name="star" size={13} />
          {num(it.stars)}
          <span class="visually-hidden">{t('lmore.stars_give', { count: it.stars })}</span>
        </span>
      )}
      {turn && (
        <span class="muted">
          <Icon name="refresh" size={13} />
          {turn}
        </span>
      )}
      {it.tags?.map((g) => (
        <span class="lmore-tag" key={g}>
          #{g}
        </span>
      ))}
    </>
  );
}

/** An item's photo, small beside it; a tap shows it large. */
export function PhotoThumb({ list, it }: { list: string; it: Item }) {
  const [big, setBig] = useState(false);
  if (!it.photo) return null;
  const src = photoUrl(list, it);
  return (
    <>
      <button type="button" class="lmore-thumb" onClick={() => setBig(true)} aria-label={t('lmore.photo_of', { text: it.text })} title={t('lmore.photo_of', { text: it.text })}>
        <img src={src} alt="" width={36} height={36} loading="lazy" decoding="async" />
      </button>
      {big && (
        <Dialog open onClose={() => setBig(false)} title={it.text}>
          <img class="lmore-photo-big" src={src} alt={t('lmore.photo_of', { text: it.text })} width={256} height={256} />
        </Dialog>
      )}
    </>
  );
}

/** An item's price on the right of its row. */
export function PriceMark({ it }: { it: Item }) {
  if (it.price === undefined) return null;
  return <span class="lmore-price">{priceText(it.price)}</span>;
}

// ------------------------------------------------------------------ sentences

/** What More options set on an item, in one sentence, for its Simple sheet; null when nothing is. */
export function itemSaid(it: Item): string | null {
  const parts: string[] = [];
  if (it.steps) parts.push(t('lmore.said.steps', { done: it.steps.done, all: it.steps.all }));
  if (it.tags?.length) parts.push(t('lmore.said.tags', { tags: joined(it.tags.map((g) => `#${g}`)) }));
  if (it.show_before) parts.push(t('lmore.said.show_before', { count: it.show_before }));
  if (it.stars) parts.push(t('lmore.said.stars', { count: it.stars }));
  if (it.rotate) parts.push(t(`lmore.said.turns.${it.rotate.every}`, { names: joined(it.rotate.people.map(personName)) }));
  if (it.price !== undefined) parts.push(t('lmore.said.price', { price: priceText(it.price) }));
  if (it.photo) parts.push(t('lmore.said.photo'));
  return parts.length ? t('lmore.said', { what: parts.join('; ') }) : null;
}

/** What More options set on a list, in one sentence, for its settings; null when nothing is. */
export function listSaid(l: List | undefined): string | null {
  if (!l) return null;
  const parts: string[] = [];
  if (l.stores?.length) parts.push(t('lmore.said.stores', { count: l.stores.length }));
  if (l.views?.length) parts.push(t('lmore.said.views', { count: l.views.length }));
  if (l.rewards?.length) parts.push(t('lmore.said.rewards', { count: l.rewards.length }));
  return parts.length ? t('lmore.said_list', { what: joined(parts) }) : null;
}

/** Set when a Simple sheet asks for its item's More options, so that the group comes into view. */
export const askedForGroup = { now: false };

/** The sentence and the way into More options, at the end of a Simple sheet. */
export function MoreSaid({ it }: { it: Item }) {
  const said = itemSaid(it);
  return (
    <div class="lmore-said">
      {said && (
        <p class="small">
          <Icon name="layers" size={14} />
          {said}
        </p>
      )}
      <button type="button" class="chip-more" onClick={() => {
          askedForGroup.now = true;
          void setMoreOptions(true);
        }}
      >
        {t('lmore.for_item')}
      </button>
    </div>
  );
}

// ------------------------------------------------------------------ saved views

/** Whether an item is in a saved view: for whom, with one of its tags, due when. */
export function inView(it: Item, v: View, me: string | undefined, day = today()): boolean {
  const whom = v.for === 'me' ? me : v.for;
  if (whom && !it.for?.includes(whom)) return false;
  if (v.tags?.length) {
    const has = new Set((it.tags ?? []).map((g) => g.toLocaleLowerCase()));
    if (!v.tags.some((g) => has.has(g.toLocaleLowerCase()))) return false;
  }
  if (!v.due) return true;
  if (v.due === 'undated') return !it.due;
  if (!it.due) return false;
  if (v.due === 'late') return isLate(it.due);
  const ahead = daysBetween(day, dayOf(it.due));
  return ahead <= ({ today: 0, week: 7, month: 30 } as const)[v.due];
}

/** The list's saved views as tabs, "All" first, when it has any. */
export function ViewTabs({ views, value, onChange }: { views: View[] | undefined; value: string; onChange: (id: string) => void }) {
  if (!views?.length) return null;
  return (
    <div class="chips lmore-views" role="group" aria-label={t('lmore.views')}>
      {[{ id: '', name: t('lmore.view_all') }, ...views].map((v) => (
        <button type="button" key={v.id} class={cx('chip', value === v.id && 'is-on')} aria-pressed={value === v.id} onClick={() => onChange(v.id)}>
          {v.id && <Icon name="filter" size={14} />}
          {v.name}
        </button>
      ))}
    </div>
  );
}

/** The view chosen on a list in this browser, kept while the page is open. */
const chosenViews = new Map<string, string>();
export function useView(list: string, views: View[] | undefined): [View | undefined, string, (id: string) => void] {
  const [id, setId] = useState(chosenViews.get(list) ?? '');
  const set = (v: string) => {
    chosenViews.set(list, v);
    setId(v);
  };
  const view = views?.find((v) => v.id === id);
  return [view, view ? id : '', set];
}

// ------------------------------------------------------------------ a shopping list

/** The sections in a store's order: those it names first, then the rest in the list's order. */
export function inStoreOrder(sections: Section[], store: Store | undefined): Section[] {
  if (!store?.order.length) return sections;
  const first = store.order.map((id) => sections.find((s) => s.id === id)).filter((s): s is Section => !!s);
  return [...first, ...sections.filter((s) => !store.order.includes(s.id))];
}

/** The store whose order the list follows: chosen here, else the trip's. */
const chosenStores = new Map<string, string>();
export function useStore(list: List | undefined): [Store | undefined, (id: string) => void] {
  const [id, setId] = useState(list ? (chosenStores.get(list.id) ?? '') : '');
  const pick = (v: string) => {
    if (list) chosenStores.set(list.id, v);
    setId(v);
  };
  const stores = list?.stores ?? [];
  const store = stores.find((s) => s.id === (id || list?.trip?.store));
  return [store, pick];
}

/** "Order: Market": which store's order the sections follow, chosen with a tap. */
export function StorePick({ list, store, onPick }: { list: List; store: Store | undefined; onPick: (id: string) => void }) {
  if (!list.stores?.length) return null;
  return (
    <label class="chip lmore-store">
      <Icon name="cart" size={14} />
      <span class="visually-hidden">{t('lmore.order')}</span>
      <select value={store?.id ?? ''} onChange={(e) => onPick((e.target as HTMLSelectElement).value)} aria-label={t('lmore.order')}>
        <option value="">{t('lmore.order_list')}</option>
        {list.stores.map((s) => (
          <option key={s.id} value={s.id}>
            {s.name}
          </option>
        ))}
      </select>
      <Icon name="down" size={14} />
    </label>
  );
}

/** The running total: what the items with a price come to, and during a trip what is in the cart. */
export function ShopTotal({ items, trip }: { items: Item[]; trip: List['trip'] }) {
  const priced = items.filter((x) => x.price !== undefined);
  if (!priced.length) return null;
  const sum = (xs: Item[]) => xs.reduce((n, x) => n + (x.price ?? 0), 0);
  const open = sum(priced.filter((x) => !x.done));
  const since = trip ? Date.parse(trip.started) : null;
  const cart = sum(priced.filter((x) => x.done && x.done_at && (since === null || Date.parse(x.done_at) >= since)));
  return (
    <p class="lmore-total" aria-live="polite">
      <Icon name="price" size={16} />
      <span class="grow">{trip ? t('lmore.total_trip', { cart: priceText(cart), all: priceText(cart + open) }) : t('lmore.total', { open: priceText(open) })}</span>
      {!trip && cart > 0 && <span class="small muted">{t('lmore.total_done', { done: priceText(cart) })}</span>}
    </p>
  );
}

/** Whether an item for the kind can have each part: steps and turns for to-do and chores, stars for chores, a price for shopping. */
export const offers = (kind: Kind) => ({
  steps: kind !== 'shopping',
  later: kind === 'todo',
  stars: kind === 'chores',
  turns: kind !== 'shopping',
  price: kind === 'shopping',
});
