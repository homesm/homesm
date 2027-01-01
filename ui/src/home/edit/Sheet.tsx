// A card's sheet while editing: the card as it will look, its size as small
// pictures (only the sizes that draw its type differently, sizes.tsx), what
// it shows (a device's values as a checklist, a room's lines, a graph's
// value and how far back, a forecast's hours or days and how many fit …),
// its name on the screen (a note's title), moving it earlier or later, a
// star, the pages it is on, and hiding or removing it. Every change shows
// at once, on the screen behind and in the preview. It ends with "More
// options for this card", which turns the edit bar's switch on and scrolls
// to the card's extra group (more.tsx); while the switch is off, what was
// set up with more options is said in one sentence (summary.ts) and kept.
import { useEffect, useRef, useState } from 'preact/hooks';
import type { ComponentChildren } from 'preact';
import type { CardValue, Device } from '../../api/types';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button, IconButton, SelectField, Segmented, Spinner, SwitchRow, TextField, cx } from '../../kit/kit';
import { DASH } from '../../text/format';
import { deviceName, kindName, partName } from '../../text/names';
import { t } from '../../text/t';
import { CardView } from '../Card';
import { labelOf } from './cells';
import { cardsOf, defaultSize, OWN, sectionDevices, SIZES, sizeOf, type Card, type CardOf, type CardSize, type Placed, type Where } from '../cards';
import { sheet } from '../editing';
import { deviceById, has, kindIcon, partKind, placeById, rooms, type TileSpec } from '../model';
import { api } from '../../api/client';
import { IconPick } from '../../kit/IconPick';
import { devices } from '../../state/live';
import { errorText } from '../../state/errors';
import { may } from '../../state/system';
import { moreOptions } from '../../state/menu';
import { toast } from '../../state/toasts';
import { defaultShow, fullLabel, isTotal, shownOf } from '../shows';
import { isFavourite, pages as allPages } from '../screen';
import { useAutomations } from '../cards/more';
import { moveCard, onlyHides, onPage, pageAdd, removeCard, setCard, showCard, toggleHidden, togglePageCard, toggleStar } from './ops';
import { MoveParts } from './move';
import { graphable, hasControls, looksOf, numeric, partFitting, sameValue, showable, shownDevices, valueLabel, type Val } from './values';
import { floorTabs } from '../../plan/floors';
import { askName } from './Edit';
import { WhenPick } from './when';
import { FitHint, forecastRoom, listRoom, SizePicker, sizesFor } from './sizes';
import { filterWords } from '../cards/filter';
import { loadMore, more, setMore } from './moreLoad';
import { tapWords } from './summary';
import { ActivityOptions, EnergyOptions, FavouriteNote } from './options-glance';
import { ClockOptions } from './options-clock';
import { MadeOptions, WebField } from './options-made';
import { PictureOptions } from './options-picture';

/** The most values a device card shows (the contract's limit). */
const MAX_SHOWN = 4;

function Section({ title, children, hint }: { title: string; children: ComponentChildren; hint?: string }) {
  return (
    <section class="sheet-section">
      <h3 class="control-title">{title}</h3>
      {hint && <p class="small muted">{hint}</p>}
      {children}
    </section>
  );
}


/** A value as a card names it: its part when it is not the card's own, its total when it is today's. */
const refOf = (v: Val, main: string, total?: 'today'): CardValue => ({ ...(v.part !== main ? { part: v.part } : {}), capability: v.capability, value: v.value, ...(total ? { total } : {}) });
const sameShown = (a: CardValue, b: CardValue, main: string) => sameValue(a, b, main) && (a.total ?? '') === (b.total ?? '');

/**
 * A device card's values: those it shows, in order, the first the main one,
 * each moved earlier or later or taken off; then every value of every part
 * of the device, grouped by part, each with its reading now, to add. A total
 * is offered as its reading and as what it counted today. With none of its
 * own, the card shows its tile's values, listed as they are.
 */
function Values({ spec, card, set }: { spec: TileSpec; card: CardOf<'device'>; set: (c: Card, step?: string) => void }) {
  const { device } = spec;
  const main = spec.part.id;
  const own = card.options?.show;
  const chosen = own ?? defaultShow(device, spec.part, spec.kind);
  const put = (show: CardValue[] | undefined) => {
    const options = { ...card.options, show: show?.length ? show : undefined };
    if (!options.show) delete options.show;
    set({ ...card, options: Object.keys(options).length ? options : undefined });
  };
  const move = (i: number, by: number) => {
    const next = [...chosen];
    [next[i], next[i + by]] = [next[i + by]!, next[i]!];
    put(next);
  };
  const toggle = (ref: CardValue) => {
    const i = chosen.findIndex((c) => sameShown(c, ref, main));
    if (i >= 0) put(chosen.filter((_, j) => j !== i));
    else if (chosen.length < MAX_SHOWN) put([...chosen, ref]);
  };
  const all = showable(device, spec.part);
  const parts = device.parts.filter((p) => all.some((v) => v.part === p.id));
  const many = parts.length > 1;
  const nameOf = (c: CardValue) => {
    const p = c.part && c.part !== main ? device.parts.find((x) => x.id === c.part) : undefined;
    return p ? `${fullLabel(c)} · ${partName(device, p)}` : fullLabel(c);
  };
  return (
    <Section title={t('edit.shows')} hint={t('edit.shows_hint', { count: MAX_SHOWN })}>
      {!own && chosen.length > 0 && <p class="small muted">{t('edit.shows_auto')}</p>}
      {chosen.length > 0 && (
        <ol class="shown-list">
          {chosen.map((c, i) => {
            const x = shownOf(device, spec.part, [c])[0];
            const name = nameOf(c);
            return (
              <li class="shown-row" key={`${c.part ?? ''}.${c.capability}.${c.value}.${c.total ?? ''}`}>
                <span class="grow">
                  {name}
                  {i === 0 && <span class="pill tone-accent shown-main">{t('edit.main')}</span>}
                </span>
                <span class="muted num small">{x?.text ?? DASH}</span>
                <IconButton icon="up" size="sm" label={t('edit.value_up', { name })} disabled={i === 0} onClick={() => move(i, -1)} />
                <IconButton icon="down" size="sm" label={t('edit.value_down', { name })} disabled={i === chosen.length - 1} onClick={() => move(i, 1)} />
                <IconButton icon="x" size="sm" label={t('edit.value_remove', { name })} onClick={() => put(chosen.filter((_, j) => j !== i))} />
              </li>
            );
          })}
        </ol>
      )}
      {own && (
        <Button size="sm" variant="quiet" icon="refresh" onClick={() => put(undefined)}>
          {t('edit.shows_reset')}
        </Button>
      )}
      <h4 class="sheet-sub">{t('edit.shows_all')}</h4>
      {parts.map((p) => (
        <div key={p.id}>
          {many && <h5 class="sheet-part">{partName(device, p)}</h5>}
          <ul class="check-list">
            {all
              .filter((v) => v.part === p.id)
              .flatMap((v) => (isTotal(v.capability, v.value) ? [refOf(v, main), refOf(v, main, 'today')] : [refOf(v, main)]))
              .map((ref) => {
                const on = chosen.some((c) => sameShown(c, ref, main));
                const x = shownOf(device, spec.part, [ref])[0];
                return (
                  <li key={`${ref.capability}.${ref.value}.${ref.total ?? ''}`}>
                    <label class={cx('check-row', !on && chosen.length >= MAX_SHOWN && 'is-full')}>
                      <input type="checkbox" checked={on} disabled={!on && chosen.length >= MAX_SHOWN} onChange={() => toggle(ref)} />
                      <span class="grow">{fullLabel(ref)}</span>
                      <span class="muted num small">{x?.text ?? DASH}</span>
                    </label>
                  </li>
                );
              })}
          </ul>
        </div>
      ))}
    </Section>
  );
}

/** A device and one of its values, for a graph or a gauge. */
function ValuePick({ card, set, list }: { card: CardOf<'graph'> | CardOf<'gauge'>; set: (c: Card) => void; list: (d: Device) => Val[] }) {
  const devs = shownDevices().filter((d) => list(d).length > 0);
  const d = card.device ? deviceById.value.get(card.device) : undefined;
  const vals = d ? list(d) : [];
  const key = (v: { part?: string; capability: string; value: string }) => `${v.part ?? ''}|${v.capability}|${v.value}`;
  return (
    <>
      <SelectField
        label={t('edit.device')}
        value={card.device ?? ''}
        options={devs.map((x) => ({ value: x.id, label: deviceName(x), group: x.place ? placeById.value.get(x.place)?.name : undefined }))}
        onValue={(id) => {
          const nd = deviceById.value.get(id);
          const first = nd ? list(nd)[0] : undefined;
          if (!nd || !first) return;
          set({ ...card, device: id, part: first.part, options: { ...card.options, capability: first.capability, value: first.value } } as Card);
        }}
      />
      {d && (
        <SelectField
          label={t('edit.value')}
          value={key({ part: card.part, capability: card.options.capability, value: card.options.value })}
          options={vals.map((v) => ({ value: key(v), label: valueLabel(d, v) }))}
          onValue={(k) => {
            const v = vals.find((x) => key(x) === k);
            if (v) set({ ...card, part: v.part, options: { ...card.options, capability: v.capability, value: v.value } } as Card);
          }}
        />
      )}
    </>
  );
}

/** A device of the kind a card wants: a forecast, a player, a thermostat, a list. */
function DevicePick({ card, set, fits }: { card: Card; set: (c: Card) => void; fits: (d: Device) => string | undefined }) {
  const devs = shownDevices().filter((d) => fits(d));
  if (devs.length < 2) return null;
  return (
    <SelectField
      label={t('edit.device')}
      value={card.device ?? ''}
      options={devs.map((x) => ({ value: x.id, label: deviceName(x) }))}
      onValue={(id) => {
        const d = deviceById.value.get(id);
        if (d) set({ ...card, device: id, part: fits(d) } as Card);
      }}
    />
  );
}

const capPart = (cap: string) => (d: Device) => d.parts.find((p) => has(p, cap))?.id;

/** What the card shows, by its type. */
function Options({ placed, where, set, onSize }: { placed: Placed; where: Where; set: (c: Card, step?: string) => void; onSize: (s: CardSize) => void }) {
  const { card, spec } = placed;
  const size = sizeOf(card);
  // A device's own card keeps its device; another device is another card.
  const own = !!spec && OWN.has(card.type);
  const opt = <T extends object>(o: T | undefined, patch: Partial<T>) => {
    const next = { ...(o ?? {}), ...patch } as Record<string, unknown>;
    for (const k of Object.keys(next)) if (next[k] === undefined) delete next[k];
    return Object.keys(next).length ? (next as T) : undefined;
  };
  switch (card.type) {
    case 'device': {
      if (!spec) return null;
      return (
        <>
          <Values spec={spec} card={card} set={set} />
          {hasControls(spec) && <SwitchRow label={t('edit.controls')} hint={t('edit.controls_hint')} checked={card.options?.controls !== false} onChange={(v) => set({ ...card, options: opt(card.options, { controls: v ? undefined : false }) })} />}
        </>
      );
    }
    case 'room': {
      const all = ['temperature', 'humidity', 'lights', 'open'] as const;
      const show = card.options?.show ?? [...all];
      return (
        <Section title={t('edit.shows')}>
          <ul class="check-list">
            {all.map((x) => (
              <li key={x}>
                <label class="check-row">
                  <input
                    type="checkbox"
                    checked={show.includes(x)}
                    disabled={show.length === 1 && show.includes(x)}
                    onChange={() => {
                      const next = show.includes(x) ? show.filter((y) => y !== x) : all.filter((y) => y === x || show.includes(y));
                      set({ ...card, options: next.length === all.length ? undefined : { show: next } });
                    }}
                  />
                  <span class="grow">{t(`edit.room_${x}`)}</span>
                </label>
              </li>
            ))}
          </ul>
          {!where.place && (
            <SelectField label={t('edit.room')} value={card.place ?? ''} options={rooms.value.map((r) => ({ value: r.id, label: r.name }))} onValue={(id) => set({ ...card, place: id })} />
          )}
        </Section>
      );
    }
    case 'group': {
      const place = card.place ?? where.place;
      const kinds = [...new Set((place ? sectionDevices(place) : []).flatMap((d) => d.parts.filter((p) => has(p, 'onoff')).map((p) => partKind(d, p))))];
      return (
        <Section title={t('edit.kind')}>
          {!where.place && (
            <SelectField label={t('edit.room')} value={card.place ?? ''} options={rooms.value.map((r) => ({ value: r.id, label: r.name }))} onValue={(id) => set({ ...card, place: id })} />
          )}
          <div class="chips" role="radiogroup" aria-label={t('edit.kind')}>
            {kinds.map((k) => (
              <button type="button" role="radio" aria-checked={k === card.options.kind} class={cx('chip', k === card.options.kind && 'is-on')} key={k} onClick={() => set({ ...card, options: { kind: k } })}>
                {kindName(k, true)}
              </button>
            ))}
          </div>
        </Section>
      );
    }
    case 'graph':
      return (
        <Section title={t('edit.shows')}>
          <ValuePick card={card} set={set} list={graphable} />
          <Segmented
            label={t('edit.period')}
            value={card.options.period ?? 'P1D'}
            onChange={(v) => set({ ...card, options: { ...card.options, period: v === 'P1D' ? undefined : v } })}
            options={(['PT6H', 'PT12H', 'P1D', 'P3D', 'P7D'] as const).map((v) => ({ value: v, label: t(`cards.period_${v}`) }))}
          />
        </Section>
      );
    case 'gauge': {
      const num = (s: string) => (s.trim() === '' || !Number.isFinite(Number(s)) ? undefined : Number(s));
      return (
        <Section title={t('edit.shows')}>
          <ValuePick card={card} set={set} list={numeric} />
          <div class="sheet-pair">
            <TextField label={t('edit.min')} type="number" inputMode="decimal" value={card.options.min?.toString() ?? ''} onValue={(v) => set({ ...card, options: opt(card.options, { min: num(v) })! }, 'min')} />
            <TextField label={t('edit.max')} type="number" inputMode="decimal" value={card.options.max?.toString() ?? ''} onValue={(v) => set({ ...card, options: opt(card.options, { max: num(v) })! }, 'max')} />
          </div>
          {card.options.min !== undefined && card.options.max !== undefined && card.options.min >= card.options.max && <p class="field-error">{t('edit.min_max')}</p>}
        </Section>
      );
    }
    case 'forecast': {
      const d = card.device ? deviceById.value.get(card.device) : undefined;
      const weather = !!d?.parts.some((p) => has(p, 'weather'));
      return (
        <Section title={t('edit.shows')}>
          {!own && <DevicePick card={card} set={set} fits={(x) => x.parts.find((p) => has(p, 'weather') || has(p, 'solar_forecast'))?.id} />}
          {weather && (
            <>
              <Segmented
                label={t('edit.view')}
                value={card.options?.view ?? 'hours'}
                onChange={(v) => set({ ...card, options: opt(card.options, { view: v === 'hours' ? undefined : v }) })}
                options={[
                  { value: 'hours', label: t('edit.view_hours') },
                  { value: 'days', label: t('edit.view_days') },
                ]}
              />
              <CountPick label={t('edit.count')} value={card.options?.count} max={12} onPick={(n) => set({ ...card, options: opt(card.options, { count: n }) })} />
              <FitHint
                room={forecastRoom(card)}
                sizes={sizesFor(card, spec)}
                size={size}
                want={card.options?.count}
                say={(count) => t(card.options?.view === 'days' ? 'edit.fit_days' : 'edit.fit_hours', { count })}
                onSize={onSize}
              />
            </>
          )}
        </Section>
      );
    }
    case 'button':
      return <RunPick card={card} set={set} />;
    case 'media':
      return (
        <>
          {!own && <DevicePick card={card} set={set} fits={capPart('media_playback')} />}
          <SwitchRow label={t('edit.volume')} checked={card.options?.volume !== false} onChange={(v) => set({ ...card, options: opt(card.options, { volume: v ? undefined : false }) })} />
        </>
      );
    case 'thermostat':
      return (
        <>
          {!own && <DevicePick card={card} set={set} fits={capPart('thermostat')} />}
          <SwitchRow label={t('edit.modes')} checked={card.options?.modes !== false} onChange={(v) => set({ ...card, options: opt(card.options, { modes: v ? undefined : false }) })} />
        </>
      );
    case 'list':
      return (
        <>
          {!own && <DevicePick card={card} set={set} fits={capPart('list')} />}
          <CountPick label={t('edit.items')} value={card.options?.items} max={20} onPick={(n) => set({ ...card, options: opt(card.options, { items: n }) })} />
          <FitHint room={listRoom} sizes={sizesFor(card, spec)} size={size} want={card.options?.items} say={(count) => t('edit.fit_items', { count })} onSize={onSize} />
        </>
      );
    case 'today':
      return (
        <>
          <CountPick label={t('edit.items')} value={card.options?.items} max={20} onPick={(n) => set({ ...card, options: opt(card.options, { items: n }) })} />
          <FitHint room={listRoom} sizes={sizesFor(card, spec)} size={size} want={card.options?.items} say={(count) => t('edit.fit_items', { count })} onSize={onSize} />
        </>
      );
    case 'chores':
      return <DevicePick card={card} set={set} fits={capPart('list')} />;
    case 'camera':
      return own ? null : <DevicePick card={card} set={set} fits={(d) => partFitting('camera', d)?.id} />;
    case 'plan':
      return (
        <SelectField
          label={t('edit.floor')}
          value={card.place ?? ''}
          options={[{ value: '', label: t('edit.floor_last') }, ...floorTabs.value.map((x) => ({ value: x.id, label: x.name }))]}
          onValue={(v) => {
            const next = { ...card, place: v || undefined };
            if (!v) delete next.place;
            set(next);
          }}
        />
      );
    case 'web':
      return (
        <Section title={t('edit.shows')}>
          <WebField value={card.options.url} onSet={(url) => set({ ...card, options: { url } }, 'web')} />
        </Section>
      );
    case 'picture':
      return <PictureOptions card={card} set={set} />;
    case 'marketplace':
      return <MadeOptions card={card} set={set} />;
    case 'energy':
      return <EnergyOptions card={card} set={set} />;
    case 'activity':
      return <ActivityOptions card={card} where={where} set={set} onSize={onSize} />;
    case 'clock':
      return <ClockOptions card={card} set={set} />;
    case 'filter':
      // Its kind, place and state are more options; without them it is said in a sentence.
      return moreOptions.value ? null : (
        <Section title={t('edit.shows')}>
          <p class="sheet-summary">{filterWords(card, where)}</p>
        </Section>
      );
    case 'text':
      return (
        <Section title={t('edit.text')}>
          <Segmented
            label={t('edit.style')}
            value={card.options.style ?? 'note'}
            onChange={(v) => set({ ...card, size: v === 'heading' ? undefined : card.size, options: { ...card.options, style: v === 'note' ? undefined : v } })}
            options={[
              { value: 'heading', label: t('edit.style_heading') },
              { value: 'note', label: t('edit.style_note') },
            ]}
          />
          {card.options.style !== 'heading' && (
            <TextField
              label={t('edit.note_title')}
              value={card.name ?? ''}
              maxLength={60}
              onValue={(v) => {
                const next = { ...card, name: v.trim() ? v : undefined };
                if (!next.name) delete next.name;
                set(next, 'name');
              }}
            />
          )}
          <TextDraft
            value={card.options.text}
            heading={card.options.style === 'heading'}
            onSet={(v) => set({ ...card, options: { ...card.options, text: v } }, 'text')}
          />
        </Section>
      );
  }
}

/** A card's text, kept as typed; an empty text is not saved, so the card keeps its last words. */
function TextDraft({ value, heading, onSet }: { value: string; heading: boolean; onSet: (v: string) => void }) {
  const [draft, setDraft] = useState(value);
  return (
    <label class="field">
      <span class="field-label">{t('edit.text')}</span>
      <textarea
        class="input sheet-text"
        rows={heading ? 1 : 3}
        maxLength={heading ? 60 : 500}
        value={draft}
        onInput={(e) => {
          const v = (e.target as HTMLTextAreaElement).value;
          setDraft(v);
          if (v.trim()) onSet(v);
        }}
      />
    </label>
  );
}

function CountPick({ label, value, max, onPick }: { label: string; value: number | undefined; max: number; onPick: (n: number | undefined) => void }) {
  const options = [{ value: '', label: t('edit.as_fit') }, ...Array.from({ length: max }, (_, i) => ({ value: String(i + 1), label: String(i + 1) }))];
  return <SelectField label={label} value={value ? String(value) : ''} options={options} onValue={(v) => onPick(v ? Number(v) : undefined)} />;
}

function RunPick({ card, set }: { card: CardOf<'button'>; set: (c: Card) => void }) {
  const routines = useAutomations('routines') ?? [];
  const scenes = useAutomations('scenes') ?? [];
  const value = card.options.routine ? `routine:${card.options.routine}` : `scene:${card.options.scene}`;
  return (
    <SelectField
      label={t('edit.runs')}
      value={value}
      options={[
        ...routines.map((r) => ({ value: `routine:${r.document.id}`, label: r.document.name, group: t('edit.routines') })),
        ...scenes.map((s) => ({ value: `scene:${s.document.id}`, label: s.document.name, group: t('edit.scenes') })),
      ]}
      onValue={(v) => {
        const [kind, id] = v.split(':') as ['routine' | 'scene', string];
        set({ ...card, options: kind === 'routine' ? { routine: id } : { scene: id } });
      }}
    />
  );
}

/** The device's own icon, saved at once as the device's setting: it shows wherever the device does. */
function DeviceIcon({ device }: { device: Device }) {
  const pick = async (icon: string) => {
    try {
      const saved = await api.patchDevice(device.id, { icon });
      devices.value = (devices.peek() ?? []).map((d) => (d.id === saved.id ? saved : d));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Section title={t('icon.title')} hint={t('icon.everywhere')}>
      <IconPick value={device.icon ?? ''} auto={kindIcon(device.kind, device.parts[0])} onPick={(i) => void pick(i)} label={t('icon.title')} />
    </Section>
  );
}

/** The pages a device's card is on. */
function Pages({ placed }: { placed: Placed }) {
  const spec = placed.spec!;
  const pages = allPages.value.filter((p) => !p.hidden);
  return (
    <Section title={t('arrange.on_pages')}>
      <div class="chips">
        {pages.map((p) => (
          <button type="button" class="chip" key={p.id} aria-pressed={onPage(p.id, spec)} onClick={() => togglePageCard(p.id, spec)}>
            {p.name}
          </button>
        ))}
        <button
          type="button"
          class="chip"
          onClick={async () => {
            const name = await askName(t('arrange.new_page'));
            const id = name ? pageAdd(name) : undefined;
            if (id) togglePageCard(id, spec);
          }}
        >
          <Icon name="plus" size={16} />
          {t('arrange.new_page')}
        </button>
      </div>
    </Section>
  );
}

/** What was set up with more options and the simple sheet does not show, in a sentence each. */
function MoreSaid({ card, routines }: { card: Card; routines: { id: string; name: string }[] }) {
  const runName = (a: { routine?: string; scene?: string }) => routines.find((r) => r.id === (a.routine ?? a.scene))?.name ?? a.routine ?? a.scene ?? '';
  const said = [tapWords(card.tap, card.hold, runName, card.type === 'room')];
  const more = card.type === 'graph' ? (card.options.more ?? []) : [];
  if (more.length) said.push(t('sum.graph_more', { count: more.length, names: more.map((m) => deviceById.value.get(m.device)?.name ?? m.device).join(', ') }));
  if (card.type === 'clock') {
    const o = card.options ?? {};
    const parts = [o.seconds && t('sum.clock_seconds'), o.date === false && t('sum.clock_no_date'), o.offsets === false && t('sum.clock_no_offsets')].filter(Boolean);
    if (parts.length) said.push(parts.join(' · '));
  }
  const text = said.filter(Boolean);
  if (!text.length) return null;
  return (
    <Section title={t('more.title')}>
      {text.map((x) => (
        <p class="sheet-summary" key={x}>
          {x}
        </p>
      ))}
    </Section>
  );
}

/** "More options for this card" while the switch is off; the card's extra group while it is on. */
function MoreEnd({ placed, where, set }: { placed: Placed; where: Where; set: (c: Card, step?: string) => void }) {
  const on = moreOptions.value;
  const M = more.value;
  const scroll = useRef(false);
  useEffect(() => {
    if (on) void loadMore().catch(() => undefined);
  }, [on]);
  useEffect(() => {
    if (!scroll.current || !on || !M) return;
    scroll.current = false;
    requestAnimationFrame(() => document.getElementById('more-group')?.scrollIntoView({ behavior: 'smooth', block: 'start' }));
  });
  if (!on)
    return (
      <div class="sheet-more">
        <Button
          variant="quiet"
          icon="layers"
          onClick={() => {
            scroll.current = true;
            void setMore(true);
          }}
        >
          {t('edit.more_for_card')}
        </Button>
      </div>
    );
  return M ? <M.MoreGroup placed={placed} where={where} set={set} /> : <Spinner label={t('common.loading')} />;
}

export function CardSheet() {
  const s = sheet.value;
  if (!s) return null;
  return <Sheet where={s.where} cardKey={s.key} />;
}

function Sheet({ where, cardKey }: { where: Where; cardKey: string }) {
  const routines = useAutomations('routines');
  const scenes = useAutomations('scenes');
  const list = cardsOf(where);
  const i = list.findIndex((p) => p.key === cardKey);
  const placed = list[i];
  const close = () => (sheet.value = null);
  useEffect(() => {
    if (!placed) close();
  });
  if (!placed) return null;
  const { card, spec } = placed;
  const size = sizeOf(card);
  const follow = (key: string | undefined) => {
    if (key && key !== cardKey) sheet.value = { where, key };
  };
  const set = (next: Card, step?: string) => follow(setCard(where, cardKey, next, step));
  const own = !!spec && OWN.has(card.type);
  const looks = own ? looksOf(spec) : [];
  const inPlace = !!where.place;
  const run = card.type === 'button' ? [...(routines ?? []), ...(scenes ?? [])].find((e) => e.document.id === (card.options.routine ?? card.options.scene)) : undefined;
  const name = card.name || run?.document.name || (card.type === 'filter' ? filterWords(card, where) : labelOf(placed, where));
  const unnamed = labelOf({ ...placed, card: { ...card, name: undefined } as Card }, where);
  // Only the sizes that draw this type differently, and the one it has when that is another.
  const sizes = sizesFor(card, spec);
  const offered = SIZES.filter((s) => s === size || sizes.includes(s));
  const resize = (z: CardSize) => set({ ...card, size: z === defaultSize(card.type) ? undefined : z });
  return (
    <Dialog
      open
      onClose={close}
      title={name}
      footer={
        <Button variant="primary" onClick={close}>
          {t('common.done')}
        </Button>
      }
    >
      {/* A picture is shown where things are placed on it. */}
      {card.type !== 'picture' && (
      <div class="sheet-preview" aria-hidden="true" inert>
        <div class="tiles cards">
          <div class={cx('cell', `c-${size}`, `t-${card.type}`)}>
            <CardView placed={placed} where={where} />
          </div>
        </div>
      </div>
      )}
      <FavouriteNote where={where} placed={placed} />
      {offered.length > 1 && (
        <Section title={t('edit.size')}>
          <SizePicker sizes={offered} value={size} onPick={resize} />
        </Section>
      )}
      {looks.length > 0 && (
        <Section title={t('edit.look')}>
          <Segmented
            label={t('edit.look')}
            value={card.type}
            onChange={(type) =>
              set({ type, device: card.device, ...(card.part ? { part: card.part } : {}), ...(card.name ? { name: card.name } : {}), ...(card.when ? { when: card.when } : {}), ...(card.tap ? { tap: card.tap } : {}), ...(card.hold ? { hold: card.hold } : {}) } as Card)
            }
            options={looks.map((x) => ({ value: x, label: t(`edit.look_${x}`) }))}
          />
        </Section>
      )}
      <Options placed={placed} where={where} set={set} onSize={resize} />
      {!moreOptions.value && <WhenPick card={card} set={set} />}
      {spec && card.type === 'device' && may('configure', { device: spec.device.id }) && <DeviceIcon device={spec.device} />}
      {card.type !== 'text' && (
        <TextField
          label={t('edit.name')}
          value={card.name ?? ''}
          placeholder={run?.document.name ?? unnamed}
          maxLength={60}
          onValue={(v) => {
            const next = { ...card, name: v.trim() ? v : undefined };
            if (!next.name) delete next.name;
            set(next, 'name');
          }}
        />
      )}
      <Section title={t('edit.where')}>
        <div class="cluster">
          <Button size="sm" icon="left" disabled={i === 0} onClick={() => follow(moveCard(where, cardKey, -1))}>
            {t('arrange.earlier')}
          </Button>
          <Button size="sm" icon="right" disabled={i === list.length - 1} onClick={() => follow(moveCard(where, cardKey, 1))}>
            {t('arrange.later')}
          </Button>
          {spec && !where.favourites && (
            <Button size="sm" icon="star" class={cx(isFavourite(spec) && 'is-starred')} aria-pressed={isFavourite(spec)} onClick={() => toggleStar(spec)}>
              {isFavourite(spec) ? t('arrange.unstar') : t('arrange.star')}
            </Button>
          )}
          <MoveParts where={where} placed={placed} />
        </div>
      </Section>
      {spec && !where.favourites && card.type === 'device' && <Pages placed={placed} />}
      {!moreOptions.value && <MoreSaid card={card} routines={[...(routines ?? []), ...(scenes ?? [])].map((e) => ({ id: e.document.id, name: e.document.name }))} />}
      <div class="cluster sheet-end">
        {onlyHides(where, placed) ? (
          <Button
            icon={placed.hidden ? 'eye' : 'eyeoff'}
            onClick={() => (placed.tile && inPlace ? toggleHidden(where.place!, spec!) : placed.hidden ? showCard(where, cardKey) : removeCard(where, cardKey))}
          >
            {placed.hidden ? t('arrange.show') : t('arrange.hide')}
          </Button>
        ) : (
          <Button
            icon="trash"
            variant="danger"
            onClick={() => {
              close();
              removeCard(where, cardKey);
            }}
          >
            {where.favourites ? t('arrange.unstar') : t('common.remove')}
          </Button>
        )}
      </div>
      <MoreEnd placed={placed} where={where} set={set} />
    </Dialog>
  );
}
