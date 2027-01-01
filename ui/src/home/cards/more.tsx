// A room at a glance, a group of one kind switched as one, a routine or
// scene button, a list's items to do, and a thermostat's modes.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, request } from '../../api/client';
import type { components } from '../../api/schema';
import type { AutomationEntry, Device, Part } from '../../api/types';
import { confirm } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Slider, cx } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { optionsOf } from '../../controls/values';
import { command, groupCommand, shown } from '../../state/commands';
import { errorText } from '../../state/errors';
import { panel } from '../../state/panel';
import { onTopic, reading, useTopics } from '../../state/live';
import { mayRun } from '../../state/run-right';
import { may } from '../../state/system';
import { toast } from '../../state/toasts';
import { list, percent, quantity } from '../../text/format';
import { kindName, optionName } from '../../text/names';
import { t } from '../../text/t';
import type { CardSize } from '../cards';
import { devicesByPlace, has, kindIcon, measuresAir, partKind, placeIcon, trusted, within } from '../model';
import { Frame, Gone, partFor, placeFor, Rows, type CardProps } from './frame';

const avg = (x: number[]) => x.reduce((a, b) => a + b, 0) / x.length;

/** The devices shown in a place and the places inside it. */
const devicesIn = (place: string): Device[] => [...within(place)].flatMap((id) => devicesByPlace.value.get(id) ?? []);

export function RoomCard({ card, size, where }: CardProps<'room'>) {
  const place = placeFor(card, where);
  if (!place) return <Gone name={card.name} />;
  const show = new Set(card.options?.show ?? ['temperature', 'humidity', 'lights', 'open']);
  const temps: number[] = [];
  const hums: number[] = [];
  const lights: { device: string; part: string }[] = [];
  const open: Device[] = [];
  let contacts = 0;
  let on = 0;
  for (const d of devicesIn(place.id))
    for (const p of d.parts) {
      const num = (cap: string, value: string, into: number[]) => {
        if (!has(p, cap) || !measuresAir(d, p)) return;
        const r = reading(d.id, p.id, cap, value).value;
        if (trusted(r) && typeof r!.data === 'number') into.push(r!.data);
      };
      num('temperature_measurement', 'temperature', temps);
      num('humidity_measurement', 'humidity', hums);
      if (has(p, 'onoff') && partKind(d, p) === 'light') {
        lights.push({ device: d.id, part: p.id });
        if (shown(d.id, p.id, 'onoff', 'on').data === true) on++;
      }
      if (has(p, 'contact')) {
        contacts++;
        const r = reading(d.id, p.id, 'contact', 'open').value;
        if (trusted(r) && r!.data === true && !open.includes(d)) open.push(d);
      }
    }
  const climate = [show.has('temperature') && temps.length ? quantity(avg(temps), 'celsius', 1) : '', show.has('humidity') && hums.length ? quantity(avg(hums), 'percent', 0) : ''].filter(Boolean).join(' · ');
  const lines: { key: string; text: string; tone?: string }[] = [];
  if (show.has('lights') && lights.length) lines.push({ key: 'lights', text: on ? t('home.lights_on', { count: on }) : t('cards.lights_off'), tone: on ? 'on' : undefined });
  if (show.has('open') && contacts) lines.push({ key: 'open', text: open.length ? t('home.open', { count: open.length, names: list(open.slice(0, 3).map((d) => d.name)) }) : t('cards.all_closed'), tone: open.length ? 'warn' : undefined });
  const control = may('control', { place: place.id });
  return (
    <Frame icon={placeIcon(place)} name={card.name || place.name} state={climate || (lines.length ? undefined : t('cards.room_quiet'))} href={`/room/${place.id}`} class="card-room">
      {lines.length > 0 && size !== 'small' && (
        <div class="card-body card-lines">
          {lines.map((l) => (
            <span class={cx('card-line', l.tone && `tone-${l.tone}`)} key={l.key}>
              <Icon name={l.key === 'lights' ? 'light' : 'door'} size={16} />
              <span class="grow">{l.text}</span>
              {l.key === 'lights' && on > 0 && control && (
                <button type="button" class="link-btn" onClick={() => groupCommand(place, 'light', 'onoff', 'turn_off', lights, { value: 'on', data: false }, undefined, true)}>
                  {t('home.all_off')}
                </button>
              )}
            </span>
          ))}
        </div>
      )}
    </Frame>
  );
}

export function GroupCard({ card, size, where }: CardProps<'group'>) {
  const place = placeFor(card, where);
  if (!place) return <Gone name={card.name} />;
  const kind = card.options.kind;
  const targets: { device: Device; part: Part }[] = [];
  for (const d of devicesIn(place.id)) for (const p of d.parts) if (has(p, 'onoff') && partKind(d, p) === kind) targets.push({ device: d, part: p });
  const refs = targets.map((x) => ({ device: x.device.id, part: x.part.id }));
  const on = targets.filter((x) => shown(x.device.id, x.part.id, 'onoff', 'on').data === true).length;
  const any = on > 0;
  const dimmable = targets.filter((x) => has(x.part, 'level'));
  const levels = dimmable.map((x) => shown(x.device.id, x.part.id, 'level', 'level').data).filter((v): v is number => typeof v === 'number');
  const control = may('control', { place: place.id }) && targets.length > 0;
  const name = card.name || t('cards.group_name', { kind: kindName(kind, true), place: place.name });
  const state = targets.length ? t('cards.group_state', { on, count: targets.length }) : t('cards.group_none');
  return (
    <div class={cx('tile', 'tile-switch', 'card', any && 'is-on', !targets.length && 'is-off')}>
      <button
        type="button"
        class="tile-main"
        aria-pressed={any}
        aria-label={`${name}: ${state}`}
        disabled={!control}
        onClick={() => groupCommand(place, kind, 'onoff', any ? 'turn_off' : 'turn_on', refs, { value: 'on', data: !any }, undefined, true)}
      >
        <span class="tile-icon">
          <Icon name={kindIcon(kind)} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state num">{state}</span>
      </button>
      {control && dimmable.length > 0 && size !== 'small' && (
        <div class="tile-extra">
          <Slider
            class="tile-slider"
            hideLabel
            label={t('control.brightness')}
            value={levels.length ? Math.round(avg(levels)) : 0}
            format={(x) => percent(x)}
            onCommit={(x) =>
              groupCommand(
                place,
                kind,
                'level',
                'set_level',
                dimmable.map((d) => ({ device: d.device.id, part: d.part.id })),
                { value: 'level', data: x },
                { level: x },
                true,
              )
            }
          />
        </div>
      )}
    </div>
  );
}

/** The home's routines and scenes, read once when a button card first needs them. */
const docs = signal<Partial<Record<'routines' | 'scenes', AutomationEntry[]>>>({});
const asked = new Set<string>();
export function useAutomations(type: 'routines' | 'scenes') {
  useEffect(() => {
    if (asked.has(type)) return;
    asked.add(type);
    api.automation(type).then(
      (l) => (docs.value = { ...docs.peek(), [type]: l }),
      () => asked.delete(type),
    );
  }, [type]);
  return docs.value[type];
}

export function ButtonCard({ card }: CardProps<'button'>) {
  const type = card.options.routine ? 'routines' : 'scenes';
  const id = card.options.routine ?? card.options.scene ?? '';
  const entries = useAutomations(type);
  const entry = entries?.find((e) => e.document.id === id);
  const [state, setState] = useState<'idle' | 'sending' | 'done' | 'failed'>('idle');
  const name = card.name || entry?.document.name || id;
  const control = mayRun() && (!entries || !!entry);
  const run = async () => {
    // By the routine's own name: a card may be called anything.
    if (entry?.state.protected && !(await confirm({ title: t('cards.run_protected', { name: entry.document.name }), yes: t('cards.run') }))) return;
    setState('sending');
    try {
      await api.run(type, id);
      setState('done');
    } catch (e) {
      setState('failed');
      toast({ tone: 'warn', text: t('outcome.failed_named', { name }), detail: errorText(e) });
    }
    setTimeout(() => setState('idle'), 3000);
  };
  const said =
    entries && !entry ? t('cards.button_gone') : state === 'done' ? t('cards.started') : state === 'failed' ? t('outcome.failed') : type === 'scenes' ? t('cards.scene') : t('cards.routine');
  return (
    <div class={cx('tile', 'tile-sensor', 'card', 'card-button', state === 'done' && 'is-active', entries && !entry && 'is-off')}>
      <button type="button" class="tile-main" disabled={!control || state === 'sending'} onClick={run} aria-label={`${name}: ${said}`}>
        <span class="tile-icon">
          <Icon name={state === 'done' ? 'check' : type === 'scenes' ? 'sparkles' : 'play'} size={22} />
        </span>
        <span class="tile-name">{name}</span>
        <span class="tile-state">{said}</span>
      </button>
      {state === 'sending' && (
        <div class="tile-corner">
          <span class="mark mark-sending" role="status" aria-label={t('outcome.sending')} />
        </div>
      )}
    </div>
  );
}

type List = components['schemas']['List'];
type Item = components['schemas']['ListItem'];
/** The items a list card shows at each size: the next one on a small card, every one (up to 20) on the whole width, which is as high as it needs. */
export const LIST_FIT: Record<CardSize, number> = { small: 1, wide: 3, large: 7, full: 20 };
/** The list's add field, from a wide card up: loaded when first shown. */
const QuickAdd = lazyPart(() => import('../../lists/shop/AddField').then((x) => x.AddField));

/** Items by position, with what changed merged in and what was removed taken out. */
function mergeItems(cur: Item[] | null, changed: (Item & { removed?: boolean })[]): Item[] {
  const out = [...(cur ?? [])];
  for (const c of changed) {
    const i = out.findIndex((x) => x.id === c.id);
    if (c.removed) i >= 0 && out.splice(i, 1);
    else if (i >= 0) out[i] = c;
    else out.push(c);
  }
  return out.sort((a, b) => a.position - b.position);
}

export function ListCard({ card, size }: CardProps<'list'>) {
  const [, go] = useLocation();
  const p = partFor(card, 'list');
  const id = p?.device.id;
  const fit = Math.min(card.options?.items ?? LIST_FIT[size], LIST_FIT[size]);
  const topic = id ? `list:${id}` : null;
  useTopics(topic);
  const [items, setItems] = useState<Item[] | null>(null);
  /** The list's kind and sections, for the add field. */
  const [about, setAbout] = useState<List | null>(null);
  useEffect(() => {
    if (!topic || !id) return;
    let live = true;
    request<List>('GET', `/lists/${encodeURIComponent(id)}`).then(
      (l) => {
        if (!live) return;
        setItems(l.items ?? []);
        setAbout(l);
      },
      () => live && setItems([]),
    );
    const off = onTopic(topic, (m) => {
      if (m.type === 'state' && m.data) {
        setItems((m.data as List).items ?? []);
        setAbout(m.data as List);
      } else if (m.type === 'changed' && Array.isArray(m.data)) setItems((cur) => mergeItems(cur, m.data as Item[]));
      else if (m.type === 'changed' && m.data) setAbout((cur) => ({ ...(cur ?? {}), ...(m.data as List) }));
    });
    return () => {
      live = false;
      off();
    };
  }, [topic]);
  if (!p) return <Gone name={card.name} />;
  const { device, part } = p;
  const open = reading(device.id, part.id, 'list', 'open').value?.data;
  const count = typeof open === 'number' ? open : (items?.filter((x) => !x.done).length ?? 0);
  const state = typeof open !== 'number' && !items ? t('value.none') : count ? t('list.to_do', { count }) : t('list.nothing');
  const todo = (items ?? []).filter((x) => !x.done);
  const control = may('control', { device: device.id });
  // Ticked off here (as the wall panel's, on one), with Undo while the hub keeps it.
  const tick = (it: Item) => {
    const at = `/lists/${encodeURIComponent(device.id)}`;
    const fail = (e: unknown) => toast({ tone: 'warn', text: errorText(e) });
    setItems((cur) => (cur ?? []).map((x) => (x.id === it.id ? { ...x, done: true } : x)));
    request<Item & { undo?: string }>('PATCH', `${at}/items/${encodeURIComponent(it.id)}`, { done: true, ...(panel.value?.id ? { by: panel.value.id } : {}) }).then(
      ({ undo }) =>
        undo &&
        toast({ tone: 'ok', text: t('list.ticked', { text: it.text }), key: 'list-undo', ttl: 8000, actions: [{ label: t('common.undo'), run: () => request('POST', `${at}/undo`, { undo }).catch(fail) }] }),
      (e) => {
        setItems((cur) => (cur ?? []).map((x) => (x.id === it.id ? it : x)));
        fail(e);
      },
    );
  };
  return (
    <Frame icon="checklist" name={card.name || device.name} state={state} href={`/lists/${encodeURIComponent(device.id)}`} class="card-list">
      {todo.length > 0 && (
        <Rows
          class="has-link"
          items={todo}
          base={fit}
          most={card.options?.items}
          only={size === 'small'}
          more={(count) => (
            <button type="button" class="link-btn small" onClick={() => go(`/lists/${encodeURIComponent(device.id)}`)}>
              {t('cards.more_items', { count })}
            </button>
          )}
          draw={(it) => (
            <li class="card-item" key={it.id}>
              <input type="checkbox" class="list-check" checked={false} disabled={!control} aria-label={t('cards.tick_off', { item: it.text })} onChange={() => tick(it)} />
              <span class="grow">{it.text}</span>
            </li>
          )}
        />
      )}
      {control && size !== 'small' && about && (
        <div class="card-body">
          <QuickAdd list={device.id} kind={about.kind} items={items ?? []} sections={about.sections} compact onAdded={(it) => setItems((cur) => mergeItems(cur, [it]))} />
        </div>
      )}
    </Frame>
  );
}

/** A thermostat's modes as chips. */
export function ModeChips({ device, part }: { device: Device; part: Part }) {
  const options = optionsOf(part, 'thermostat', 'mode');
  const mode = shown(device.id, part.id, 'thermostat', 'mode').data;
  if (options.length < 2) return null;
  return (
    <div class="chips card-modes" role="radiogroup" aria-label={t('value.thermostat.mode')}>
      {options.map((o) => (
        <button
          type="button"
          role="radio"
          aria-checked={o === mode}
          class={cx('chip', o === mode && 'is-on')}
          key={o}
          onClick={() => void command(device, part.id, 'thermostat', 'set_mode', { mode: o }, [{ part: part.id, capability: 'thermostat', value: 'mode', data: o }])}
        >
          {optionName(o)}
        </button>
      ))}
    </div>
  );
}
