// A to-do list's and a list of chores' items (ListPanel draws this for the
// kinds todo and chores, with the items it reads and follows). A to-do
// list: what is Important first (a flag as well as a colour), then the rest
// in their order, each with its due date in words (late ones marked), how
// it repeats in a sentence, who it is for and a sign when it has a note;
// then what is done. A list of chores: today's chores by part of the day
// (morning, afternoon, evening, then any time), large to tap, each with its
// icon or emoji, those done today ticked in their place; above them each
// person's progress, and a short celebration when someone's chores of the
// day are done. An item for several people shows each person's avatar, a
// share each ticks off. On a wall panel a tick asks "Who did it?". Ticking
// a repeating item moves it to its next time, confirmed with Undo. What
// More options set up is drawn for everyone (more/marks.tsx): steps, stars,
// tags, whose turn it is, photos, saved views, items kept out of sight
// until nearer their date, and a list of chores' stars and rewards; their
// sheets load with the switch.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Device } from '../../api/types';
import { Avatar } from '../../kit/avatar';
import { Icon } from '../../kit/icons';
import { Button, cx } from '../../kit/kit';
import { may, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { when } from '../../text/format';
import { t } from '../../text/t';
import { type Gone, type Item, type Kind, type List, lists, offerListUndo, removed, warn, whoName } from '../api';
import { AddField } from '../shop/AddField';
import { ItemMarks, PhotoThumb, ViewTabs, inView, shownBy, useHead, useParts, useView } from '../more/marks';
import { Rewards, afterAnswer } from '../more/Rewards';
import { changedIn } from './store';
import { ItemSheet } from './ItemSheet';
import { Celebration, Flag, PersonMark, Shares, WhoDialog, cheerIfDone, onPanel, personName, usePeople } from './who';
import { PARTS, choresOf, choresPeople, dayOf, doneToday, dueWords, forToday, isEach, isLate, repeatWords, useDay } from './words';
import './todo.css';

interface Props {
  device: Device;
  control: boolean;
  kind: Kind;
  items: Item[];
  changed: (x: (Item | Gone)[]) => void;
  got: (l: List) => void;
  /** The list, for its parts of More options. */
  list?: List;
}

/** An item being dragged within its group: which, where the pointer is, and before which other item of the group it would land. */
interface Drag {
  id: string;
  group: string;
  text: string;
  x: number;
  y: number;
  before: number;
}

/** The index among a group's items (but the one dragged) that a point is above. */
function dropAt(group: HTMLElement | null, y: number, id: string): number {
  const rows = [...(group?.querySelectorAll<HTMLElement>('[data-item]') ?? [])].filter((r) => r.dataset.item !== id);
  const i = rows.findIndex((r) => {
    const b = r.getBoundingClientRect();
    return y < b.top + b.height / 2;
  });
  return i < 0 ? rows.length : i;
}

const byOrder = (a: Item, b: Item) => Number(!!b.important) - Number(!!a.important) || a.position - b.position;

export function TodoView({ device, control, kind, items: all0, changed, got, list }: Props) {
  const chores = kind === 'chores';
  const day = useDay();
  usePeople();
  const me = session.value?.person.id;
  // The list's parts as its topic sends them, a saved view, items kept out of sight, the sheets.
  const [head, setHead] = useState<List | undefined>(list);
  const heard = useHead(device.id, list);
  useEffect(() => setHead(heard), [heard]);
  const [view, viewId, setView] = useView(device.id, head?.views);
  const M = useParts();
  const configure = may('configure', { device: device.id, place: device.place });
  const items = view ? all0.filter((x) => inView(x, view, me, day)) : all0;
  const notYet = chores ? [] : items.filter((x) => !shownBy(x, day));
  const [editing, setEditing] = useState<Item | null>(null);
  const [asking, setAsking] = useState<Item | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragNow = useRef<Drag | null>(null);
  const groupsRef = useRef<Record<string, HTMLUListElement | null>>({});
  const all = useRef(all0);
  all.current = all0;

  // The groups: a list of chores by part of the day (what is done today
  // stays in its place); a to-do list as one, Important first.
  const showToday = (it: Item) => (chores ? forToday(it, day) : !it.done && shownBy(it, day));
  const open = items.filter(showToday).sort(byOrder);
  const groups: { key: string; title?: string; items: Item[] }[] = chores
    ? [...PARTS, 'any' as const].map((p) => ({ key: p, title: t(`todo.part.${p}`), items: open.filter((x) => (x.part ?? 'any') === p) })).filter((g) => g.items.length > 0)
    : [{ key: 'all', items: open }];
  const done = items.filter((x) => x.done && !showToday(x)).sort((a, b) => (b.done_at ?? '').localeCompare(a.done_at ?? ''));
  const later = chores ? items.filter((x) => !x.done && !showToday(x)).sort((a, b) => (a.due ?? '').localeCompare(b.due ?? '')) : [];

  /** Ticks off or puts back, for a person when given; with Undo, the next time of a repeat, and the celebration. */
  const tick = (it: Item, doneNow: boolean, who?: string) => {
    const before = all.current;
    const guess = isEach(it) && who ? { ...it, shares: doneNow ? [...(it.shares ?? []), { person: who, at: new Date().toISOString() }] : (it.shares ?? []).filter((s) => s.person !== who) } : { ...it, done: doneNow && !it.repeat, done_at: doneNow ? new Date().toISOString() : undefined };
    changed([guess]);
    void lists
      .change(device.id, it.id, { done: doneNow, ...(who ? { who } : {}) })
      .then((x) => {
        changed([x]);
        changedIn(device.id, [x]);
        const say = doneNow && x.repeat && !x.done && x.due && !isEach(x) ? t('todo.done_next', { text: x.text, when: dueWords(x.due) }) : isEach(x) && who ? t('todo.share_ticked', { text: x.text, who: personName(who) }) : t('list.ticked', { text: x.text });
        if (doneNow) offerListUndo(device.id, say, x.undo, got);
        if (doneNow && chores) cheerIfDone(before, before.map((y) => (y.id === x.id ? x : y)), who ?? (isEach(x) ? undefined : (x.for?.length === 1 ? x.for[0] : undefined)) ?? me);
      })
      .catch((e) => {
        changed([it]);
        warn(e);
      });
  };

  /** A tick on its box: on a wall panel a chore asks who did it first. */
  const tap = (it: Item) => {
    if (!it.done && !doneToday(it, day) && chores && onPanel()) return setAsking(it);
    if (doneToday(it, day) && it.repeat && !it.done) return toast({ tone: 'info', text: t('todo.done_today_again', { text: it.text, when: it.due ? dueWords(it.due) : '' }) });
    tick(it, !it.done);
  };

  /** A share's avatar: that person's share ticked off or put back. */
  const share = (it: Item, person: string, doneNow: boolean) => tick(it, doneNow, person);

  /** An item the add field added or brought back. */
  const added = (it: Item) => {
    changed([it]);
    changedIn(device.id, [it]);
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
    changedIn(device.id, removed(r.removed));
    offerListUndo(device.id, t('list.removed', { text: it.text }), r.undo, got);
  };

  /** Moves an item right after another, or first: at once here, then as the hub answers. */
  const move = (id: string, after: string | null) => {
    const cur = all.current;
    const rest = cur.filter((x) => x.id !== id).sort((a, b) => a.position - b.position);
    const anchor = after ? rest.findIndex((x) => x.id === after) : -1;
    const prev = anchor >= 0 ? rest[anchor]!.position : (rest[0]?.position ?? 0) - 2;
    const next = rest[anchor + 1]?.position ?? prev + 2;
    changed(cur.filter((x) => x.id === id).map((x) => ({ ...x, position: (prev + next) / 2 })));
    void lists
      .change(device.id, id, { after })
      .then((x) => changed([x]))
      .catch((e) => {
        warn(e);
        void lists.get(device.id).then(got, () => undefined);
      });
  };

  /** Where an item lands among the items of its group: after the one before it, or before the group's first. */
  const placeIn = (group: Item[], id: string, before: number) => {
    const rest = group.filter((x) => x.id !== id);
    if (before > 0) return move(id, rest[before - 1]!.id);
    const first = rest[0];
    if (!first) return;
    const ordered = [...all.current].sort((a, b) => a.position - b.position).filter((x) => x.id !== id);
    const i = ordered.findIndex((x) => x.id === first.id);
    move(id, i > 0 ? ordered[i - 1]!.id : null);
  };

  useEffect(() => {
    if (!drag) return;
    const moveTo = (e: PointerEvent) => {
      const d = dragNow.current;
      if (!d) return;
      e.preventDefault();
      if (e.clientY < 72) window.scrollBy(0, -14);
      else if (e.clientY > window.innerHeight - 72) window.scrollBy(0, 14);
      const n = { ...d, x: e.clientX, y: e.clientY, before: dropAt(groupsRef.current[d.group] ?? null, e.clientY, d.id) };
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
      const g = groups.find((x) => x.key === d.group)?.items ?? [];
      if (d.before === g.findIndex((x) => x.id === d.id)) return;
      placeIn(g, d.id, d.before);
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

  const grab = (e: PointerEvent, it: Item, group: Item[], key: string) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const d = { id: it.id, group: key, text: it.text, x: e.clientX, y: e.clientY, before: group.findIndex((x) => x.id === it.id) };
    dragNow.current = d;
    setDrag(d);
  };

  const keyMove = (e: KeyboardEvent, it: Item, group: Item[]) => {
    const i = group.findIndex((x) => x.id === it.id);
    let to: number | undefined;
    if (e.key === 'ArrowUp' && i > 0) to = i - 1;
    else if (e.key === 'ArrowDown' && i < group.length - 1) to = i + 1;
    else if (e.key === 'Home' && i > 0) to = 0;
    else if (e.key === 'End' && i < group.length - 1) to = group.length - 1;
    if (to === undefined) return;
    e.preventDefault();
    placeIn(group, it.id, to);
    requestAnimationFrame(() => document.querySelector<HTMLElement>(`[data-grip="${it.id}"]`)?.focus());
  };

  const row = (it: Item, group?: { items: Item[]; key: string }, dragged = false) => {
    const doneNow = it.done || doneToday(it, day);
    const each = isEach(it);
    const late = !doneNow && !!it.due && isLate(it.due);
    // Who added it, unless it is for someone: who it is for says more.
    const added = !doneNow && !it.for?.length && it.added_by && !(it.added_by.by === 'person' && it.added_by.id === me);
    return (
      <li class={cx('list-item', 'todo-item', doneNow && 'is-done', it.important && !doneNow && 'is-important', dragged && 'is-dragged')} key={it.id} data-item={group && !doneNow ? it.id : undefined}>
        {control && group && !doneNow && (
          <button type="button" class="list-grip" data-grip={it.id} aria-label={t('list.move', { text: it.text })} onPointerDown={(e) => grab(e, it, group.items, group.key)} onKeyDown={(e) => keyMove(e, it, group.items)}>
            <Icon name="grip" size={16} />
          </button>
        )}
        {control && (!group || doneNow) && <span class="list-grip-space" aria-hidden="true" />}
        {each && !it.done ? (
          <Shares it={it} control={control} big={chores} onShare={(p, d) => share(it, p, d)} />
        ) : (
          <input type="checkbox" class={cx('list-check', chores && 'todo-check-big')} checked={doneNow} disabled={!control} aria-label={it.text} onChange={() => tap(it)} />
        )}
        {it.icon && (
          <span class="todo-icon" aria-hidden="true">
            {it.icon}
          </span>
        )}
        <button type="button" class="list-text todo-text" disabled={!control} onClick={() => setEditing(it)}>
          <span class="todo-title">
            {it.important && !doneNow && (
              <span class="todo-important" title={t('todo.important')}>
                <Flag size={14} />
                <span class="visually-hidden">{t('todo.important')}</span>
              </span>
            )}
            <span class="todo-words">{it.text}</span>
          </span>
          <span class="todo-meta small">
            {it.due && !it.done && !doneToday(it, day) && (
              <span class={cx('todo-due', late ? 'list-late' : dayOf(it.due) <= day && 'is-today')}>
                <Icon name={late ? 'warn' : 'clock'} size={13} />
                {late && <span class="visually-hidden">{t('todo.late')}</span>}
                {dueWords(it.due)}
              </span>
            )}
            {doneToday(it, day) && it.repeat && !it.done && it.due && <span class="muted">{t('todo.next', { when: dueWords(it.due) })}</span>}
            {it.repeat && (
              <span class="muted todo-repeat">
                <Icon name="refresh" size={13} />
                {repeatWords(it.repeat)}
              </span>
            )}
            {it.has_note && (
              <span class="muted" title={t('todo.has_note')}>
                <Icon name="page" size={13} />
                <span class="visually-hidden">{t('todo.has_note')}</span>
              </span>
            )}
            <ItemMarks it={it} />
            {doneNow && it.done_at && <span class="muted list-done-by">{t('list.done_by', { who: whoName(it.done_by), when: when(it.done_at) })}</span>}
          </span>
        </button>
        <PhotoThumb list={device.id} it={it} />
        {!each && it.for?.length === 1 && <PersonMark id={it.for[0]!} label={t('todo.for', { who: personName(it.for[0]!) })} />}
        {added && <span class="list-who" title={t('list.added_by', { who: whoName(it.added_by) })}>{it.added_by!.by === 'person' ? <Avatar id={it.added_by!.id} name={whoName(it.added_by)} size="sm" status={false} faded /> : <Icon name={it.added_by!.by === 'panel' ? 'monitor' : 'wand'} size={16} />}</span>}
      </li>
    );
  };

  // A group's rows, with the line where a dragged one would land.
  const rows = (g: { key: string; items: Item[] }) => {
    const line = <li class="list-drop-line" key="drop-line" aria-hidden="true" />;
    let k = 0;
    const out = g.items.flatMap((it) => {
      if (drag?.id === it.id) return [row(it, g, true)];
      const here = drag && drag.group === g.key && k === drag.before && !(it.done || doneToday(it, day));
      k++;
      return here ? [line, row(it, g)] : [row(it, g)];
    });
    if (drag && drag.group === g.key && drag.before >= k) out.push(line);
    return out;
  };

  const folks = chores ? choresPeople(all0, day) : [];

  return (
    <div class={cx('stack-sm', 'list-panel', 'todo-panel', `list-${kind}`)}>
      {folks.length > 0 && (
        <ul class="todo-folks" aria-label={t('todo.progress_title')}>
          {folks.map((p) => {
            const c = choresOf(all0, p, day);
            const all = c.done === c.all;
            return (
              <li class={cx('todo-folk', all && 'is-done')} key={p}>
                <Avatar id={p} name={personName(p)} size="md" status={false} />
                <span class="todo-folk-text">
                  <span class="todo-folk-name">{personName(p)}</span>
                  <span class="small muted">{all ? t('todo.all_done') : t('todo.progress', { done: c.done, all: c.all })}</span>
                </span>
                <span class="todo-folk-bar" aria-hidden="true">
                  <span style={{ inlineSize: `${(100 * c.done) / Math.max(1, c.all)}%` }} />
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {control && M && head && <M.MoreBar list={head} kind={kind} items={all0} configure={configure} onList={(l) => setHead((h) => afterAnswer(h, l))} onItems={changed} />}
      {control && <AddField list={device.id} kind={kind} items={all0} onAdded={added} />}
      <ViewTabs views={head?.views} value={viewId} onChange={setView} />
      {!items.length && <p class="muted">{t(`list.empty.${kind}`)}</p>}
      {chores && items.length > 0 && !open.length && <p class="muted">{t('todo.nothing_today')}</p>}
      {groups.map((g) =>
        g.items.length ? (
          <section class="todo-group" key={g.key} aria-label={g.title}>
            {g.title && <h3 class="control-title todo-group-title">{g.title}</h3>}
            <ul class="list-items" ref={(el) => {
                groupsRef.current[g.key] = el;
              }}>
              {rows(g)}
            </ul>
          </section>
        ) : null,
      )}
      {chores && head && <Rewards list={head} control={control} configure={configure} onList={(l) => setHead((h) => afterAnswer(h, l))} />}
      {notYet.length > 0 && (
        <details class="lmore-hidden">
          <summary class="control-title">{t('lmore.not_yet', { count: notYet.length })}</summary>
          <ul class="list-items">{notYet.map((it) => row(it))}</ul>
        </details>
      )}
      {later.length > 0 && (
        <details class="todo-later">
          <summary class="control-title">{t('todo.later', { count: later.length })}</summary>
          <ul class="list-items">{later.map((it) => row(it))}</ul>
        </details>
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
      {editing && (
        <ItemSheet
          list={device.id}
          kind={kind}
          item={editing}
          onClose={() => setEditing(null)}
          onDone={(x) => {
            changed([x]);
            changedIn(device.id, [x]);
          }}
          onRemove={remove}
        />
      )}
      {asking && <WhoDialog it={asking} onPick={(p) => tick(asking, true, p)} onClose={() => setAsking(null)} />}
      <Celebration />
    </div>
  );
}
