// "What to show", which the Calendar tab's Calendars button opens (loaded
// when first opened): every person and every calendar with a switch, the
// calendars shown at once behind it. Under the button from 600 px on, a sheet
// from the bottom on a phone, by the kit's dialog. A person's switch hides or
// shows that person's events, wherever they stand; a calendar's switch that
// calendar (choice.ts). A calendar of one person alone stands under them; the
// others follow, then the holidays. "Only this" shows one calendar alone. At
// its foot: everything again, what shows saved as a view (a set in the API,
// store.ts), and the person's views to manage: renamed, removed, one made of
// what shows.
import type { ComponentChildren } from 'preact';
import { useEffect, useId, useRef, useState } from 'preact/hooks';
import type { Person } from '../api/types';
import { Avatar } from '../kit/avatar';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, IconButton, Switch, TextField, cx } from '../kit/kit';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { type Calendar, isLayer } from './api';
import { withCalendar } from './choice';
import { type Selection, calendarsOf, personOn, setLabel, setView, soleOf, useCalendars } from './store';
import './show.css';

/** How many views a person has at most, as the API says. */
const MOST = 20;

/** The id a new view gets: its name in small letters, made unique. */
function viewId(name: string, taken: string[]): string {
  const base =
    name
      .toLocaleLowerCase()
      .normalize('NFD')
      .replace(/[^a-z0-9]+/g, '_')
      .replace(/^_+|_+$/g, '')
      .slice(0, 24) || 'set';
  let id = base;
  for (let i = 2; taken.includes(id); i++) id = `${base}_${i}`;
  return id;
}

/** What a view keeps of what shows. */
const kept = (sel: Selection) => ({
  calendars: sel.calendars,
  people: sel.people.length ? sel.people : undefined,
  without: sel.without?.length ? sel.without : undefined,
  nothing: sel.nothing || undefined,
});

/** Makes a view of what shows; answers its id. */
function makeView(name: string, sel: Selection): string {
  let id = '';
  setView((v) => {
    id = viewId(name, v.sets.map((s) => s.id));
    return { ...v, sets: [...v.sets, { id, name, ...kept(sel) }] };
  });
  return id;
}

/** A calendar's fault, with its words. */
function Fault({ c }: { c: Calendar }) {
  if (!c.state || c.state === 'ok') return null;
  return (
    <span class="show-fault">
      <Icon name="warn" size={14} />
      {t(`cal.state_${c.state}` as 'cal.state_stale', { name: c.name, count: c.left_out ?? 0 })}
    </span>
  );
}

/** One line: whose or which, a switch, and with `onOnly` "Only this". A press anywhere on it switches. */
function Line({ mark, name, sub, on, inner, onFlip, onOnly }: { mark: ComponentChildren; name: ComponentChildren; sub?: ComponentChildren; on: boolean; inner?: boolean; onFlip: () => void; onOnly?: () => void }) {
  const id = useId();
  return (
    <li class={cx('show-line', inner && 'is-inner')} onClick={onFlip}>
      <span class="show-mark">{mark}</span>
      <span class="show-text">
        <span id={id}>{name}</span>
        {sub}
      </span>
      {onOnly && (
        <button
          type="button"
          class="btn btn-ghost btn-sm show-only"
          id={`${id}-o`}
          aria-labelledby={`${id}-o ${id}`}
          onClick={(e) => {
            e.stopPropagation();
            onOnly();
          }}
        >
          {t('cal.only_this')}
        </button>
      )}
      <Switch size="sm" checked={on} onChange={onFlip} labelledBy={id} />
    </li>
  );
}

function Group({ title, children }: { title: string; children: ComponentChildren }) {
  const id = useId();
  return (
    <section aria-labelledby={id}>
      <h3 id={id} class="show-head">
        {title}
      </h3>
      <ul class="show-list">{children}</ul>
    </section>
  );
}

/** What shows, saved: as a view of its own with a name, or into the one it began from. */
function SaveView({ sel, set, onSaved, onClose }: { sel: Selection; set: string; onSaved: (id: string) => void; onClose: () => void }) {
  const { view } = useCalendars();
  const sets = view?.sets ?? [];
  const from = sets.find((s) => s.id === set);
  const [name, setName] = useState('');
  const form = useRef<HTMLFormElement>(null);
  useEffect(() => form.current?.querySelector?.('input')?.focus(), []);
  const saved = (id: string, what: string) => {
    toast({ tone: 'ok', text: t('cal.saved', { what }) });
    onSaved(id);
  };
  const make = () => {
    const n = name.trim();
    if (n) saved(makeView(n, sel), n);
  };
  return (
    <form
      class="show-save"
      ref={form}
      onSubmit={(e) => {
        e.preventDefault();
        make();
      }}
    >
      {sets.length < MOST && (
        <div class="show-name">
          <TextField label={t('cal.views_name')} value={name} onValue={setName} maxLength={40} placeholder={t('cal.set_new_hint')} />
          <Button type="submit" variant="primary" disabled={!name.trim()}>
            {t('common.save')}
          </Button>
        </div>
      )}
      <div class="cluster">
        {from && (
          <Button
            size="sm"
            onClick={() => {
              setView((v) => ({ ...v, sets: v.sets.map((s) => (s.id === set ? { ...s, ...kept(sel) } : s)) }));
              saved(set, setLabel(from));
            }}
          >
            {t('cal.sel_save', { name: setLabel(from) })}
          </Button>
        )}
        <Button size="sm" variant="quiet" onClick={onClose}>
          {t('common.cancel')}
        </Button>
      </div>
    </form>
  );
}

/** The person's views: renamed, removed, one made of what shows. */
function ViewsDialog({ current, sel, onClose }: { current: string; sel: Selection; onClose: () => void }) {
  const { view } = useCalendars();
  const [name, setName] = useState('');
  const sets = view?.sets ?? [];
  const make = () => {
    const n = name.trim();
    if (!n) return;
    makeView(n, sel);
    setName('');
  };
  return (
    <Dialog open title={t('cal.views_manage')} description={t('cal.views_text')} onClose={onClose} onSubmit={make}>
      <ul class="stack-sm show-views">
        {sets.map((s) => (
          <li key={s.id} class="cluster">
            <input
              class="input grow"
              aria-label={t('cal.views_name')}
              value={setLabel(s)}
              maxLength={40}
              onChange={(e) => {
                const v = (e.target as HTMLInputElement).value.trim();
                if (v) setView((x) => ({ ...x, sets: x.sets.map((y) => (y.id === s.id ? { ...y, name: v } : y)) }));
              }}
            />
            {s.id !== current && sets.length > 1 && <IconButton icon="trash" size="sm" label={t('common.remove')} onClick={() => setView((x) => ({ ...x, sets: x.sets.filter((y) => y.id !== s.id) }))} />}
          </li>
        ))}
      </ul>
      {sets.length < MOST && (
        <div class="show-name">
          <TextField label={t('cal.views_new')} value={name} onValue={setName} maxLength={40} placeholder={t('cal.set_new_hint')} />
          <Button type="submit" icon="plus" disabled={!name.trim()}>
            {t('common.add')}
          </Button>
        </div>
      )}
    </Dialog>
  );
}

export function ShowPanel({
  all,
  who,
  sel,
  set,
  changed,
  onPerson,
  onSelect,
  onSet,
  onClose,
}: {
  all: Calendar[];
  /** The people the reader knows whose calendars there are. */
  who: Person[];
  sel: Selection;
  set: string;
  /** What shows is other than the set. */
  changed: boolean;
  /** A person's switch, as in the row. */
  onPerson: (id: string) => void;
  onSelect: (s: Selection) => void;
  onSet: (id: string) => void;
  onClose: () => void;
}) {
  const [saving, setSaving] = useState(false);
  const [managing, setManaging] = useState(false);
  const foot = useRef<HTMLDivElement>(null);
  // A button of the foot that was pressed and is there no more gives the focus to the last one, which always is.
  const began = useRef(false);
  useEffect(() => {
    if (began.current && !saving) (foot.current?.lastElementChild as HTMLElement | null | undefined)?.focus();
    began.current = saving;
  }, [saving]);
  const shown = new Set(calendarsOf(sel, all).map((c) => c.id));
  /** The person a calendar stands with: the one it belongs to alone, when the reader knows them. */
  const own = (c: Calendar) => who.find((p) => p.id === soleOf(c));
  const dot = (c: Calendar) => <span class="show-dot" style={{ '--cal-c': `var(--cal-${c.colour ?? 'slate'})` }} />;
  /** A calendar's line; under its person it says whose only to a screen reader, and one named after them is "Calendar". */
  const line = (c: Calendar, p?: Person) => (
    <Line
      key={c.id}
      inner={!!p}
      mark={dot(c)}
      name={
        p ? (
          <>
            <span class="visually-hidden">{p.name}: </span>
            {c.name === p.name ? t('nav.calendar') : c.name}
          </>
        ) : (
          c.name
        )
      }
      sub={<Fault c={c} />}
      on={shown.has(c.id)}
      onFlip={() => onSelect(withCalendar(sel, c, !shown.has(c.id), all))}
      onOnly={() => onSelect({ calendars: [c.id], people: [] })}
    />
  );
  const rest = all.filter((c) => !own(c));
  const layers = rest.filter((c) => isLayer(c.id));
  const others = rest.filter((c) => !isLayer(c.id));
  if (managing) return <ViewsDialog current={set} sel={sel} onClose={onClose} />;
  return (
    <Dialog
      key="show"
      open
      size="sm"
      title={t('cal.what_shows')}
      onClose={onClose}
      footer={
        saving && changed ? (
          <SaveView
            sel={sel}
            set={set}
            onSaved={(id) => {
              setSaving(false);
              onSet(id);
            }}
            onClose={() => setSaving(false)}
          />
        ) : (
          <div class="show-foot" ref={foot}>
            {(shown.size < all.length || !!sel.without?.length) && (
              <Button
                size="sm"
                onClick={() => {
                  onSelect({ calendars: [], people: [] });
                  (foot.current?.lastElementChild as HTMLElement | null)?.focus();
                }}
              >
                {t('cal.show_everything')}
              </Button>
            )}
            {changed && (
              <Button size="sm" onClick={() => setSaving(true)}>
                {t('cal.views_save')}
              </Button>
            )}
            <Button size="sm" variant="ghost" onClick={() => setManaging(true)}>
              {t('cal.views_manage')}
            </Button>
          </div>
        )
      }
    >
      <div class="cal-show">
        {who.length > 0 && (
          <Group title={t('nav.people')}>
            {who.map((p) => [
              <Line key={p.id} mark={<Avatar id={p.id} name={p.name} colour={p.colour} status={false} />} name={p.name} on={personOn(sel, p.id, all)} onFlip={() => onPerson(p.id)} />,
              ...all.filter((c) => own(c) === p).map((c) => line(c, p)),
            ])}
          </Group>
        )}
        {others.length > 0 && <Group title={t('cal.calendars')}>{others.map((c) => line(c))}</Group>}
        {layers.length > 0 && <Group title={t('cal.holidays')}>{layers.map((c) => line(c))}</Group>}
      </div>
    </Dialog>
  );
}
