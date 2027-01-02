// A list's items, on its page under Lists and on its device's page: the add
// field (a text the list has ticked off or remembers comes back, offered as
// the person types from what the list remembers, read once when the field is
// first used), the items to do in their order (moved by their grip: dragged
// with a mouse, a pen or a finger, or with the arrow keys), with their due
// date and who added them when it was someone else, then the ones done, the
// last ticked off first, each with who ticked it off and when. Ticking off,
// removing and "Remove what is done" are confirmed with Undo. The list is read
// once (GET /lists/{id}); changes arrive item by item on the topic `list:<id>`.
// A list's kind chooses its view: a shopping list's is shop/ShopView.tsx,
// a to-do list's and a list of chores' todo/TodoView.tsx, each a chunk of
// its own.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, TextField, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { onTopic, useTopics } from '../state/live';
import { session } from '../state/system';
import { toast } from '../state/toasts';
import { date, formatPrefs, when } from '../text/format';
import { t } from '../text/t';
import { type By, type Gone, type Item, type Kind, type List, lists, merge, offerListUndo, removed, sameText, warn, whoName } from './api';
import { ListEvents } from './events';
import './lists.css';

const ShopView = lazyPart(() => import('./shop/ShopView').then((x) => x.ShopView));
const TodoView = lazyPart(() => import('./todo/TodoView').then((m) => m.TodoView));

/** Today in the home's time zone, as 2026-11-08. */
function today(): string {
  const tz = formatPrefs.value.timeZone || undefined;
  return new Intl.DateTimeFormat('en-CA', { timeZone: tz, year: 'numeric', month: '2-digit', day: '2-digit' }).format(new Date());
}

const isDate = (d: string) => d.length === 10;

/** A due date as the person reads it; a time when it has one. */
function dueText(d: string): string {
  if (!isDate(d)) return when(d);
  const [y, m, day] = d.split('-').map(Number);
  return date(Date.UTC(y!, m! - 1, day!, 12));
}

const isDue = (d: string | undefined) => !!d && (isDate(d) ? d <= today() : Date.parse(d) <= Date.now());

/** The date and time fields as the API takes them: a date, or an instant when a time is given. */
function dueValue(day: string, at: string): string | undefined {
  if (!day && !at) return undefined;
  const d = day || today();
  return at ? new Date(`${d}T${at}`).toISOString() : d;
}

/** A due value back to the date and time fields, in this browser's time. */
function dueFields(due: string | undefined): [string, string] {
  if (!due) return ['', ''];
  if (isDate(due)) return [due, ''];
  const x = new Date(due);
  const p = (n: number) => String(n).padStart(2, '0');
  return [`${x.getFullYear()}-${p(x.getMonth() + 1)}-${p(x.getDate())}`, `${p(x.getHours())}:${p(x.getMinutes())}`];
}

function DueFields({ day, at, setDay, setAt }: { day: string; at: string; setDay: (v: string) => void; setAt: (v: string) => void }) {
  return (
    <div class="list-due">
      <TextField label={t('list.due_date')} type="date" value={day} onValue={setDay} />
      <TextField label={t('list.due_time')} type="time" value={at} onValue={setAt} />
    </div>
  );
}

/** Who did it, small: a person's avatar, a wall panel's or a rule's sign; the words for a screen reader and on hover. */
function WhoMark({ by, label }: { by: By; label: string }) {
  return (
    <span class="list-who" title={label}>
      {by.by === 'person' ? <Avatar id={by.id} name={whoName(by)} size="sm" status={false} /> : <Icon name={by.by === 'panel' ? 'monitor' : 'wand'} size={16} />}
      <span class="visually-hidden">{label}</span>
    </span>
  );
}

/** An item being dragged: which, where the pointer is, and before which of the other items to do it would land. */
interface Drag {
  id: string;
  text: string;
  x: number;
  y: number;
  before: number;
}

/** The index among the items to do (but the one dragged) that a point is above. */
function dropAt(list: HTMLElement | null, y: number, id: string): number {
  const rows = [...(list?.querySelectorAll<HTMLElement>('[data-item]') ?? [])].filter((r) => r.dataset.item !== id);
  const i = rows.findIndex((r) => {
    const b = r.getBoundingClientRect();
    return y < b.top + b.height / 2;
  });
  return i < 0 ? rows.length : i;
}

export function ListPanel({ device, control, kind: chosen, onList }: { device: Device; control: boolean; kind?: Kind; onList?: (l: List) => void }) {
  const topic = `list:${device.id}`;
  useTopics(topic);
  const [items, setItems] = useState<Item[] | undefined>();
  const [list, setList] = useState<List | undefined>();
  const [read, setKind] = useState<Kind>('todo');
  const kind = chosen ?? read;
  const [text, setText] = useState('');
  const [day, setDay] = useState('');
  const [at, setAt] = useState('');
  const [due, setDue] = useState(false);
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState<Item | null>(null);
  const [known, setKnown] = useState<string[] | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragNow = useRef<Drag | null>(null);
  const openList = useRef<HTMLUListElement>(null);
  const me = session.value?.person.id;
  const got = (l: List) => {
    setItems(merge([], l.items ?? []));
    setKind(l.kind);
    setList(l);
    onList?.(l);
  };
  const changed = (x: (Item | Gone)[]) => setItems((cur) => merge(cur ?? [], x));
  useEffect(() => {
    let live = true;
    lists.get(device.id).then((l) => live && got(l), warn);
    const off = onTopic(topic, (m) => {
      if (m.type === 'state' && m.data) got(m.data as List);
      else if (m.type === 'changed' && Array.isArray(m.data)) changed(m.data as Item[]);
    });
    return () => {
      live = false;
      off();
    };
  }, [device.id]);
  const open = (items ?? []).filter((x) => !x.done);
  const done = (items ?? []).filter((x) => x.done).sort((a, b) => (b.done_at ?? '').localeCompare(a.done_at ?? ''));

  /** Moves an item right after another to do, or first: at once here, then as the hub answers. */
  const move = (id: string, after: string | null) => {
    setItems((cur) => {
      const all = cur ?? [];
      const rest = all.filter((x) => x.id !== id);
      const anchor = after ? rest.findIndex((x) => x.id === after) : -1;
      const prev = anchor >= 0 ? rest[anchor]!.position : (rest[0]?.position ?? 0) - 2;
      const next = rest[anchor + 1]?.position ?? prev + 2;
      return merge(all, all.filter((x) => x.id === id).map((x) => ({ ...x, position: (prev + next) / 2 })));
    });
    void lists
      .change(device.id, id, { after })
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
      const n = { ...d, x: e.clientX, y: e.clientY, before: dropAt(openList.current, e.clientY, d.id) };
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
      const rest = open.filter((x) => x.id !== d.id);
      const from = open.findIndex((x) => x.id === d.id);
      if (d.before === from) return;
      move(d.id, d.before > 0 ? rest[d.before - 1]!.id : null);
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
    const d = { id: it.id, text: it.text, x: e.clientX, y: e.clientY, before: open.findIndex((x) => x.id === it.id) };
    dragNow.current = d;
    setDrag(d);
  };

  const keyMove = (e: KeyboardEvent, it: Item) => {
    const i = open.findIndex((x) => x.id === it.id);
    let after: string | null | undefined;
    if (e.key === 'ArrowUp' && i > 0) after = i > 1 ? open[i - 2]!.id : null;
    else if (e.key === 'ArrowDown' && i < open.length - 1) after = open[i + 1]!.id;
    else if (e.key === 'Home' && i > 0) after = null;
    else if (e.key === 'End' && i < open.length - 1) after = open[open.length - 1]!.id;
    if (after === undefined) return;
    e.preventDefault();
    move(it.id, after);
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

  const add = async () => {
    const s = text.trim();
    if (!s) return;
    setBusy(true);
    try {
      const was = items?.find((x) => sameText(x.text, s));
      const d = dueValue(day, at);
      const it = await lists.addItem(device.id, { text: s, ...(d ? { due: d } : {}) });
      if (was?.id === it.id && !was.done) toast({ tone: 'info', text: t('list.already', { text: it.text }) });
      else if (was?.id === it.id && !it.done) toast({ tone: 'ok', text: t('list.brought_back', { text: it.text }) });
      changed([it]);
      setText('');
      setDay('');
      setAt('');
      setDue(false);
    } catch (e) {
      warn(e);
    } finally {
      setBusy(false);
    }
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

  /** What the list remembers, for the add field's suggestions: read once, when the field is first used. */
  const remember = () => {
    if (known) return;
    setKnown([]);
    lists.remembered(device.id).then(
      (r) => setKnown(r.map((x) => x.text)),
      () => undefined,
    );
  };

  if (!items) return <div aria-busy="true" />;
  if (kind === 'shopping' && list)
    return (
      <>
        <ListEvents list={device.id} />
        <ShopView device={device} control={control} list={list} items={items} changed={changed} got={got} />
      </>
    );
  if (kind === 'todo' || kind === 'chores')
    return (
      <>
        <ListEvents list={device.id} />
        <TodoView device={device} control={control} kind={kind} items={items} changed={changed} got={got} list={list} />
      </>
    );
  const suggest = (known ?? []).filter((k) => !open.some((x) => sameText(x.text, k)));
  const datalist = `list-known-${device.id}`;

  const line = <li class="list-drop-line" key="drop-line" aria-hidden="true" />;
  const row = (it: Item, dragged = false) => (
      <li class={cx('list-item', it.done && 'is-done', dragged && 'is-dragged')} key={it.id} data-item={it.done ? undefined : it.id}>
        {control && it.done && <span class="list-grip-space" aria-hidden="true" />}
        {control && !it.done && (
          <button
            type="button"
            class="list-grip"
            data-grip={it.id}
            aria-label={t('list.move', { text: it.text })}
            onPointerDown={(e) => grab(e, it)}
            onKeyDown={(e) => keyMove(e, it)}
          >
            <Icon name="grip" size={16} />
          </button>
        )}
        <input type="checkbox" class="list-check" checked={it.done} disabled={!control} aria-label={it.text} onChange={() => tick(it)} />
        <button type="button" class="list-text" disabled={!control} onClick={() => setEditing(it)}>
          <span>{it.text}</span>
          {it.due && !it.done && <span class={cx('small', isDue(it.due) ? 'list-late' : 'muted')}>{t('list.due_on', { when: dueText(it.due) })}</span>}
          {it.done && it.done_at && <span class="small muted list-done-by">{t('list.done_by', { who: whoName(it.done_by), when: when(it.done_at) })}</span>}
        </button>
        {!it.done && it.added_by && !(it.added_by.by === 'person' && it.added_by.id === me) && <WhoMark by={it.added_by} label={t('list.added_by', { who: whoName(it.added_by) })} />}
      </li>
  );
  // The items to do, with the line where a dragged one would land.
  let k = 0;
  const openRows = open.flatMap((it) => {
    if (drag?.id === it.id) return [row(it, true)];
    const here = drag && k === drag.before;
    k++;
    return here ? [line, row(it)] : [row(it)];
  });
  if (drag && drag.before >= k) openRows.push(line);

  return (
    <div class={cx('stack-sm', 'list-panel', `list-${kind}`)}>
      {control && (
        <form
          class="list-add"
          onSubmit={(e) => {
            e.preventDefault();
            void add();
          }}
        >
          <TextField label={t('list.add_item')} value={text} onValue={setText} maxLength={200} list={datalist} autoComplete="off" onFocus={remember} />
          <datalist id={datalist}>
            {suggest.map((k) => (
              <option value={k} key={k} />
            ))}
          </datalist>
          {due && <DueFields day={day} at={at} setDay={setDay} setAt={setAt} />}
          <div class="cluster">
            <Button type="submit" variant="primary" icon="plus" busy={busy} disabled={!text.trim()}>
              {t('common.add')}
            </Button>
            {!due && (
              <Button variant="ghost" icon="clock" onClick={() => setDue(true)}>
                {t('list.add_due')}
              </Button>
            )}
          </div>
        </form>
      )}
      {!items.length && <p class="muted">{t(`list.empty.${kind}`)}</p>}
      {open.length > 0 && (
        <ul class="list-items" ref={openList}>
          {openRows}
        </ul>
      )}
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
      {editing && <ItemDialog list={device.id} item={editing} onClose={() => setEditing(null)} onDone={(x) => changed([x])} onRemove={remove} />}
    </div>
  );
}

function ItemDialog({ list, item, onClose, onDone, onRemove }: { list: string; item: Item; onClose: () => void; onDone: (x: Item) => void; onRemove: (x: Item) => Promise<void> }) {
  const [text, setText] = useState(item.text);
  const [first, second] = dueFields(item.due);
  const [day, setDay] = useState(first);
  const [at, setAt] = useState(second);
  const [busy, setBusy] = useState(false);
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
  const save = () => run(async () => onDone(await lists.change(list, item.id, { text: text.trim(), due: dueValue(day, at) ?? null })));
  const added = item.added_by ? t('list.added_by_when', { who: whoName(item.added_by), when: when(item.added) }) : t('list.added_when', { when: when(item.added) });
  const ticked = item.done_at && (item.done_by ? t('list.done_by_when', { who: whoName(item.done_by), when: when(item.done_at) }) : t('list.done_when', { when: when(item.done_at) }));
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
      <DueFields day={day} at={at} setDay={setDay} setAt={setAt} />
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
