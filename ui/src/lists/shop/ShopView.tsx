// A shopping list (docs/development/ui.md, "Lists"): "I'm going shopping"
// (or who is at the shops now), the add field, the items to do grouped by
// the list's sections in their order (empty ones not shown, the rest under
// Other), each with its quantity, whom it is for and who added it, moved by
// its grip within a section or into another (dragged, or with the arrow
// keys), then what is done, the last ticked off first. A tap on an item opens
// its sheet: its text, quantity with − and +, section, whom it is for and due
// date. ListPanel reads the list and follows its items; this view follows
// the list's sections and trip, which come on the same topic as the list
// without its items. What More options set up is drawn for everyone
// (more/marks.tsx): the order of the store chosen, saved views, prices with
// the running total, tags and photos; their sheets load with the switch.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device } from '../../api/types';
import { Avatar } from '../../kit/avatar';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { lazyPart } from '../../kit/lazy';
import { Button, SelectField, TextField, cx } from '../../kit/kit';
import { onTopic } from '../../state/live';
import { panel } from '../../state/panel';
import { loadPeople, people, session } from '../../state/system';
import { date, formatPrefs, num, sinceWhen, when } from '../../text/format';
import { t } from '../../text/t';
import { type By, type Gone, type Item, type List, lists, offerListUndo, removed, warn, whoName } from '../api';
import { ItemMarks, MoreSaid, PhotoThumb, PriceMark, ShopTotal, StorePick, ViewTabs, inStoreOrder, inView, useParts, useStore, useView } from '../more/marks';
import type { Collect } from '../more/parts';
import { AddField } from './AddField';
import { type Section, sectionName, shop } from './api';
import { SectionMark } from './icons';
import { countOf, stepped } from './read';
import './shop.css';

const Sheets = {
  Sections: lazyPart(() => import('./sheets').then((x) => x.SectionsSheet)),
  Trip: lazyPart(() => import('./sheets').then((x) => x.TripSheet)),
};

/** Today in the home's time zone, as 2026-11-08. */
function today(): string {
  const tz = formatPrefs.value.timeZone || undefined;
  return new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date());
}

const isDate = (d: string) => d.length === 10;
function dueText(d: string): string {
  if (!isDate(d)) return when(d);
  const [y, m, day] = d.split('-').map(Number);
  return date(Date.UTC(y!, m! - 1, day!, 12));
}

function WhoMark({ by, label }: { by: By; label: string }) {
  return (
    <span class="list-who" title={label}>
      {by.by === 'person' ? <Avatar id={by.id} name={whoName(by)} size="sm" status={false} /> : <Icon name={by.by === 'panel' ? 'monitor' : 'wand'} size={16} />}
      <span class="visually-hidden">{label}</span>
    </span>
  );
}

/** An item being dragged: which, where the pointer is, and the section and place it would land in. */
interface Drag {
  id: string;
  text: string;
  x: number;
  y: number;
  /** The section's id, '' for Other. */
  group: string;
  before: number;
}

/** The section a point is over and the index among its items (but the one dragged). */
function dropAt(root: HTMLElement | null, y: number, id: string): { group: string; before: number } | null {
  const groups = [...(root?.querySelectorAll<HTMLElement>('[data-group]') ?? [])];
  if (!groups.length) return null;
  let g = groups.find((x) => {
    const b = x.getBoundingClientRect();
    return y >= b.top - 12 && y <= b.bottom + 12;
  });
  if (!g) g = y < groups[0]!.getBoundingClientRect().top ? groups[0] : groups[groups.length - 1];
  const rows = [...g!.querySelectorAll<HTMLElement>('[data-item]')].filter((r) => r.dataset.item !== id);
  const i = rows.findIndex((r) => {
    const b = r.getBoundingClientRect();
    return y < b.top + b.height / 2;
  });
  return { group: g!.dataset.group ?? '', before: i < 0 ? rows.length : i };
}

export function ShopView({ device, control, list, items, changed, got }: { device: Device; control: boolean; list: List; items: Item[]; changed: (x: (Item | Gone)[]) => void; got: (l: List) => void }) {
  const topic = `list:${device.id}`;
  const [head, setHead] = useState<List>(list);
  const [editing, setEditing] = useState<Item | null>(null);
  const [sheet, setSheet] = useState<'sections' | 'trip' | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragNow = useRef<Drag | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const me = session.value?.person.id;
  useEffect(() => setHead(list), [list]);
  useEffect(() => void loadPeople(), []);
  // The list without its items: its sections or its trip changed.
  useEffect(
    () =>
      onTopic(topic, (m) => {
        if (m.type === 'changed' && m.data && !Array.isArray(m.data)) setHead(m.data as List);
      }),
    [topic],
  );
  const sections: Section[] = head.sections ?? list.sections ?? [];
  const trip = head.trip;
  const known = new Set(sections.map((s) => s.id));
  // The store whose order the sections follow, a saved view, More options' sheets.
  const [store, pickStore] = useStore(head);
  const [view, viewId, setView] = useView(device.id, head.views);
  const M = useParts();
  const shownItems = view ? items.filter((x) => inView(x, view, me)) : items;
  const open = shownItems.filter((x) => !x.done);
  const done = shownItems.filter((x) => x.done).sort((a, b) => (b.done_at ?? '').localeCompare(a.done_at ?? ''));
  const groupOf = (it: Item) => (it.section && known.has(it.section) ? it.section : '');
  const groups = [...inStoreOrder(sections, store).map((s) => ({ id: s.id, section: s as Section | undefined })), { id: '', section: undefined }]
    .map((g) => ({ ...g, items: open.filter((x) => groupOf(x) === g.id) }))
    .filter((g) => g.items.length > 0);

  /** Moves an item right after another, or first, into a section: at once here, then as the hub answers. */
  const move = (id: string, after: string | null, group: string) => {
    const it = items.find((x) => x.id === id);
    if (!it) return;
    const rest = items.filter((x) => x.id !== id);
    const anchor = after ? rest.findIndex((x) => x.id === after) : -1;
    const prev = anchor >= 0 ? rest[anchor]!.position : (rest[0]?.position ?? 0) - 2;
    const next = rest[anchor + 1]?.position ?? prev + 2;
    const into = group !== groupOf(it) ? { section: group || null } : {};
    changed([{ ...it, position: (prev + next) / 2, ...(group !== groupOf(it) ? { section: group || undefined } : {}) }]);
    void lists
      .change(device.id, id, { after, ...into })
      .then((x) => changed([x]))
      .catch((e) => {
        warn(e);
        void lists.get(device.id).then(got, () => undefined);
      });
  };

  useEffect(() => {
    if (!drag) return;
    const moveTo = (e: PointerEvent) => {
      const d = dragNow.current;
      if (!d) return;
      e.preventDefault();
      if (e.clientY < 72) window.scrollBy(0, -14);
      else if (e.clientY > window.innerHeight - 72) window.scrollBy(0, 14);
      const at = dropAt(root.current, e.clientY, d.id);
      const n = { ...d, x: e.clientX, y: e.clientY, ...(at ?? {}) };
      dragNow.current = n;
      setDrag(n);
    };
    const stop = () => {
      dragNow.current = null;
      setDrag(null);
    };
    const up = () => {
      const d = dragNow.current;
      stop();
      if (!d) return;
      const it = items.find((x) => x.id === d.id);
      if (!it) return;
      const inGroup = open.filter((x) => groupOf(x) === d.group && x.id !== d.id);
      const from = open.filter((x) => groupOf(x) === d.group).findIndex((x) => x.id === d.id);
      if (d.group === groupOf(it) && d.before === from) return;
      move(d.id, d.before > 0 ? inGroup[d.before - 1]!.id : null, d.group);
    };
    const key = (e: KeyboardEvent) => e.key === 'Escape' && stop();
    window.addEventListener('pointermove', moveTo, { passive: false });
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', stop);
    window.addEventListener('keydown', key);
    document.body.classList.add('is-dragging-items');
    return () => {
      window.removeEventListener('pointermove', moveTo);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', stop);
      window.removeEventListener('keydown', key);
      document.body.classList.remove('is-dragging-items');
    };
  }, [!!drag]);

  const grab = (e: PointerEvent, it: Item) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const g = groupOf(it);
    const d = { id: it.id, text: it.text, x: e.clientX, y: e.clientY, group: g, before: open.filter((x) => groupOf(x) === g).findIndex((x) => x.id === it.id) };
    dragNow.current = d;
    setDrag(d);
  };

  /** Up and down within its section; Home and End to its section's first and last place. */
  const keyMove = (e: KeyboardEvent, it: Item) => {
    const g = groupOf(it);
    const mine = open.filter((x) => groupOf(x) === g);
    const i = mine.findIndex((x) => x.id === it.id);
    let after: string | null | undefined;
    if (e.key === 'ArrowUp' && i > 0) after = i > 1 ? mine[i - 2]!.id : null;
    else if (e.key === 'ArrowDown' && i < mine.length - 1) after = mine[i + 1]!.id;
    else if (e.key === 'Home' && i > 0) after = null;
    else if (e.key === 'End' && i < mine.length - 1) after = mine[mine.length - 1]!.id;
    if (after === undefined) return;
    e.preventDefault();
    move(it.id, after, g);
    requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-grip="${it.id}"]`)?.focus());
  };

  const tick = (it: Item) => {
    const doneNow = !it.done;
    changed([{ ...it, done: doneNow, done_at: doneNow ? new Date().toISOString() : undefined }]);
    void lists
      .change(device.id, it.id, { done: doneNow })
      .then((x) => {
        changed([x]);
        offerListUndo(device.id, t('list.ticked', { text: x.text }), x.undo, got);
      })
      .catch((e) => {
        changed([it]);
        warn(e);
      });
  };

  const clear = () =>
    void lists
      .clear(device.id)
      .then((r) => {
        changed(removed(r.removed));
        offerListUndo(device.id, t('list.cleared', { count: r.removed.length }), r.undo, got);
      })
      .catch(warn);

  const remove = async (it: Item) => {
    const r = await lists.remove(device.id, it.id);
    changed(removed(r.removed));
    offerListUndo(device.id, t('list.removed', { text: it.text }), r.undo, got);
  };

  const back = () =>
    void shop.back(device.id).then((l) => {
      setHead((h) => ({ ...h, ...l, trip: l.trip }));
    }, warn);

  // Whom it is for (people's ids, the field of every list), but the person looking.
  const forOf = (it: Item) => (it.for ?? []).filter((p) => p !== me);
  const nameOf = (id: string) => people.value?.find((p) => p.id === id)?.name ?? '';
  const row = (it: Item, dragged = false) => (
    <li class={cx('list-item', 'shop-item', it.done && 'is-done', dragged && 'is-dragged')} key={it.id} data-item={it.done ? undefined : it.id}>
      {control && it.done && <span class="list-grip-space" aria-hidden="true" />}
      {control && !it.done && (
        <button type="button" class="list-grip" data-grip={it.id} aria-label={t('list.move', { text: it.text })} onPointerDown={(e) => grab(e, it)} onKeyDown={(e) => keyMove(e, it)}>
          <Icon name="grip" size={16} />
        </button>
      )}
      <input type="checkbox" class="list-check" checked={it.done} disabled={!control} aria-label={it.quantity ? `${it.text}, ${it.quantity}` : it.text} onChange={() => tick(it)} />
      <button type="button" class="list-text" disabled={!control} onClick={() => setEditing(it)}>
        <span>{it.text}</span>
        {!it.done && forOf(it).length > 0 && <span class="small muted">{t('shop.for', { name: forOf(it).map(nameOf).join(', ') })}</span>}
        {it.due && !it.done && <span class="small muted">{t('list.due_on', { when: dueText(it.due) })}</span>}
        {it.done && it.done_at && <span class="small muted list-done-by">{t('list.done_by', { who: whoName(it.done_by), when: when(it.done_at) })}</span>}
        {!!(it.tags?.length || it.steps) && (
          <span class="todo-meta small">
            <ItemMarks it={it} />
          </span>
        )}
      </button>
      <PhotoThumb list={device.id} it={it} />
      <PriceMark it={it} />
      {it.quantity && <span class="shop-qty">{it.quantity}</span>}
      {!it.done && it.added_by && !(it.added_by.by === 'person' && it.added_by.id === me) && <WhoMark by={it.added_by} label={t('list.added_by', { who: whoName(it.added_by) })} />}
    </li>
  );
  const line = <li class="list-drop-line" key="drop-line" aria-hidden="true" />;
  const rowsOf = (gid: string, of: Item[]) => {
    let k = 0;
    const out = of.flatMap((it) => {
      if (drag?.id === it.id) return [row(it, true)];
      const here = drag && drag.group === gid && k === drag.before;
      k++;
      return here ? [line, row(it)] : [row(it)];
    });
    if (drag && drag.group === gid && drag.before >= k) out.push(line);
    return out;
  };
  // A section that the dragged item came from and would leave empty still shows, so that it can go back.
  const shown = drag && !groups.some((g) => g.id === drag.group) ? [...groups, { id: drag.group, section: sections.find((s) => s.id === drag.group), items: [] as Item[] }] : groups;

  const shopper = trip?.by;
  const mine = shopper?.id === me;
  const others = (people.value ?? []).filter((p) => p.id !== me);
  return (
    <div class="stack-sm list-panel list-shopping shop" ref={root}>
      {trip && (
        <div class={cx('shop-trip', mine && 'is-mine')} role="status">
          <Icon name="cart" size={20} />
          <span class="grow">
            <strong>{mine ? t('shop.trip_mine') : t('shop.trip_other', { name: whoName(shopper) })}</strong>
            <span class="small">{mine ? t('shop.trip_mine_text', { since: sinceWhen(trip.started) }) : t('shop.trip_other_text', { name: whoName(shopper), since: sinceWhen(trip.started) })}</span>
          </span>
          {mine && control && (
            <Button size="sm" onClick={back}>
              {t('shop.trip_end')}
            </Button>
          )}
        </div>
      )}
      {control && (
        <div class="cluster shop-actions">
          {!trip && !panel.value && (
            <Button icon="cart" onClick={() => setSheet('trip')}>
              {t('shop.going')}
            </Button>
          )}
          <Button variant="ghost" icon="list" onClick={() => setSheet('sections')}>
            {t('shop.sections')}
          </Button>
          <StorePick list={head} store={store} onPick={pickStore} />
        </div>
      )}
      {control && M && <M.MoreBar list={head} kind="shopping" items={items} sections={sections} configure={false} onList={(l) => setHead((h) => ({ ...h, ...l }))} onItems={changed} />}
      <ViewTabs views={head.views} value={viewId} onChange={setView} />
      {control && <AddField list={device.id} kind="shopping" items={items} sections={sections} onAdded={(x) => changed([x])} />}
      {!items.length && <p class="muted">{t('list.empty.shopping')}</p>}
      {shown.map((g) => (
        <section class="shop-group" key={g.id || 'other'} aria-labelledby={`sec-${device.id}-${g.id || 'other'}`}>
          <h3 class="shop-section" id={`sec-${device.id}-${g.id || 'other'}`}>
            {g.section ? <SectionMark icon={g.section.icon} color={g.section.color} /> : <span class="shop-mark shop-mark-md is-other" aria-hidden="true" />}
            <span class="grow">{g.section ? sectionName(g.section) : t('shop.other')}</span>
            <span class="count">{num(g.items.length)}</span>
          </h3>
          <ul class="list-items" data-group={g.id}>
            {rowsOf(g.id, g.items)}
          </ul>
        </section>
      ))}
      <ShopTotal items={shownItems} trip={trip} />
      {done.length > 0 && (
        <>
          <div class="cluster list-done-head">
            <h3 class="control-title">{t('list.done_title')}</h3>
            {control && (
              <Button size="sm" variant="ghost" icon="trash" onClick={clear}>
                {t('list.clear_done')}
              </Button>
            )}
          </div>
          <ul class="list-items">{done.map((it) => row(it))}</ul>
        </>
      )}
      {drag && (
        <div class="list-ghost" style={{ left: `${drag.x + 14}px`, top: `${drag.y + 10}px` }} aria-hidden="true">
          <Icon name="grip" size={16} />
          {drag.text}
        </div>
      )}
      {editing && <ItemSheet list={device.id} item={editing} sections={sections} onClose={() => setEditing(null)} onDone={(x) => changed([x])} onRemove={remove} />}
      {sheet === 'sections' && <Sheets.Sections list={device.id} sections={sections} onClose={() => setSheet(null)} onDone={(l) => setHead((h) => ({ ...h, ...l }))} />}
      {sheet === 'trip' && <Sheets.Trip list={device.id} people={others} stores={head.stores} onClose={() => setSheet(null)} onDone={(l) => setHead((h) => ({ ...h, ...l }))} />}
    </div>
  );
}

/** A due date or time back to the date and time fields, in this browser's time. */
function dueFields(due: string | undefined): [string, string] {
  if (!due) return ['', ''];
  if (isDate(due)) return [due, ''];
  const x = new Date(due);
  const p = (n: number) => String(n).padStart(2, '0');
  return [`${x.getFullYear()}-${p(x.getMonth() + 1)}-${p(x.getDate())}`, `${p(x.getHours())}:${p(x.getMinutes())}`];
}

function ItemSheet({ list, item, sections, onClose, onDone, onRemove }: { list: string; item: Item; sections: Section[]; onClose: () => void; onDone: (x: Item) => void; onRemove: (x: Item) => Promise<void> }) {
  const [text, setText] = useState(item.text);
  const [quantity, setQuantity] = useState(item.quantity ?? '');
  const [section, setSection] = useState(item.section && sections.some((s) => s.id === item.section) ? item.section : '');
  const first0 = item.for?.[0] ?? '';
  const [whom, setWhom] = useState(first0);
  const [first, second] = dueFields(item.due);
  const [day, setDay] = useState(first);
  const [at, setAt] = useState(second);
  const [busy, setBusy] = useState(false);
  // More options' group, while the switch is on; it adds what changed in it.
  const M = useParts();
  const collect = useRef<Collect | null>(null);
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    try {
      await f();
      onClose();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
  };
  const due = !day && !at ? null : at ? new Date(`${day || today()}T${at}`).toISOString() : day;
  const save = () =>
    run(async () =>
      onDone(
        await lists.change(list, item.id, {
          text: text.trim(),
          due,
          quantity: quantity.trim() || null,
          section: section || null,
          // Whom it is for, only when changed here: a Simple edit keeps several people as they are.
          ...(whom !== first0 ? { for: whom ? [whom] : null } : {}),
          ...(M ? collect.current?.() : {}),
        }),
      ),
    );
  const count = countOf(quantity);
  const step = (by: 1 | -1) => setQuantity(stepped(quantity, by, (n) => num(n)) ?? '');
  const counted = !quantity.trim() || count !== undefined;
  const added = item.added_by ? t('list.added_by_when', { who: whoName(item.added_by), when: when(item.added) }) : t('list.added_when', { when: when(item.added) });
  const ticked = item.done_at && (item.done_by ? t('list.done_by_when', { who: whoName(item.done_by), when: when(item.done_at) }) : t('list.done_when', { when: when(item.done_at) }));
  const persons = people.value ?? [];
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('list.edit')}
      onSubmit={() => text.trim() && void save()}
      footer={
        <>
          <Button variant="danger" icon="trash" busy={busy} onClick={() => void run(() => onRemove(item))}>
            {t('list.remove')}
          </Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!text.trim()}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('list.item')} value={text} onValue={setText} maxLength={200} required />
      <div class="shop-qty-field">
        <TextField label={t('shop.quantity')} value={quantity} onValue={setQuantity} maxLength={20} placeholder={t('shop.quantity_hint')} />
        {counted && (
          <div class="shop-steps" role="group" aria-label={t('shop.quantity')}>
            <Button icon="minus" aria-label={t('shop.less')} title={t('shop.less')} disabled={!quantity.trim()} onClick={() => step(-1)} />
            <Button icon="plus" aria-label={t('shop.more')} title={t('shop.more')} onClick={() => step(1)} />
          </div>
        )}
      </div>
      <SelectField label={t('shop.section')} value={section} onValue={setSection} options={[...sections.map((s) => ({ value: s.id, label: sectionName(s) })), { value: '', label: t('shop.other') }]} />
      {persons.length > 1 && <SelectField label={t('shop.for_whom')} value={whom} onValue={setWhom} options={[{ value: '', label: t('shop.anyone') }, ...persons.map((p) => ({ value: p.id, label: p.name }))]} />}
      <div class="list-due">
        <TextField label={t('list.due_date')} type="date" value={day} onValue={setDay} />
        <TextField label={t('list.due_time')} type="time" value={at} onValue={setAt} />
      </div>
      {M ? (
        <M.ItemMore
          list={list}
          kind="shopping"
          item={item}
          register={(c) => {
            collect.current = c;
          }}
          onItem={onDone}
        />
      ) : (
        <MoreSaid it={item} />
      )}
      <p class="small muted list-history">
        {added}
        {ticked && (
          <>
            <br />
            {ticked}
          </>
        )}
      </p>
    </Dialog>
  );
}
