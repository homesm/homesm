// Helpers: devices of the home's own. A switch, a choice, a number, a timer,
// a text, a date or time, a button, a counter or a weekly schedule; a group
// of lamps, plugs, blinds or fans; or a value worked out from others: the
// sum, average, minimum or maximum of values of one quantity, a threshold,
// energy from power, a meter that starts again each hour, day, week, month
// or year, or a formula written as in the rule editor's text view; how
// long a value was in a state over a stretch of time, and a statistic of a
// number's readings over one; a schedule with hours of its own on days of a
// type (public holidays, school holidays, vacation…); and a schedule from a
// calendar, on (or a number) while a matching event runs; a person's
// wake-up alarm that follows their calendar (`alarm.tsx`); a load that draws
// its power all the time, for something HomeSM cannot see (a fridge),
// counted as estimated energy.
// The same form adds a helper and changes one (its type stays).
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api, request } from '../api/client';
import type { Device, HelperSettings } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Icon, type IconName } from '../kit/icons';
import { Button, IconButton, SelectField, SwitchRow, TextField, type Option } from '../kit/kit';
import { optionsOf, valueDef } from '../controls/values';
import { floorGroups, homePlace, partKind, placeName } from '../home/model';
import { errorText } from '../state/errors';
import { devices } from '../state/live';
import { capabilities } from '../state/system';
import { compare, isoDuration, isoSeconds, isoText, quantity, timeOfDay, unitSymbol, unitTable, weekday } from '../text/format';
import { boolText, optionName, partName, valueName } from '../text/names';
import { t, type Key } from '../text/t';
import { DAYS, WeekEditor, WeekView } from './week';
import type { components } from '../api/schema';
import { countryName, WorkdayForm } from './workday';
import { AlarmForm, AlarmPreview, newAlarm } from './alarm';
import { people, session } from '../state/system';
import '../styles/pages.css';

type HelperType = NonNullable<HelperSettings['type']>;
type Input = NonNullable<HelperSettings['inputs']>[number];

const TYPES: { type: HelperType; icon: IconName; calc?: boolean }[] = [
  { type: 'toggle', icon: 'power' },
  { type: 'choice', icon: 'list' },
  { type: 'number', icon: 'hash' },
  { type: 'timer', icon: 'clock' },
  { type: 'text', icon: 'text' },
  { type: 'date_time', icon: 'history' },
  { type: 'button', icon: 'button' },
  { type: 'counter', icon: 'hash' },
  { type: 'schedule', icon: 'grid' },
  { type: 'group', icon: 'layers' },
  { type: 'sum', icon: 'plus', calc: true },
  { type: 'average', icon: 'chart', calc: true },
  { type: 'minimum', icon: 'arrowdown', calc: true },
  { type: 'maximum', icon: 'arrowup', calc: true },
  { type: 'threshold', icon: 'filter', calc: true },
  { type: 'energy', icon: 'bolt', calc: true },
  { type: 'meter', icon: 'meter', calc: true },
  { type: 'formula', icon: 'wand', calc: true },
  { type: 'state_time', icon: 'clock', calc: true },
  { type: 'statistics', icon: 'chart', calc: true },
  { type: 'workday', icon: 'calendar' },
  { type: 'calendar_schedule', icon: 'calendar' },
  { type: 'alarm', icon: 'bell' },
  { type: 'load', icon: 'plug' },
];

/** The most a load draws, in watts (the API's `MAX_WATTS`). */
const MAX_LOAD_WATTS = 10_000;
const loadOk = (w: number | undefined) => w !== undefined && w > 0 && w <= MAX_LOAD_WATTS;

/** The day types a schedule may have hours of its own on, the most specific first (rules.md, "Day types"). */
const DAY_TYPES = ['vacation', 'day_off', 'public_holiday', 'half_day', 'school_holiday', 'weekend', 'workday'] as const;
type DayType = (typeof DAY_TYPES)[number];
type Variant = NonNullable<HelperSettings['variants']>[number];
/** Limits of the API: variants of a schedule, calendars, tags and words of a schedule from a calendar. */
const MAX_VARIANTS = 7;
const MAX_CALENDARS = 20;
const MAX_WORDS = 10;

/** A schedule's hours of its own on days of a type: each variant's week, and adding one for a type it has none for. */
function Variants({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const list = s.variants ?? [];
  const free = DAY_TYPES.filter((d) => !list.some((v) => v.day_type === d));
  const put = (v: Variant[]) => set({ ...s, variants: v.length ? v : undefined });
  return (
    <fieldset class="stack-sm">
      <legend>{t('helper.variants')}</legend>
      <p class="small muted">{t('helper.variants_text')}</p>
      {list.map((v, n) => (
        <div class="stack-sm helper-variant" key={v.day_type}>
          <div class="cluster">
            <strong class="grow">{t(`helper.on_${v.day_type}` as Key)}</strong>
            <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => put(list.filter((_, j) => j !== n))} />
          </div>
          {!v.weekly.length && <p class="small muted">{t('helper.variant_off')}</p>}
          <WeekEditor value={v.weekly} days={DAYS} onChange={(w) => put(list.map((x, j) => (j === n ? { ...x, weekly: w } : x)))} />
        </div>
      ))}
      {list.length < MAX_VARIANTS && free.length > 0 && (
        <SelectField label={t('helper.variant_add')} value="" placeholder={t('ed.choose')} options={free.map((d) => ({ value: d, label: t(`helper.on_${d}` as Key) }))} onValue={(d) => put([...list, { day_type: d as DayType, weekly: [] }])} />
      )}
    </fieldset>
  );
}

type Calendar = components['schemas']['Calendar'];
const words = (x: string) => [...new Set(x.split(',').map((w) => w.trim()).filter(Boolean))];

/** A schedule from a calendar: the calendars it follows, the tags and words of the events that count, and a number in place of on and off. */
function CalendarSchedule({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const [list, setList] = useState<Calendar[] | null>(null);
  const [tags, setTags] = useState((s.tags ?? []).join(', '));
  const [ws, setWs] = useState((s.words ?? []).join(', '));
  useEffect(() => void request<Calendar[]>('GET', '/calendars').then((l) => setList(l.filter((c) => c.id.startsWith('d_'))), () => setList([])), []);
  const chosen = s.calendars ?? [];
  const v = s.values;
  const num = (x: string, k: 'on' | 'off') => set({ ...s, values: { ...(v ?? { on: 21, off: 18 }), [k]: numOrUndef(x) ?? 0 } });
  return (
    <div class="stack-sm">
      <p class="small muted">{t('helper.cal_text')}</p>
      <fieldset class="stack-sm">
        <legend>{t('helper.cal_calendars')}</legend>
        {(list ?? []).map((c) => (
          <SwitchRow
            key={c.id}
            label={c.name}
            hint={c.level !== 'full' ? t('helper.cal_level', { level: t(`cal.level_${c.level}` as Key) }) : undefined}
            checked={chosen.includes(c.id)}
            onChange={(on) => set({ ...s, calendars: on ? [...chosen, c.id].slice(0, MAX_CALENDARS) : chosen.filter((x) => x !== c.id) })}
          />
        ))}
        {list && !list.length && <p class="muted small">{t('helper.cal_none')}</p>}
      </fieldset>
      <TextField
        label={t('helper.cal_tags')}
        hint={t('helper.cal_tags_hint')}
        value={tags}
        onValue={(x) => {
          setTags(x);
          const l = words(x.replace(/#/g, '')).map((w) => w.slice(0, 32)).slice(0, MAX_WORDS);
          set({ ...s, tags: l.length ? l : undefined, values: v?.tags ? { ...v, tags: Object.fromEntries(Object.entries(v.tags).filter(([k]) => l.includes(k))) } : v });
        }}
      />
      <TextField
        label={t('helper.cal_words')}
        hint={t('helper.cal_words_hint')}
        value={ws}
        onValue={(x) => {
          setWs(x);
          const l = words(x).map((w) => w.slice(0, 50)).slice(0, MAX_WORDS);
          set({ ...s, words: l.length ? l : undefined });
        }}
      />
      <SwitchRow label={t('helper.cal_number')} hint={t('helper.cal_number_hint')} checked={!!v} onChange={(on) => set({ ...s, values: on ? { on: 21, off: 18, unit: 'celsius' } : undefined })} />
      {v && (
        <>
          <div class="form-row">
            <TextField label={t('helper.cal_on')} value={str(v.on)} onValue={(x) => num(x, 'on')} inputMode="decimal" />
            <TextField label={t('helper.cal_off')} value={str(v.off)} onValue={(x) => num(x, 'off')} inputMode="decimal" />
            <SelectField
              label={t('ed.unit')}
              value={v.unit ?? ''}
              onValue={(u) => set({ ...s, values: { ...v, unit: u || undefined } })}
              options={[{ value: '', label: t('helper.cal_no_unit') }, ...Object.entries(unitTable.value).filter(([, x]) => ['temperature', 'percent', 'power'].includes(x.quantity ?? '')).map(([id, x]) => ({ value: id, label: x.symbol ?? id }))]}
            />
          </div>
          {(s.tags ?? []).map((tag) => (
            <TextField
              key={tag}
              label={t('helper.cal_tag_value', { tag })}
              value={str(v.tags?.[tag])}
              placeholder={str(v.on)}
              onValue={(x) => {
                const n = numOrUndef(x);
                const rest = { ...(v.tags ?? {}) };
                if (n === undefined) delete rest[tag];
                else rest[tag] = n;
                set({ ...s, values: { ...v, tags: Object.keys(rest).length ? rest : undefined } });
              }}
              inputMode="decimal"
            />
          ))}
        </>
      )}
    </div>
  );
}

const STATISTICS = ['mean', 'median', 'min', 'max', 'spread', 'change'] as const;
const PERIODS = ['hour', 'day', 'week', 'month', 'year'] as const;

/** The kinds a group's members may be, by the group's kind. */
const GROUP_OF: Record<string, string[]> = { light: ['light'], switch: ['plug', 'switch'], cover: ['blind', 'curtain', 'shutter'], fan: ['fan'] };
type Of = NonNullable<HelperSettings['of']>;

/** A group's members: every part of its kind, to switch in or out. */
function Members({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const of = s.of ?? 'light';
  const chosen = s.members ?? [];
  const isIn = (d: string, p: string) => chosen.some((m) => m.device === d && m.part === p);
  const parts = allParts().filter(({ device, part }) => GROUP_OF[of]!.includes(partKind(device, part)));
  return (
    <div class="stack-sm">
      <SelectField label={t('helper.group_of')} value={of} onValue={(v) => set({ ...s, of: v as Of, members: [] })} options={Object.keys(GROUP_OF).map((k) => ({ value: k, label: t(`helper.of_${k as Of}`) }))} />
      <fieldset class="stack-sm">
        <legend>{t('helper.members')}</legend>
        {parts.map(({ device, part }) => (
          <SwitchRow
            key={`${device.id}/${part.id}`}
            label={partName(device, part)}
            hint={placeName(device.place) || t('device.no_room')}
            checked={isIn(device.id, part.id)}
            onChange={(on) => set({ ...s, members: on ? [...chosen, { device: device.id, part: part.id }] : chosen.filter((m) => !(m.device === device.id && m.part === part.id)) })}
          />
        ))}
        {!parts.length && <p class="muted small">{t('ed.nothing_fits')}</p>}
      </fieldset>
    </div>
  );
}

type Tools = [typeof import('../editor/parse'), typeof import('../editor/rules-editor')];
let tools: Promise<Tools> | null = null;
/** The rule editor's text view, loaded when a formula is shown or written. */
const textView = () => (tools ??= import('../editor/rules-editor').then(async (ed) => [await ed.parser(), ed] as Tools));

/** A formula in the rule editor's text view: `[Hall climate].temperature_measurement.temperature - 2 °C`. */
function FormulaField({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [view, setView] = useState<Tools | null>(null);
  useEffect(() => {
    void textView().then((x) => {
      setView(x);
      if (s.formula) setText(x[1].printExpr(s.formula as never));
    });
  }, []);
  return (
    <TextField
      label={t('helper.formula')}
      hint={t('helper.formula_hint')}
      error={error}
      value={text}
      disabled={!view}
      onValue={(v) => {
        setText(v);
        const r = view![0].parseExprText(v);
        setError('error' in r ? r.error : null);
        set({ ...s, formula: 'error' in r ? undefined : (r.expr as HelperSettings['formula']) });
      }}
    />
  );
}

/** A formula as the text view writes it. */
function FormulaText({ formula }: { formula: unknown }) {
  const [text, setText] = useState('');
  useEffect(() => void textView().then((x) => setText(x[1].printExpr(formula as never))), [formula]);
  return <code>{text}</code>;
}

const key = (i: Input) => `${i.device}/${i.part}/${i.capability}/${i.value}`;

/** Every device part. */
const allParts = () => (devices.value ?? []).flatMap((device) => device.parts.map((part) => ({ device, part })));

/** The quantity a value measures (temperature, power …), from its unit. */
function quantityOf(i: Input): string | undefined {
  const unit = valueDef(i.capability, i.value)?.unit;
  return unit ? unitTable.value[unit]?.quantity : undefined;
}

/** Every numeric value of the home, for the helper's inputs. */
function numericValues(): (Input & { label: string; room: string; quantity: string; total: boolean })[] {
  const out: (Input & { label: string; room: string; quantity: string; total: boolean })[] = [];
  for (const { device, part } of allParts())
    for (const c of part.capabilities) {
      const cap = capabilities.value.get(c.capability);
      for (const v of cap?.values ?? []) {
        if (v.optional && !(c.values ?? []).includes(v.id)) continue;
        if (v.type !== 'number' && v.type !== 'integer') continue;
        const i = { device: device.id, part: part.id, capability: c.capability, value: v.id };
        out.push({ ...i, label: `${partName(device, part)} · ${valueName(c.capability, v.id)}`, room: placeName(device.place) || t('device.no_room'), quantity: quantityOf(i) ?? 'count', total: v.statistics === 'total' });
      }
    }
  return out.sort((a, b) => compare(a.room, b.room) || compare(a.label, b.label));
}

function inputName(i: Input, partOnly = false): string {
  const d = devices.value?.find((x) => x.id === i.device);
  const p = d?.parts.find((x) => x.id === i.part);
  return d && p ? (partOnly ? partName(d, p) : `${partName(d, p)} · ${valueName(i.capability, i.value)}`) : i.device;
}

/** Chosen values with a select to add one more; `fits` limits what can be added. */
function Inputs({ value, onChange, fits, single }: { value: Input[]; onChange: (v: Input[]) => void; fits: (x: ReturnType<typeof numericValues>[number]) => boolean; single?: boolean }) {
  const all = numericValues();
  const chosen = new Set(value.map(key));
  const first = value[0];
  const q = first ? quantityOf(first) : undefined;
  const options: Option[] = all.filter((x) => fits(x) && !chosen.has(key(x)) && (!q || x.quantity === q)).map((x) => ({ value: key(x), label: x.label, group: x.room }));
  return (
    <div class="stack-sm">
      {value.map((i, n) => (
        <div class="cluster" key={key(i)}>
          <span class="grow">{inputName(i)}</span>
          <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => onChange(value.filter((_, j) => j !== n))} />
        </div>
      ))}
      {(!single || !value.length) && (
        <SelectField
          label={single ? t('helper.input') : value.length ? t('helper.add_input') : t('helper.inputs')}
          hint={!single && q ? t('helper.same_quantity') : undefined}
          value=""
          placeholder={options.length ? t('ed.choose') : t('ed.nothing_fits')}
          options={options}
          onValue={(k) => {
            const x = all.find((y) => key(y) === k);
            if (x) onChange([...value, { device: x.device, part: x.part, capability: x.capability, value: x.value }]);
          }}
        />
      )}
    </div>
  );
}

/** Every value of the home that is true or false, or one of a list, with the states it can be in. */
function stateValues(): (Input & { label: string; room: string; states: { id: string; label: string }[] })[] {
  const out: (Input & { label: string; room: string; states: { id: string; label: string }[] })[] = [];
  for (const { device, part } of allParts())
    for (const c of part.capabilities) {
      const cap = capabilities.value.get(c.capability);
      for (const v of cap?.values ?? []) {
        if (v.optional && !(c.values ?? []).includes(v.id)) continue;
        if (v.live) continue;
        let states: { id: string; label: string }[];
        if (v.type === 'boolean') states = [true, false].map((b) => ({ id: String(b), label: boolText(c.capability, v.id, b) }));
        else if (v.type === 'enum') states = optionsOf(part, c.capability, v.id).map((o) => ({ id: o, label: optionName(o, c.capability) }));
        else continue;
        out.push({ device: device.id, part: part.id, capability: c.capability, value: v.id, label: `${partName(device, part)} · ${valueName(c.capability, v.id)}`, room: placeName(device.place) || t('device.no_room'), states });
      }
    }
  return out.sort((a, b) => compare(a.room, b.room) || compare(a.label, b.label));
}

/** A value that is true or false, or one of a list, and the states of it that count. */
function StateInput({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const all = stateValues();
  const chosen = s.inputs?.[0];
  const it = chosen && all.find((x) => key(x) === key(chosen));
  const states = s.states ?? [];
  return (
    <div class="stack-sm">
      <SelectField
        label={t('helper.input')}
        value={chosen ? key(chosen) : ''}
        placeholder={all.length ? t('ed.choose') : t('ed.nothing_fits')}
        options={all.map((x) => ({ value: key(x), label: x.label, group: x.room }))}
        onValue={(k) => {
          const x = all.find((y) => key(y) === k);
          if (x) set({ ...s, inputs: [{ device: x.device, part: x.part, capability: x.capability, value: x.value }], states: x.states.slice(0, 1).map((y) => y.id) });
        }}
      />
      {it && (
        <fieldset class="stack-sm">
          <legend>{t('helper.states')}</legend>
          {it.states.map((st) => (
            <SwitchRow key={st.id} label={st.label} checked={states.includes(st.id)} onChange={(on) => set({ ...s, states: on ? [...states, st.id] : states.filter((x) => x !== st.id) })} />
          ))}
        </fieldset>
      )}
    </div>
  );
}

/** The stretch a helper looks over: this hour, today … or the last so long. */
function StretchInput({ s, set }: { s: HelperSettings; set: (x: HelperSettings) => void }) {
  const which = s.duration ? 'last' : (s.period ?? 'day');
  return (
    <div class="stack-sm">
      <SelectField
        label={t('helper.stretch')}
        value={which}
        onValue={(v) => set(v === 'last' ? { ...s, period: undefined, duration: s.duration ?? 'PT24H' } : { ...s, duration: undefined, period: v as HelperSettings['period'] })}
        options={[...PERIODS.map((p) => ({ value: p, label: t(`helper.stretch_${p}`) })), { value: 'last', label: t('helper.stretch_last') }]}
      />
      {which === 'last' && <DurationInput label={t('helper.look_back')} value={s.duration} onChange={(d) => set({ ...s, period: undefined, duration: d })} />}
    </div>
  );
}

/** The week as seven bars, each with the hours it is on. */
function DurationInput({ label, value, onChange }: { label: string; value: string | undefined; onChange: (iso: string) => void }) {
  const secs = isoSeconds(value);
  const startUnit = Number.isNaN(secs) ? 60 : secs % 86400 === 0 ? 86400 : secs % 3600 === 0 ? 3600 : secs % 60 === 0 ? 60 : 1;
  const [n, setN] = useState(Number.isNaN(secs) ? '5' : String(secs / startUnit));
  const [unit, setUnit] = useState(startUnit);
  const set = (nn: string, u: number) => {
    setN(nn);
    setUnit(u);
    const s = Number(nn.replace(',', '.')) * u;
    if (s > 0) onChange(isoDuration(s));
  };
  return (
    <div class="form-row">
      <TextField label={label} value={n} onValue={(v) => set(v, unit)} inputMode="decimal" />
      <SelectField
        label={t('ed.unit')}
        value={String(unit)}
        onValue={(v) => set(n, Number(v))}
        options={[
          { value: '1', label: t('ed.unit_second') },
          { value: '60', label: t('ed.unit_minute') },
          { value: '3600', label: t('ed.unit_hour') },
          { value: '86400', label: t('ed.unit_day') },
        ]}
      />
    </div>
  );
}

const optionId = (s: string) =>
  s
    .normalize('NFKD')
    .replace(/[̀-ͯ]/g, '')
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .replace(/^(\d)/, 'o_$1')
    .slice(0, 32);

const numOrUndef = (s: string) => (s.trim() === '' || Number.isNaN(Number(s.replace(',', '.'))) ? undefined : Number(s.replace(',', '.')));
const str = (n: number | undefined) => (n === undefined ? '' : String(n));

/** The form of one helper type; `s` holds its settings. `editing`: an alarm's person stays. */
function Settings({ s, set, editing }: { s: HelperSettings; set: (x: HelperSettings) => void; editing?: boolean }) {
  const [options, setOptions] = useState((s.options ?? ['home', 'away', 'night', 'holiday']).join(', '));
  switch (s.type) {
    case 'choice': {
      const ids = [...new Set(options.split(',').map((x) => optionId(x.trim())).filter(Boolean))];
      return (
        <TextField
          label={t('helper.options')}
          hint={ids.length ? t('helper.options_are', { list: ids.join(', ') }) : t('helper.options_hint')}
          value={options}
          onValue={(v) => {
            setOptions(v);
            set({ ...s, options: [...new Set(v.split(',').map((x) => optionId(x.trim())).filter(Boolean))] });
          }}
          error={ids.length === 1 ? t('helper.options_two') : null}
        />
      );
    }
    case 'number':
    case 'counter':
      return (
        <div class="form-row">
          <TextField label={t('helper.min')} value={str(s.min)} onValue={(v) => set({ ...s, min: numOrUndef(v) })} inputMode="decimal" />
          <TextField label={t('helper.max')} value={str(s.max)} onValue={(v) => set({ ...s, max: numOrUndef(v) })} inputMode="decimal" />
          <TextField label={t('helper.step')} value={str(s.step)} onValue={(v) => set({ ...s, step: numOrUndef(v) })} inputMode="decimal" />
          <TextField label={t('helper.initial')} value={str(s.initial)} onValue={(v) => set({ ...s, initial: numOrUndef(v) })} inputMode="decimal" />
        </div>
      );
    case 'timer':
      return <DurationInput label={t('helper.duration')} value={s.duration} onChange={(d) => set({ ...s, duration: d })} />;
    case 'text':
      return <TextField label={t('helper.max_length')} value={str(s.max_length)} onValue={(v) => set({ ...s, max_length: numOrUndef(v) })} inputMode="numeric" hint={t('helper.max_length_hint')} />;
    case 'date_time':
      return (
        <SelectField
          label={t('helper.holds')}
          value={s.holds ?? 'time'}
          onValue={(v) => set({ ...s, holds: v as HelperSettings['holds'] })}
          options={(['time', 'date', 'date_time'] as const).map((h) => ({ value: h, label: t(`helper.holds_${h}`) }))}
        />
      );
    case 'group':
      return <Members s={s} set={set} />;
    case 'formula':
      return <FormulaField s={s} set={set} />;
    case 'schedule':
      return (
        <div class="stack">
          <WeekEditor value={s.weekly ?? []} onChange={(w) => set({ ...s, weekly: w })} />
          <Variants s={s} set={set} />
        </div>
      );
    case 'calendar_schedule':
      return <CalendarSchedule s={s} set={set} />;
    case 'alarm':
      return <AlarmForm s={s} set={set} full whose={!editing} />;
    case 'sum':
    case 'average':
    case 'minimum':
    case 'maximum':
      return <Inputs value={s.inputs ?? []} onChange={(i) => set({ ...s, inputs: i })} fits={() => true} />;
    case 'threshold': {
      const dir = s.below !== undefined && s.above === undefined ? 'below' : 'above';
      const limit = dir === 'below' ? s.below : s.above;
      const unit = s.inputs?.[0] ? valueDef(s.inputs[0].capability, s.inputs[0].value)?.unit : undefined;
      return (
        <div class="stack-sm">
          <Inputs value={s.inputs ?? []} onChange={(i) => set({ ...s, inputs: i })} fits={() => true} single />
          <div class="form-row">
            <SelectField
              label={t('helper.on_while')}
              value={dir}
              onValue={(v) => set({ ...s, above: v === 'above' ? limit : undefined, below: v === 'below' ? limit : undefined })}
              options={[
                { value: 'above', label: t('ed.op_gt') },
                { value: 'below', label: t('ed.op_lt') },
              ]}
            />
            <TextField
              label={t('helper.limit')}
              suffix={unit ? unitTable.value[unit]?.symbol : undefined}
              value={str(limit)}
              onValue={(v) => set({ ...s, above: dir === 'above' ? numOrUndef(v) : undefined, below: dir === 'below' ? numOrUndef(v) : undefined })}
              inputMode="decimal"
            />
            <TextField label={t('helper.hysteresis')} hint={t('helper.hysteresis_hint')} value={str(s.hysteresis)} onValue={(v) => set({ ...s, hysteresis: numOrUndef(v) })} inputMode="decimal" />
          </div>
        </div>
      );
    }
    case 'energy':
      return <Inputs value={s.inputs ?? []} onChange={(i) => set({ ...s, inputs: i })} fits={(x) => x.quantity === 'power'} single />;
    case 'workday':
      return <WorkdayForm s={s} set={set} />;
    case 'load':
      return (
        <TextField
          label={t('helper.load_watts')}
          hint={t('helper.load_watts_hint')}
          value={str(s.watts)}
          onValue={(v) => set({ ...s, watts: numOrUndef(v) })}
          inputMode="decimal"
          suffix={unitSymbol('watt')}
          error={s.watts !== undefined && !loadOk(s.watts) ? t('energy.watts_range') : null}
        />
      );
    case 'state_time':
      return (
        <div class="stack-sm">
          <StateInput s={s} set={set} />
          <StretchInput s={s} set={set} />
        </div>
      );
    case 'statistics':
      return (
        <div class="stack-sm">
          <Inputs value={s.inputs ?? []} onChange={(i) => set({ ...s, inputs: i })} fits={() => true} single />
          <SelectField label={t('helper.statistic')} value={s.statistic ?? 'mean'} onValue={(v) => set({ ...s, statistic: v as HelperSettings['statistic'] })} options={STATISTICS.map((x) => ({ value: x, label: t(`helper.statistic_${x}`) }))} />
          <StretchInput s={s} set={set} />
        </div>
      );
    case 'meter':
      return (
        <div class="stack-sm">
          <Inputs value={s.inputs ?? []} onChange={(i) => set({ ...s, inputs: i })} fits={(x) => x.total || x.quantity === 'energy'} single />
          <SelectField
            label={t('helper.period')}
            value={s.period ?? 'day'}
            onValue={(v) => set({ ...s, period: v as HelperSettings['period'] })}
            options={(['hour', 'day', 'week', 'month', 'year'] as const).map((p) => ({ value: p, label: t(`helper.period_${p}`) }))}
          />
        </div>
      );
    default:
      return null;
  }
}

/** Whether the settings are complete for their type. */
function complete(s: HelperSettings): boolean {
  switch (s.type) {
    case 'choice':
      return (s.options?.length ?? 0) >= 2;
    case 'number':
    case 'counter':
      return s.min === undefined || s.max === undefined || s.min < s.max;
    case 'text':
      return s.max_length === undefined || (s.max_length >= 1 && s.max_length <= 255);
    case 'group':
      return (s.members?.length ?? 0) >= 2;
    case 'formula':
      return !!s.formula;
    case 'schedule':
      return (s.weekly?.length ?? 0) > 0;
    case 'sum':
    case 'average':
    case 'minimum':
    case 'maximum':
      return (s.inputs?.length ?? 0) >= 1;
    case 'threshold':
      return (s.inputs?.length ?? 0) === 1 && (s.above !== undefined || s.below !== undefined);
    case 'energy':
    case 'meter':
      return (s.inputs?.length ?? 0) === 1;
    case 'state_time':
      return (s.inputs?.length ?? 0) === 1 && (s.states?.length ?? 0) > 0 && (!!s.period || !!s.duration);
    case 'statistics':
      return (s.inputs?.length ?? 0) === 1 && !!s.statistic && (!!s.period || !!s.duration);
    case 'calendar_schedule':
      return (s.calendars?.length ?? 0) >= 1 && (!s.values || (typeof s.values.on === 'number' && typeof s.values.off === 'number'));
    case 'alarm':
      return !!s.person;
    case 'load':
      return loadOk(s.watts);
    default:
      return true;
  }
}

/** Adds a helper (`device` absent) or changes one. */
export function HelperDialog({ device, onClose }: { device?: Device; onClose: () => void }) {
  const [, go] = useLocation();
  const [s, setS] = useState<HelperSettings>(device?.helper ?? { type: 'choice', options: ['home', 'away', 'night', 'holiday'] });
  const [name, setName] = useState(device?.name ?? t('helper.house_mode'));
  const [place, setPlace] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const editing = !!device;
  const pickType = (type: HelperType) => {
    const was = t(`helper.type_${s.type ?? 'toggle'}_name` as Key);
    setS({ type, ...(type === 'choice' ? { options: ['home', 'away', 'night', 'holiday'] } : {}), ...(type === 'timer' ? { duration: 'PT5M' } : {}), ...(type === 'meter' ? { period: 'day' } : {}), ...(type === 'number' ? { min: 0, max: 100, step: 1, initial: 0 } : {}), ...(type === 'counter' ? { min: 0, step: 1, initial: 0 } : {}), ...(type === 'date_time' ? { holds: 'time' as const } : {}), ...(type === 'group' ? { of: 'light' as const, members: [] } : {}), ...(type === 'state_time' ? { period: 'day' as const, states: [] } : {}), ...(type === 'statistics' ? { statistic: 'mean' as const, duration: 'PT24H' } : {}), ...(type === 'alarm' ? newAlarm(session.peek()?.person.id ?? '') : {}) });
    if (!name.trim() || name === was || name === t('helper.house_mode')) setName(t(`helper.type_${type}_name` as Key));
  };
  const ok = (editing || !!name.trim()) && complete(s);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const changes = { ...s } as Record<string, unknown>;
      if (editing) {
        for (const k of Object.keys(device.helper ?? {})) if (changes[k] === undefined) changes[k] = null;
        delete changes.type;
      }
      const d = editing ? await api.patchHelper(device.id, changes as HelperSettings) : await api.addHelper({ ...s, type: s.type!, name: name.trim(), ...(place ? { place } : {}) });
      devices.value = [...(devices.peek() ?? []).filter((x) => x.id !== d.id), d];
      onClose();
      if (!editing) go(`/device/${d.id}`);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const rooms: Option[] = [
    { value: '', label: t('helper.no_room') },
    ...(homePlace.value ? [{ value: homePlace.value.id, label: t('device.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) => g.rooms.map((r) => ({ value: r.id, label: r.name, group: g.floor?.name }))),
  ];
  return (
    <Dialog
      open
      onClose={onClose}
      size="lg"
      title={editing ? t('helper.settings') : t('helper.add')}
      description={editing ? undefined : t('helper.intro')}
      onSubmit={() => ok && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!ok}>
            {editing ? t('common.save') : t('common.add')}
          </Button>
        </>
      }
    >
      {!editing && (
        <>
          <div class="helper-types" role="radiogroup" aria-label={t('helper.type')}>
            {TYPES.map((x) => (
              <button type="button" role="radio" aria-checked={s.type === x.type} class="helper-type" key={x.type} onClick={() => pickType(x.type)}>
                <Icon name={x.icon} size={18} />
                <span class="row-text">
                  <span class="row-title">{t(`helper.type_${x.type}` as Key)}</span>
                  <span class="row-sub">{t(`helper.type_${x.type}_text` as Key)}</span>
                </span>
              </button>
            ))}
          </div>
          <TextField label={t('device.name')} value={name} onValue={setName} maxLength={60} required />
          <SelectField label={t('device.room')} value={place} onValue={setPlace} options={rooms} />
        </>
      )}
      <Settings s={s} set={setS} key={s.type} editing={editing} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** What a helper is set to, in words, for its device page. */
export function helperSummary(s: HelperSettings): string {
  const inputs = (s.inputs ?? []).map((i) => inputName(i)).join(', ');
  switch (s.type) {
    case 'choice':
      return (s.options ?? []).join(', ');
    case 'number':
    case 'counter':
      return t('helper.number_summary', { min: str(s.min) || '–', max: str(s.max) || '–', step: str(s.step) || '1' });
    case 'text':
      return t('helper.text_summary', { count: s.max_length ?? 255 });
    case 'date_time':
      return t(`helper.holds_${s.holds ?? 'time'}`);
    case 'group':
      return (s.members ?? []).map((m) => inputName({ ...m, capability: '', value: '' }, true)).join(', ');
    case 'button':
    case 'formula':
      return '';
    case 'timer':
      return isoText(s.duration);
    case 'schedule':
      return [t('helper.periods', { count: s.weekly?.length ?? 0 }), ...(s.variants ?? []).map((v) => `${t(`helper.on_${v.day_type}` as Key)}: ${t('helper.periods', { count: v.weekly.length })}`)].join(' · ');
    case 'calendar_schedule':
      return [
        t('helper.cal_follows', { count: s.calendars?.length ?? 0 }),
        s.tags?.length ? s.tags.map((x) => `#${x}`).join(' ') : '',
        s.words?.length ? s.words.map((w) => t('ed.quote', { text: w })).join(', ') : '',
        s.values ? t('helper.cal_values', { on: str(s.values.on), off: str(s.values.off), unit: s.values.unit ? (unitTable.value[s.values.unit]?.symbol ?? s.values.unit) : '' }) : '',
      ]
        .filter(Boolean)
        .join(' · ');
    case 'threshold':
      return `${inputs}: ${s.above !== undefined ? `${t('ed.op_gt')} ${s.above}` : `${t('ed.op_lt')} ${s.below}`}${s.hysteresis ? ` (± ${s.hysteresis})` : ''}`;
    case 'meter':
      return `${inputs}, ${t(`helper.period_${s.period ?? 'day'}` as Key)}`;
    case 'load':
      return s.watts !== undefined ? t('helper.load_summary', { watts: quantity(s.watts, 'watt', 1) }) : '';
    case 'alarm':
      return [
        (people.value ?? []).find((p) => p.id === s.person)?.name ?? s.person ?? '',
        ...Object.entries(s.times ?? {})
          .filter(([, x]) => x)
          .map(([d, x]) => `${weekday(DAYS.indexOf(d as (typeof DAYS)[number]))} ${timeOfDay(x)}`),
      ]
        .filter(Boolean)
        .join(' · ');
    case 'workday':
      return [s.country ? countryName(s.country) : t('helper.country_home'), s.region, s.days_off?.length ? t('helper.days_off_count', { count: s.days_off.length }) : '', s.days_on?.length ? t('helper.days_on_count', { count: s.days_on.length }) : ''].filter(Boolean).join(' · ');
    case 'state_time':
    case 'statistics': {
      const stretch = s.duration ? t('helper.stretch_last_of', { time: isoText(s.duration, 'long') }) : t(`helper.stretch_${s.period ?? 'day'}` as Key);
      const what = s.type === 'statistics' ? t(`helper.statistic_${s.statistic ?? 'mean'}` as Key) : (s.states ?? []).map((x) => (x === 'true' || x === 'false' ? boolText(s.inputs?.[0]?.capability ?? '', s.inputs?.[0]?.value ?? '', x === 'true') : optionName(x, s.inputs?.[0]?.capability))).join(', ');
      return `${inputs}: ${what}, ${stretch.toLowerCase()}`;
    }
    default:
      return inputs;
  }
}

/** A helper's settings on its device page, with the form to change them. */
export function HelperCard({ device }: { device: Device }) {
  const [open, setOpen] = useState(false);
  const s = device.helper;
  if (!s) return null;
  return (
    <section class="card">
      <div class="card-head">
        <h2 class="card-title">{t('helper.settings')}</h2>
        <Button size="sm" icon="pencil" onClick={() => setOpen(true)}>
          {t('common.edit')}
        </Button>
      </div>
      <dl class="kv">
        <dt>{t('helper.type')}</dt>
        <dd>{s.type === 'surplus' ? t('cap.surplus') : t(`helper.type_${s.type ?? 'toggle'}` as Key)}</dd>
        {helperSummary(s) && (
          <>
            <dt>{t('helper.set_to')}</dt>
            <dd>{helperSummary(s)}</dd>
          </>
        )}
      </dl>
      {s.type === 'schedule' && <WeekView periods={s.weekly ?? []} />}
      {s.type === 'schedule' &&
        (s.variants ?? []).map((v) => (
          <div key={v.day_type} class="stack-sm">
            <h3 class="control-title">{t(`helper.on_${v.day_type}` as Key)}</h3>
            <WeekView periods={v.weekly} />
          </div>
        ))}
      {s.type === 'formula' && s.formula && <FormulaText formula={s.formula} />}
      {s.type === 'alarm' && <AlarmPreview device={device} />}
      {open && <HelperDialog device={device} onClose={() => setOpen(false)} />}
    </section>
  );
}
