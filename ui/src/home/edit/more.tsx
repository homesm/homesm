// "More options" in the home screen's editor, a chunk loaded when the switch
// is on (moreLoad.ts). It adds a card's extra group at the end of its sheet:
// when the card shows, as all of or any of several tests (the time and days,
// the home's mode, who is looking, the screen, who is home, the sun, a
// value), one level inside another at most and 5 tests in all; what a tap
// and a hold do; a filter card's kind, place and state, with "Make it
// fixed"; a graph's other values, up to 3 of its quantity. And the same
// conditions for a room's section, a page and each badge, and a room's
// status line: which items, in which order. Nothing here changes what the
// screen draws for a setting the simple editor shows, and every setting is
// said in one sentence when the switch is off (summary.ts).
import { useEffect, useState } from 'preact/hooks';
import type { CardAction, CardCondition, CardSeries } from '../../api/types';
import { valueDef } from '../../controls/values';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, IconButton, Segmented, SelectField, SwitchRow, TextField, cx } from '../../kit/kit';
import { groupName, groups, loadGroups } from '../../people/groups';
import { loadPeople, people, session } from '../../state/system';
import { compare, weekday } from '../../text/format';
import { deviceName, kindName, modeName, partName } from '../../text/names';
import { t } from '../../text/t';
import { type Card, type CardOf, type CardType, type Placed, type Where } from '../cards';
import { BATTERY_BELOW, filterPlace, filterWords, matches } from '../cards/filter';
import { useAutomations } from '../cards/more';
import { last, placeLast } from '../layers';
import { deviceById, devicesByPlace, floorGroups, homePlace, partKind, placeName, tilesOf, within } from '../model';
import { layers, pageOf, pages as allPages } from '../screen';
import { BADGES, STATUS_ITEMS, type StatusKey } from '../Status';
import { DAYS, holds, type Day } from '../when';
import { makeFixed, setBadgesWhen, setPageWhen, setPlaceStatus, setPlaceWhen } from './ops';
import { firstValueTest, PEOPLE, ValueFields } from './when';
import { graphable, shownDevices, valueLabel } from './values';

// ---- conditions ----

type Kind = 'people' | 'sun' | 'value' | 'time' | 'mode' | 'person' | 'group' | 'screen' | 'all' | 'any';
const TESTS: Kind[] = ['time', 'mode', 'people', 'person', 'group', 'screen', 'sun', 'value'];
/** Tests in one condition, in all its levels; conditions in one all or any (the contract's limits). */
const MAX_TESTS = 5;
const MAX_JOINED = 5;
const MODES = ['home', 'away', 'night', 'holiday'] as const;
const SCREENS = ['phone', 'wide', 'panel'] as const;

const kindOf = (w: CardCondition) => Object.keys(w)[0] as Kind;
const testsIn = (w: CardCondition): number => (w.all || w.any ? (w.all ?? w.any)!.reduce((n, x) => n + testsIn(x), 0) : 1);

/** A first condition of a kind. */
function fresh(k: Kind, card?: Card): CardCondition | undefined {
  switch (k) {
    case 'people':
      return { people: 'someone_home' };
    case 'sun':
      return { sun: 'down' };
    case 'value':
      return firstValueTest(card);
    case 'time':
      return { time: { from: '07:00', to: '09:00', days: ['mon', 'tue', 'wed', 'thu', 'fri'] } };
    case 'mode':
      return { mode: 'night' };
    case 'person': {
      const me = session.value?.person.id;
      return me ? { person: me } : undefined;
    }
    case 'group': {
      const g = groups.value?.[0];
      return g ? { group: g.id } : undefined;
    }
    case 'screen':
      return { screen: 'panel' };
    case 'all':
    case 'any':
      return { [k]: [{ people: 'someone_home' }] } as CardCondition;
  }
}

/** A time of day and the days it holds on. */
function TimeFields({ w, put }: { w: NonNullable<CardCondition['time']>; put: (next: CardCondition, step?: string) => void }) {
  const whole = w.from === undefined;
  const days = w.days ?? [];
  const setDays = (next: Day[]) => {
    const list = DAYS.filter((d) => next.includes(d));
    const { days: _, ...rest } = w;
    void _;
    put({ time: list.length && list.length < 7 ? { ...rest, days: list } : whole ? { ...rest, days: DAYS } : rest });
  };
  return (
    <>
      <Segmented
        label={t('more.time_span')}
        value={whole ? 'day' : 'hours'}
        onChange={(v) => put({ time: v === 'day' ? { days: days.length ? days : ['sat', 'sun'] } : { from: '07:00', to: '09:00', ...(w.days ? { days: w.days } : {}) } })}
        options={[
          { value: 'hours', label: t('more.time_hours') },
          { value: 'day', label: t('more.time_day') },
        ]}
      />
      {!whole && (
        <div class="sheet-pair">
          <TextField label={t('more.time_from')} type="time" value={w.from ?? ''} onValue={(v) => /^\d\d:\d\d$/.test(v) && v !== w.to && put({ time: { ...w, from: v } }, 'time')} />
          <TextField label={t('more.time_to')} type="time" value={w.to ?? ''} onValue={(v) => /^\d\d:\d\d$/.test(v) && v !== w.from && put({ time: { ...w, to: v } }, 'time')} />
        </div>
      )}
      <div class="chips" role="group" aria-label={t('more.time_days')}>
        {DAYS.map((d, i) => {
          const on = !w.days || days.includes(d);
          return (
            <button
              type="button"
              class={cx('chip', on && 'is-on')}
              aria-pressed={on}
              key={d}
              disabled={on && whole && days.length <= 1}
              onClick={() => setDays(on ? (w.days ? days : DAYS).filter((x) => x !== d) : [...days, d])}
            >
              {weekday(i)}
            </button>
          );
        })}
      </div>
    </>
  );
}

/** One test's fields, by its kind. */
function TestFields({ w, put }: { w: CardCondition; put: (next: CardCondition, step?: string) => void }) {
  useEffect(() => {
    if (w.person) void loadPeople();
    if (w.group) void loadGroups();
  }, [!!w.person, !!w.group]);
  if (w.people) return <SelectField label={t('more.kind_people')} hideLabel value={w.people} options={PEOPLE.map((p) => ({ value: p, label: t(`edit.when_${p}`) }))} onValue={(v) => put({ people: v as typeof w.people })} />;
  if (w.sun)
    return (
      <Segmented
        label={t('more.kind_sun')}
        value={w.sun}
        onChange={(v) => put({ sun: v })}
        options={[
          { value: 'down', label: t('edit.when_sun_down') },
          { value: 'up', label: t('edit.when_sun_up') },
        ]}
      />
    );
  if (w.value) return <ValueFields test={w.value} put={put} />;
  if (w.time) return <TimeFields w={w.time} put={put} />;
  if (w.mode) return <SelectField label={t('more.kind_mode')} hideLabel value={w.mode} options={MODES.map((m) => ({ value: m, label: modeName(m) }))} onValue={(v) => put({ mode: v as typeof w.mode })} />;
  if (w.person) {
    const list = [...(people.value ?? [])].sort((a, b) => compare(a.name, b.name));
    if (!list.some((p) => p.id === w.person)) list.unshift({ id: w.person, name: w.person } as (typeof list)[number]);
    return <SelectField label={t('more.kind_person')} hideLabel value={w.person} options={list.map((p) => ({ value: p.id, label: p.name }))} onValue={(v) => put({ person: v })} />;
  }
  if (w.group) {
    const list = [...(groups.value ?? [])];
    const opts = list.map((g) => ({ value: g.id, label: groupName(g) }));
    if (!opts.some((o) => o.value === w.group)) opts.unshift({ value: w.group, label: w.group });
    return <SelectField label={t('more.kind_group')} hideLabel value={w.group} options={opts} onValue={(v) => put({ group: v })} />;
  }
  if (w.screen) return <Segmented label={t('more.kind_screen')} value={w.screen} onChange={(v) => put({ screen: v })} options={SCREENS.map((s) => ({ value: s, label: t(`more.screen_${s}`) }))} />;
  return null;
}

/** Adding a condition: a choice of the kinds, groups too where they may go. */
function AddTest({ groups: withGroups, disabled, onAdd }: { groups: boolean; disabled: boolean; onAdd: (k: Kind) => void }) {
  const kinds: Kind[] = withGroups ? [...TESTS, 'any', 'all'] : TESTS;
  return <SelectField label={t('more.add_condition')} hideLabel placeholder={t('more.add_condition')} value="" disabled={disabled} options={kinds.map((k) => ({ value: k, label: t(`more.kind_${k}`) }))} onValue={(k) => onAdd(k as Kind)} />;
}

/** A list of conditions joined by all of or any of. */
function Joined({ rows, join, depth, room, card, put, onJoin }: { rows: CardCondition[]; join: 'all' | 'any'; depth: number; room: number; card?: Card; put: (rows: CardCondition[], step?: string) => void; onJoin: (j: 'all' | 'any') => void }) {
  return (
    <div class={cx('when-list', depth > 0 && 'is-inner')}>
      {rows.length > 1 && (
        <Segmented
          label={t('more.join')}
          value={join}
          onChange={onJoin}
          options={[
            { value: 'all', label: t('more.join_all') },
            { value: 'any', label: t('more.join_any') },
          ]}
        />
      )}
      <ol class="when-rows">
        {rows.map((r, i) => {
          const k = kindOf(r);
          const set = (next: CardCondition, step?: string) => put(rows.map((x, j) => (j === i ? next : x)), step);
          const remove = () => put(rows.filter((_, j) => j !== i));
          const inner = k === 'all' || k === 'any';
          return (
            <li class="when-row" key={i}>
              <div class="when-row-head">
                <span class="when-kind">{t(`more.kind_${k}`)}</span>
                <IconButton icon="x" size="sm" label={t('more.remove_condition', { what: t(`more.kind_${k}`) })} onClick={remove} />
              </div>
              {inner ? (
                <Joined
                  rows={(r.all ?? r.any)!}
                  join={k}
                  depth={depth + 1}
                  room={room}
                  card={card}
                  put={(list, step) => (list.length ? set({ [k]: list } as CardCondition, step) : remove())}
                  onJoin={(j) => set({ [j]: (r.all ?? r.any)! } as CardCondition)}
                />
              ) : (
                <TestFields w={r} put={set} />
              )}
            </li>
          );
        })}
      </ol>
      {rows.length < MAX_JOINED && (
        <AddTest
          groups={depth === 0}
          disabled={room <= 0}
          onAdd={(k) => {
            const w = fresh(k, card);
            if (w) put([...rows, w]);
          }}
        />
      )}
    </div>
  );
}

/** When something shows: always, or one test, or all of or any of several. */
export function WhenBuilder({ value, onChange, title, card, id }: { value: CardCondition | null | undefined; onChange: (w: CardCondition | undefined, step?: string) => void; title?: string; card?: Card; id?: string }) {
  useEffect(() => {
    void loadGroups();
  }, []);
  const w = value ?? undefined;
  const top = w && (w.all || w.any) ? kindOf(w) : 'all';
  const rows = !w ? [] : w.all || w.any ? (w.all ?? w.any)! : [w];
  const write = (list: CardCondition[], join: 'all' | 'any', step?: string) => onChange(list.length === 0 ? undefined : list.length === 1 ? list[0] : ({ [join]: list } as CardCondition), step);
  const room = MAX_TESTS - (w ? testsIn(w) : 0);
  return (
    <section class="sheet-section" id={id}>
      <h3 class="control-title">{title ?? t('more.when')}</h3>
      {!w && <p class="small muted">{t('more.when_always')}</p>}
      <Joined rows={rows} join={top as 'all' | 'any'} depth={0} room={room} card={card} put={(list, step) => write(list, top as 'all' | 'any', step)} onJoin={(j) => write(rows, j)} />
      {w && <p class="small muted">{holds(w) ? t('more.when_now') : t('edit.when_not_now')}</p>}
      {room <= 0 && <p class="small muted">{t('more.when_full', { count: MAX_TESTS })}</p>}
    </section>
  );
}

// ---- a tap and a hold ----

/** Types whose tap is their own (the contract's): no tap or hold of another. */
export const OWN_TAP = new Set<CardType>(['group', 'button', 'text', 'clock', 'activity', 'radar', 'map', 'chat', 'plan', 'web', 'picture', 'marketplace']);

function ActionPick({ label, value, own, open, onChange }: { label: string; value: CardAction | undefined; own: string; open?: string; onChange: (a: CardAction | undefined) => void }) {
  const routines = useAutomations('routines') ?? [];
  const scenes = useAutomations('scenes') ?? [];
  const pages = allPages.value.filter((p) => !p.hidden);
  const kind = value?.action ?? '';
  const options = [{ value: '', label: own }, ...(open ? [{ value: 'open', label: open }] : []), { value: 'page', label: t('more.act_page') }, { value: 'run', label: t('more.act_run') }];
  if (value?.action === 'switch') options.push({ value: 'switch', label: t('more.act_switch') });
  return (
    <>
      <SelectField
        label={label}
        value={kind}
        options={options}
        onValue={(v) => {
          if (!v) return onChange(undefined);
          if (v === 'open' || v === 'switch') return onChange({ action: v });
          if (v === 'page') return pages[0] ? onChange({ action: 'page', page: pages[0].id }) : undefined;
          const r = routines[0] ?? scenes[0];
          if (r) onChange({ action: 'run', ...(routines[0] ? { routine: r.document.id } : { scene: r.document.id }) });
        }}
      />
      {value?.action === 'page' && <SelectField label={t('more.act_which_page')} value={value.page ?? ''} options={pages.map((p) => ({ value: p.id, label: p.name || t('arrange.page') }))} onValue={(page) => onChange({ action: 'page', page })} />}
      {value?.action === 'run' && (
        <SelectField
          label={t('edit.runs')}
          value={value.routine ? `routine:${value.routine}` : `scene:${value.scene ?? ''}`}
          options={[
            ...routines.map((r) => ({ value: `routine:${r.document.id}`, label: r.document.name, group: t('edit.routines') })),
            ...scenes.map((s) => ({ value: `scene:${s.document.id}`, label: s.document.name, group: t('edit.scenes') })),
          ]}
          onValue={(v) => {
            const [k, id] = v.split(':') as ['routine' | 'scene', string];
            onChange({ action: 'run', [k]: id });
          }}
        />
      )}
      {value?.action === 'page' && !pages.length && <p class="small muted">{t('more.act_no_pages')}</p>}
    </>
  );
}

function TapHold({ placed, set }: { placed: Placed; set: (c: Card, step?: string) => void }) {
  const { card, spec } = placed;
  const switches = card.type === 'device' && spec?.kind === 'switch' && card.options?.controls !== false;
  const room = card.type === 'room';
  const own = switches ? t('more.own_switch') : room ? t('more.own_room') : card.device ? t('more.own_open') : t('more.own_card');
  // Opening the device is offered where the card's own tap does something else: a switch, a filter's tiles.
  const open = switches || card.type === 'filter' ? t('more.act_open') : undefined;
  const put = (k: 'tap' | 'hold', a: CardAction | undefined) => {
    const c = { ...card, [k]: a } as Card;
    if (!a) delete c[k];
    set(c);
  };
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('more.tap_title')}</h3>
      <ActionPick label={t('more.tap')} value={card.tap} own={own} open={open} onChange={(a) => put('tap', a)} />
      <ActionPick label={t('more.hold')} value={card.hold} own={room ? t('more.own_room') : card.device ? t('more.act_open') : own} open={undefined} onChange={(a) => put('hold', a)} />
    </section>
  );
}

// ---- a graph of several values ----

function GraphMore({ card, set }: { card: CardOf<'graph'>; set: (c: Card) => void }) {
  const { capability, value } = card.options;
  const def = valueDef(capability, value);
  if (!def || def.type === 'boolean') return null;
  const more = card.options.more ?? [];
  const key = (s: CardSeries) => `${s.device}|${s.part}|${s.capability}|${s.value}`;
  const taken = new Set([key({ device: card.device ?? '', part: card.part ?? '', capability, value }), ...more.map(key)]);
  const can = shownDevices().flatMap((d) =>
    graphable(d)
      .filter((v) => (v.type === 'number' || v.type === 'integer') && valueDef(v.capability, v.value)?.unit === def.unit)
      .map((v) => ({ s: { device: d.id, part: v.part, capability: v.capability, value: v.value }, label: `${deviceName(d)} · ${valueLabel(d, v)}` }))
      .filter((x) => !taken.has(key(x.s))),
  );
  const put = (list: CardSeries[]) => {
    const { more: _, ...rest } = card.options;
    void _;
    set({ ...card, options: list.length ? { ...rest, more: list } : rest });
  };
  const nameOf = (s: CardSeries) => {
    const d = deviceById.value.get(s.device);
    const p = d?.parts.find((x) => x.id === s.part);
    return d && p ? `${partName(d, p)} · ${valueLabel(d, { part: s.part, capability: s.capability, value: s.value })}` : s.device;
  };
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('more.graph_title')}</h3>
      <p class="small muted">{t('more.graph_hint', { count: 4 })}</p>
      {more.length > 0 && (
        <ol class="shown-list">
          {more.map((s, i) => (
            <li class="shown-row" key={key(s)}>
              <span class={cx('card-graph-dot', `is-line-${i + 2}`)} aria-hidden="true" />
              <span class="grow">{nameOf(s)}</span>
              <IconButton icon="x" size="sm" label={t('edit.value_remove', { name: nameOf(s) })} onClick={() => put(more.filter((_, j) => j !== i))} />
            </li>
          ))}
        </ol>
      )}
      {more.length < 3 && can.length > 0 && (
        <SelectField
          label={t('more.graph_add')}
          hideLabel
          placeholder={t('more.graph_add')}
          value=""
          options={can.map((x) => ({ value: key(x.s), label: x.label }))}
          onValue={(k) => {
            const x = can.find((c) => key(c.s) === k);
            if (x) put([...more, x.s]);
          }}
        />
      )}
      {!can.length && more.length < 3 && <p class="small muted">{t('more.graph_none')}</p>}
    </section>
  );
}

// ---- the filter card ----

const STATES = ['any', 'on', 'open', 'offline', 'battery'] as const;

/** The places a filter can look in: the whole home, the floors, the rooms. */
function placeOptions() {
  const home = homePlace.value;
  return [
    ...(home ? [{ value: home.id, label: t('home.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) => [...(g.floor ? [{ value: g.floor.id, label: g.floor.name }] : []), ...g.rooms.map((r) => ({ value: r.id, label: r.name, group: g.floor?.name }))]),
  ];
}

function FilterSettings({ placed, where, set }: { placed: Placed; where: Where; set: (c: Card, step?: string) => void }) {
  const card = placed.card as CardOf<'filter'>;
  const place = filterPlace(card, where) ?? '';
  const kinds = [...new Set([...within(place)].flatMap((id) => devicesByPlace.value.get(id) ?? []).flatMap((d) => tilesOf(d).map((s) => partKind(d, s.part))))].sort((a, b) => compare(kindName(a, true), kindName(b, true)));
  const state = card.options?.state ?? 'any';
  const opt = (patch: Partial<NonNullable<CardOf<'filter'>['options']>>) => {
    const o = { ...card.options, ...patch } as Record<string, unknown>;
    for (const k of Object.keys(o)) if (o[k] === undefined) delete o[k];
    const c = { ...card, options: o } as Card;
    if (!Object.keys(o).length) delete (c as { options?: unknown }).options;
    return c;
  };
  const list = matches(card, where);
  // Its own place is left out: the card follows the room it is in.
  const own = where.place ?? homePlace.value?.id;
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('more.filter_title')}</h3>
      <SelectField label={t('more.filter_kind')} value={card.options?.kind ?? ''} options={[{ value: '', label: t('more.filter_every_kind') }, ...kinds.map((k) => ({ value: k, label: kindName(k, true) }))]} onValue={(k) => set(opt({ kind: k || undefined }))} />
      <SelectField
        label={t('more.filter_place')}
        value={place}
        options={placeOptions()}
        onValue={(p) => {
          const c = { ...card, place: p } as Card;
          if (p === own) delete c.place;
          set(c);
        }}
      />
      <SelectField label={t('more.filter_state')} value={state} options={STATES.map((s) => ({ value: s, label: t(`more.filter_${s}`) }))} onValue={(s) => set(opt({ state: s === 'any' ? undefined : (s as (typeof STATES)[number]), below: undefined }))} />
      {state === 'battery' && (
        <TextField
          label={t('more.filter_below')}
          type="number"
          inputMode="numeric"
          min={1}
          max={100}
          value={String(card.options?.below ?? BATTERY_BELOW)}
          onValue={(v) => {
            const n = Number(v);
            if (Number.isInteger(n) && n >= 1 && n <= 100) set(opt({ below: n === BATTERY_BELOW ? undefined : n }), 'below');
          }}
        />
      )}
      <p class="small muted">{t('more.filter_now', { count: list.length })}</p>
      <div>
        <Button size="sm" icon="pin" disabled={!list.length} onClick={() => makeFixed(where, placed.key, list, card.size)}>
          {t('more.make_fixed')}
        </Button>
      </div>
      <p class="small muted">{t('more.make_fixed_hint')}</p>
    </section>
  );
}

/** Filter cards to add, for the gallery: lights on, open, low batteries, devices that do not answer, each kind here. */
export function filterChoices(where: Where): { key: string; title: string; card: Card }[] {
  const place = where.place ?? homePlace.value?.id ?? '';
  const here = [...within(place)].flatMap((id) => devicesByPlace.value.get(id) ?? []);
  const kinds = [...new Set(here.flatMap((d) => tilesOf(d).map((s) => partKind(d, s.part))))].sort((a, b) => compare(kindName(a, true), kindName(b, true)));
  const cards: Card[] = [
    { type: 'filter', options: { kind: 'light', state: 'on' } },
    { type: 'filter', options: { state: 'open' } },
    { type: 'filter', options: { state: 'battery' } },
    { type: 'filter', options: { state: 'offline' } },
    ...kinds.map((k) => ({ type: 'filter', options: { kind: k } }) as Card),
  ];
  return cards.map((c, i) => ({ key: `filter-${i}`, title: filterWords(c as CardOf<'filter'>, where), card: c }));
}

// ---- a card's group ----

/** A card's "More options": its filter or its graph's values, when it shows, and what a tap and a hold do. */
/** A clock's more options: its date, its seconds, and how far ahead or behind its places are. */
function ClockMore({ card, set }: { card: CardOf<'clock'>; set: (c: Card, step?: string) => void }) {
  const o = card.options ?? {};
  // Each kept only where it is not the default: the date and the differences on, seconds off.
  const put = (k: 'date' | 'seconds' | 'offsets', v: boolean, plain: boolean) => {
    const next: Record<string, unknown> = { ...o };
    if (v === plain) delete next[k];
    else next[k] = v;
    const { options: _o, ...c } = card;
    void _o;
    set((Object.keys(next).length ? { ...c, options: next } : c) as Card, `clock.${k}`);
  };
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('more.clock_title')}</h3>
      <SwitchRow label={t('more.clock_date')} checked={o.date !== false} onChange={(v) => put('date', v, true)} />
      <SwitchRow label={t('more.clock_seconds')} checked={!!o.seconds} onChange={(v) => put('seconds', v, false)} />
      <SwitchRow label={t('more.clock_offsets')} hint={t('more.clock_offsets_hint')} checked={o.offsets !== false} onChange={(v) => put('offsets', v, true)} />
    </section>
  );
}

export function MoreGroup({ placed, where, set }: { placed: Placed; where: Where; set: (c: Card, step?: string) => void }) {
  const { card } = placed;
  return (
    <section class="more-group" id="more-group" aria-labelledby="more-group-title">
      <h3 class="more-title" id="more-group-title">
        <Icon name="layers" size={18} /> {t('more.title')}
      </h3>
      {card.type === 'filter' && <FilterSettings placed={placed} where={where} set={set} />}
      {card.type === 'graph' && <GraphMore card={card} set={set} />}
      {card.type === 'clock' && <ClockMore card={card} set={set} />}
      <WhenBuilder
        value={card.when}
        card={card}
        onChange={(w, step) => {
          const c = { ...card, when: w } as Card;
          if (!w) delete c.when;
          set(c, step);
        }}
      />
      {!OWN_TAP.has(card.type) && <TapHold placed={placed} set={set} />}
    </section>
  );
}

// ---- rooms, pages and badges ----

/** What a status line can say, in its order: those chosen first, then the rest. */
function StatusPick({ place }: { place: string }) {
  const chosen = placeLast(layers.value, place, 'status');
  // Chosen as the automatic line is the same line: it is kept as none until it differs.
  const [picking, setPicking] = useState(chosen !== undefined);
  const auto = chosen === undefined && !picking;
  const list: StatusKey[] = chosen === undefined ? [...STATUS_ITEMS] : [...chosen];
  const rest = STATUS_ITEMS.filter((k) => !list.includes(k));
  const put = (next: StatusKey[] | undefined) => setPlaceStatus(place, next);
  const move = (i: number, by: number) => {
    const next = [...list];
    [next[i], next[i + by]] = [next[i + by]!, next[i]!];
    put(next);
  };
  return (
    <section class="sheet-section">
      <h3 class="control-title">{t('more.status_title')}</h3>
      <Segmented
        label={t('more.status_title')}
        value={auto ? 'auto' : 'own'}
        onChange={(v) => {
          setPicking(v === 'own');
          if (v === 'auto') put(undefined);
        }}
        options={[
          { value: 'auto', label: t('more.status_auto') },
          { value: 'own', label: t('more.status_own') },
        ]}
      />
      <p class="small muted">{auto ? t('more.status_auto_hint') : t('more.status_own_hint')}</p>
      {!auto && (
        <>
          <ol class="shown-list">
            {list.map((k, i) => (
              <li class="shown-row" key={k}>
                <span class="grow">{t(`edit.status_${k}`)}</span>
                <IconButton icon="up" size="sm" label={t('edit.value_up', { name: t(`edit.status_${k}`) })} disabled={i === 0} onClick={() => move(i, -1)} />
                <IconButton icon="down" size="sm" label={t('edit.value_down', { name: t(`edit.status_${k}`) })} disabled={i === list.length - 1} onClick={() => move(i, 1)} />
                <IconButton icon="x" size="sm" label={t('edit.value_remove', { name: t(`edit.status_${k}`) })} onClick={() => put(list.filter((x) => x !== k))} />
              </li>
            ))}
          </ol>
          {!list.length && <p class="small muted">{t('more.status_empty')}</p>}
          {rest.length > 0 && <SelectField label={t('more.status_add')} hideLabel placeholder={t('more.status_add')} value="" options={rest.map((k) => ({ value: k, label: t(`edit.status_${k}`) }))} onValue={(k) => put([...list, k as StatusKey])} />}
        </>
      )}
    </section>
  );
}

/** A room's, a floor's or the whole home's more options: when its section shows, its status line. */
export function PlaceMore({ place, onClose }: { place: string; onClose: () => void }) {
  const name = place === homePlace.value?.id ? t('home.whole_home') : placeName(place);
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('more.place_title', { name })}
      footer={
        <Button variant="primary" onClick={onClose}>
          {t('common.done')}
        </Button>
      }
    >
      <WhenBuilder title={t('more.place_when')} value={placeLast(layers.value, place, 'when')} onChange={(w) => setPlaceWhen(place, w)} />
      <StatusPick place={place} />
    </Dialog>
  );
}

/** When a page shows, its tab included. */
export function PageMore({ page, onClose }: { page: string; onClose: () => void }) {
  const p = pageOf(page);
  if (!p) return null;
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('more.page_title', { name: p.name || t('arrange.page') })}
      footer={
        <Button variant="primary" onClick={onClose}>
          {t('common.done')}
        </Button>
      }
    >
      <WhenBuilder title={t('more.page_when')} value={p.when} onChange={(w) => setPageWhen(page, w)} />
    </Dialog>
  );
}

/** When each badge shows, besides having something to say. */
export function BadgesMore({ onClose }: { onClose: () => void }) {
  const chosen = last(layers.value, 'badges') ?? [...BADGES];
  const map = last(layers.value, 'badges_when') ?? {};
  const [open, setOpen] = useState<string | null>(chosen[0] ?? null);
  const put = (b: string, w: CardCondition | undefined) => {
    const next = { ...map } as Record<string, CardCondition>;
    if (w) next[b] = w;
    else delete next[b];
    setBadgesWhen(next);
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('more.badges_title')}
      footer={
        <Button variant="primary" onClick={onClose}>
          {t('common.done')}
        </Button>
      }
    >
      <div class="chips" role="radiogroup" aria-label={t('more.badges_title')}>
        {chosen.map((b) => (
          <button type="button" role="radio" aria-checked={open === b} class={cx('chip', open === b && 'is-on')} key={b} onClick={() => setOpen(b)}>
            {map[b] && <Icon name="filter" size={14} />}
            {t(`edit.badge_${b}`)}
          </button>
        ))}
      </div>
      {open && <WhenBuilder key={open} title={t('more.badge_when', { badge: t(`edit.badge_${open as 'mode'}`) })} value={map[open as 'mode']} onChange={(w) => put(open, w)} />}
    </Dialog>
  );
}
