// Room Lighting (docs/contracts/api.md, "Room Lighting"): a room's lights
// run from its motion and presence sensors, set up on one screen with no
// rule to write (`/room/<id>/lighting`): the lights and sensors, the level
// by time of day, when they go off, a light sensor, how long a change by hand
// holds them; its state, and what it did with why (a light's history opens
// a run here with `?run=`). The Automations page lists every room's on its
// Lighting tab (`LightingList`). Loaded when first shown.
import { useEffect, useState } from 'preact/hooks';
import { Link, useLocation, useSearch } from 'wouter-preact';
import { api } from '../api/client';
import type { Device, Part, PartRef, RoomLighting, RoomLightingRun, RoomLightingSettings } from '../api/types';
import { confirm } from '../kit/dialog';
import { Button, Card, Empty, LinkButton, PageHead, Pill, Segmented, SelectField, Slider, SwitchRow, TextField } from '../kit/kit';
import { has, partKind } from '../home/model';
import { devices, places, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { dropRoom, putRoom, roomLighting, roomLightingOf, useRoomLighting } from '../state/roomLighting';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { compare, isoDuration, isoSeconds, percent, relative } from '../text/format';
import { partName } from '../text/names';
import { t } from '../text/t';
import '../styles/pages.css';
import { partLabel, runText, stateText } from '../home/roomLightingText';

type Name = 'morning' | 'day' | 'evening' | 'night';
const NAMES: Name[] = ['morning', 'day', 'evening', 'night'];
const MAX_LIGHTS = 50;
const MAX_SENSORS = 20;

interface Period {
  name: Name;
  from: string;
  level?: number;
  stay_off?: boolean;
}
interface Sensor {
  device: string;
  part: string;
  turns_on: boolean;
}
interface Edit {
  on: boolean;
  lights: PartRef[];
  sensors: Sensor[];
  periods: Period[];
  off_min: string;
  hold_min: string;
  dark?: { device: string; part: string; below: number };
}

const DEFAULT_PERIODS: Period[] = [
  { name: 'day', from: '07:00', level: 100 },
  { name: 'evening', from: '19:00', level: 60 },
  { name: 'night', from: '23:00', level: 10 },
];

const key = (r: { device: string; part: string }) => `${r.device}/${r.part}`;
const mins = (iso: string | undefined, fallback: number) => {
  const s = isoSeconds(iso);
  return String(Number.isFinite(s) ? Math.round(s / 60) : fallback);
};

function editOf(r: RoomLighting | undefined, lights: PartRef[], sensors: PartRef[]): Edit {
  if (!r)
    return {
      on: true,
      lights,
      sensors: sensors.map((s) => ({ ...s, turns_on: true })),
      periods: DEFAULT_PERIODS,
      off_min: '5',
      hold_min: '30',
    };
  return {
    on: r.on ?? true,
    lights: r.lights,
    sensors: r.sensors.map((s) => ({ device: s.device, part: s.part, turns_on: s.turns_on ?? true })),
    periods: (r.periods ?? DEFAULT_PERIODS) as Period[],
    off_min: mins(r.off_after, 5),
    hold_min: mins(r.hold, 30),
    dark: r.dark,
  };
}

function bodyOf(e: Edit): RoomLightingSettings {
  return {
    on: e.on,
    lights: e.lights,
    sensors: e.sensors,
    periods: e.periods.map((p) => (p.stay_off ? { name: p.name, from: p.from, stay_off: true } : { name: p.name, from: p.from, level: p.level ?? 100, stay_off: false })),
    off_after: isoDuration(Number(e.off_min) * 60),
    hold: isoDuration(Number(e.hold_min) * 60),
    ...(e.dark ? { dark: e.dark } : {}),
  };
}

/** Parts of the home with a capability, those in the room first. */
function partsWith(capability: string, place: string, filter?: (d: Device, p: Part) => boolean) {
  return (devices.value ?? [])
    .flatMap((d) => d.parts.filter((p) => has(p, capability) && (!filter || filter(d, p))).map((p) => ({ d, p })))
    .sort((a, b) => Number(b.d.place === place) - Number(a.d.place === place) || compare(partName(a.d, a.p), partName(b.d, b.p)));
}

function Runs({ place, highlight }: { place: string; highlight?: string }) {
  const [runs, setRuns] = useState<RoomLightingRun[] | null>(null);
  const last = roomLightingOf(place)?.last_run;
  useEffect(() => {
    api.roomLightingRuns(place).then(setRuns, () => setRuns([]));
  }, [place, last?.id, last?.at, last?.times]);
  // The run a light's history opened, once the runs are there.
  const shown = !!runs;
  useEffect(() => {
    if (shown && highlight) document.getElementById(highlight)?.scrollIntoView({ block: 'center' });
  }, [shown, highlight]);
  if (!runs) return null;
  return (
    <Card title={t('rl.runs')}>
      {!runs.length ? (
        <p class="muted small">{t('rl.runs_none')}</p>
      ) : (
        <div class="list">
          {runs.map((r) => (
            <div class={`row${r.id === highlight ? ' is-on' : ''}`} key={r.id} id={r.id}>
              <span class="row-text">
                <span class="row-title">{runText(r)}</span>
                <span class="row-sub">{relative(r.at)}</span>
              </span>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}

export function RoomLightingPage({ params }: { params: { id: string } }) {
  useTopics('places', 'devices');
  useRoomLighting();
  const [, go] = useLocation();
  const search = useSearch();
  const run = new URLSearchParams(search).get('run') ?? undefined;
  const place = (places.value ?? []).find((p) => p.id === params.id);
  const [loaded, setLoaded] = useState(false);
  const [e, setE] = useState<Edit | null>(null);
  const [busy, setBusy] = useState(false);
  const [moreSensors, setMoreSensors] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.roomLighting().then(
      (l) => {
        roomLighting.value = l;
        setLoaded(true);
      },
      (x) => {
        setError(errorText(x));
        setLoaded(true);
      },
    );
  }, []);
  const r = roomLightingOf(params.id);
  const lightsHere = partsWith('onoff', params.id, (d, p) => ['light', 'plug', 'switch'].includes(partKind(d, p)));
  const sensorsHere = partsWith('occupancy', params.id);
  const darkHere = partsWith('illuminance_measurement', params.id);
  useEffect(() => {
    if (!loaded || e || !devices.value) return;
    const inRoom = (d: Device) => d.place === params.id;
    setE(
      editOf(
        r,
        lightsHere.filter(({ d, p }) => inRoom(d) && partKind(d, p) === 'light').map(({ d, p }) => ({ device: d.id, part: p.id })),
        sensorsHere.filter(({ d }) => inRoom(d)).map(({ d, p }) => ({ device: d.id, part: p.id })),
      ),
    );
  }, [loaded, devices.value, r?.place]);

  if (places.value && !place)
    return (
      <div class="page">
        <Empty icon="room" title={t('page.not_found')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
      </div>
    );
  if (!place || !e) return <div class="page" aria-busy="true" />;
  const configure = may('configure', { place: place.id });
  const set = (x: Partial<Edit>) => setE({ ...e, ...x });
  const flip = <T extends { device: string; part: string }>(list: T[], item: T, max: number): T[] =>
    list.some((x) => key(x) === key(item)) ? list.filter((x) => key(x) !== key(item)) : [...list, item].slice(0, max);
  const setPeriod = (i: number, x: Partial<Period>) => set({ periods: e.periods.map((p, n) => (n === i ? { ...p, ...x } : p)) });
  const offMin = Number(e.off_min);
  const holdMin = Number(e.hold_min);
  const bad = {
    lights: !e.lights.length,
    sensors: !e.sensors.some((s) => s.turns_on),
    off: !Number.isInteger(offMin) || offMin < 1 || offMin > 240,
    hold: !Number.isInteger(holdMin) || holdMin < 0 || holdMin > 480,
    periods: new Set(e.periods.map((p) => p.name)).size !== e.periods.length || new Set(e.periods.map((p) => p.from)).size !== e.periods.length,
  };
  const invalid = Object.values(bad).some(Boolean);
  // A room's saved settings: Save waits for a change; a new one can be saved as it is.
  const changed = !r || JSON.stringify(bodyOf(e)) !== JSON.stringify(bodyOf(editOf(r, [], [])));
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const saved = await api.setRoomLighting(place.id, bodyOf(e));
      putRoom(saved);
      setE(editOf(saved, [], []));
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (x) {
      setError(errorText(x));
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    if (!(await confirm({ title: t('rl.remove_title', { room: place.name }), text: t('rl.remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await api.removeRoomLighting(place.id);
      dropRoom(place.id);
      go(`/room/${place.id}`);
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    }
  };
  const release = async () => {
    try {
      putRoom(await api.releaseRoom(place.id));
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    }
  };
  const free = NAMES.filter((n) => !e.periods.some((p) => p.name === n));
  return (
    <div class="page">
      <PageHead title={t('rl.title', { room: place.name })} back={`/room/${place.id}`} sub={t('rl.intro')} />
      {r && (
        <Card>
          <p class="small">{stateText(r)}</p>
          {(r.state.unreachable ?? []).length > 0 && <p class="field-error small">{t('rl.unreachable', { names: r.state.unreachable.map(partLabel).join(', ') })}</p>}
          {r.state.held_until && may('control', { place: place.id }) && (
            <div>
              <Button size="sm" variant="quiet" icon="refresh" onClick={() => void release()}>
                {t('rl.release')}
              </Button>
            </div>
          )}
        </Card>
      )}
      <Card>
        <form
          class="form"
          onSubmit={(x) => {
            x.preventDefault();
            if (!invalid && configure) void save();
          }}
        >
          <fieldset class="stack-sm" disabled={!configure}>
            <SwitchRow label={t('rl.on')} hint={t('rl.on_hint')} checked={e.on} onChange={(on) => set({ on })} />
          </fieldset>
          <fieldset class="stack-sm" disabled={!configure}>
            <legend>{t('rl.lights')}</legend>
            {[lightsHere.filter(({ d }) => d.place === place.id), lightsHere.filter(({ d }) => d.place !== place.id)].map((group, g) => {
              const chips = (
                <div class="chips" role="group" aria-label={t('rl.lights')}>
                  {group.map(({ d, p }) => (
                    <button
                      type="button"
                      class="chip"
                      key={`${d.id}/${p.id}`}
                      aria-pressed={e.lights.some((x) => key(x) === `${d.id}/${p.id}`)}
                      onClick={() => set({ lights: flip(e.lights, { device: d.id, part: p.id }, MAX_LIGHTS) })}
                    >
                      {partName(d, p)}
                    </button>
                  ))}
                </div>
              );
              if (!group.length) return null;
              return g === 0 ? (
                <div key="here">{chips}</div>
              ) : (
                <details key="others" open={group.some(({ d, p }) => e.lights.some((x) => key(x) === `${d.id}/${p.id}`))}>
                  <summary class="small">{t('rl.other_lights', { count: group.length })}</summary>
                  {chips}
                </details>
              );
            })}
            {bad.lights && <p class="field-error">{t('rl.no_lights')}</p>}
          </fieldset>
          <fieldset class="stack-sm" disabled={!configure}>
            <legend>{t('rl.sensors')}</legend>
            {sensorsHere.map(({ d, p }) => {
              const chosen = e.sensors.find((x) => key(x) === `${d.id}/${p.id}`);
              // Sensors of other rooms only while chosen, or under "More".
              if (d.place !== place.id && !chosen && !moreSensors) return null;
              return (
                <div class="stack-sm" key={`${d.id}/${p.id}`}>
                  <SwitchRow
                    label={partName(d, p)}
                    hint={d.place !== place.id ? t('rl.elsewhere') : undefined}
                    checked={!!chosen}
                    onChange={(v) => set({ sensors: v ? [...e.sensors, { device: d.id, part: p.id, turns_on: true }].slice(0, MAX_SENSORS) : e.sensors.filter((x) => key(x) !== `${d.id}/${p.id}`) })}
                  />
                  {chosen && (
                    <Segmented
                      label={partName(d, p)}
                      value={chosen.turns_on ? 'on' : 'keep'}
                      onChange={(v) => set({ sensors: e.sensors.map((x) => (key(x) === key(chosen) ? { ...x, turns_on: v === 'on' } : x)) })}
                      options={[
                        { value: 'on', label: t('rl.turns_on') },
                        { value: 'keep', label: t('rl.keeps_on') },
                      ]}
                    />
                  )}
                </div>
              );
            })}
            {!moreSensors && sensorsHere.some(({ d, p }) => d.place !== place.id && !e.sensors.some((x) => key(x) === `${d.id}/${p.id}`)) && (
              <div>
                <Button size="sm" variant="quiet" icon="plus" onClick={() => setMoreSensors(true)}>
                  {t('rl.other_sensors')}
                </Button>
              </div>
            )}
            {!sensorsHere.length && <p class="muted small">{t('rl.no_sensors_here')}</p>}
            {bad.sensors && <p class="field-error">{t('rl.no_sensors')}</p>}
          </fieldset>
          <fieldset class="stack-sm" disabled={!configure}>
            <legend>{t('rl.periods')}</legend>
            {e.periods.map((p, i) => (
              <div class="stack-sm" key={i}>
                <div class="form-row">
                  <SelectField label={t('rl.period')} value={p.name} options={NAMES.filter((n) => n === p.name || free.includes(n)).map((n) => ({ value: n, label: t(`rl.period_${n}`) }))} onValue={(v) => setPeriod(i, { name: v as Name })} />
                  <TextField label={t('rl.from')} type="time" value={p.from} onValue={(from) => setPeriod(i, { from })} required />
                </div>
                <SwitchRow label={t('rl.stays_off')} hint={t('rl.stays_off_hint')} checked={!!p.stay_off} onChange={(stay_off) => setPeriod(i, { stay_off })} />
                {!p.stay_off && <Slider label={t('rl.level')} value={p.level ?? 100} min={1} max={100} format={(v) => percent(v)} onCommit={(level) => setPeriod(i, { level })} />}
                {e.periods.length > 1 && (
                  <div>
                    <Button size="sm" variant="quiet" icon="x" onClick={() => set({ periods: e.periods.filter((_, n) => n !== i) })}>
                      {t('rl.remove_period')}
                    </Button>
                  </div>
                )}
              </div>
            ))}
            {bad.periods && <p class="field-error">{t('rl.periods_twice')}</p>}
            {free.length > 0 && e.periods.length < 4 && (
              <div>
                <Button size="sm" icon="plus" onClick={() => set({ periods: [...e.periods, { name: free[0]!, from: '12:00', level: 100 }] })}>
                  {t('rl.add_period')}
                </Button>
              </div>
            )}
          </fieldset>
          <fieldset class="stack-sm" disabled={!configure}>
            <legend>{t('rl.when_off')}</legend>
            <TextField label={t('rl.off_after')} type="number" min={1} max={240} value={e.off_min} onValue={(off_min) => set({ off_min })} suffix={t('rl.minutes')} error={bad.off ? t('rl.off_range') : null} hint={t('rl.off_hint')} />
            <TextField label={t('rl.hold')} type="number" min={0} max={480} value={e.hold_min} onValue={(hold_min) => set({ hold_min })} suffix={t('rl.minutes')} error={bad.hold ? t('rl.hold_range') : null} hint={t('rl.hold_hint')} />
          </fieldset>
          <fieldset class="stack-sm" disabled={!configure}>
            <legend>{t('rl.dark')}</legend>
            <SelectField
              label={t('rl.dark_sensor')}
              value={e.dark ? key(e.dark) : ''}
              options={[{ value: '', label: t('rl.dark_none') }, ...darkHere.map(({ d, p }) => ({ value: `${d.id}/${p.id}`, label: partName(d, p) }))]}
              onValue={(v) => {
                const [device, part] = v.split('/');
                set({ dark: device && part ? { device, part, below: e.dark?.below ?? 30 } : undefined });
              }}
            />
            {e.dark && (
              <TextField
                label={t('rl.dark_below')}
                type="number"
                min={1}
                max={100000}
                value={String(e.dark.below)}
                onValue={(v) => set({ dark: { ...e.dark!, below: Math.max(1, Number(v) || 1) } })}
                suffix="lx"
              />
            )}
          </fieldset>
          {error && (
            <p class="field-error" role="alert">
              {error}
            </p>
          )}
          {configure && (
            <div class="form-actions">
              {r && (
                <Button variant="quiet" icon="trash" onClick={() => void remove()}>
                  {t('common.remove')}
                </Button>
              )}
              <Button type="submit" variant="primary" busy={busy} disabled={invalid || !changed}>
                {t('common.save')}
              </Button>
            </div>
          )}
        </form>
      </Card>
      {r && <Runs place={place.id} highlight={run} />}
    </div>
  );
}

/** The Automations page's Lighting tab: each room's Room Lighting, and Adaptive Lighting. */
export function LightingList() {
  useTopics('places', 'devices');
  useRoomLighting();
  const [, go] = useLocation();
  useEffect(() => {
    api.roomLighting().then(
      (l) => (roomLighting.value = l),
      () => (roomLighting.value = []),
    );
  }, []);
  const list = roomLighting.value;
  if (!list) return <div aria-busy="true" />;
  const rooms = (places.value ?? []).filter((p) => p.type === 'room' || p.type === 'zone');
  const without = rooms.filter((p) => !list.some((r) => r.place === p.id)).sort((a, b) => compare(a.name, b.name));
  const configure = may('configure');
  return (
    <div class="stack">

      {!list.length ? (
        <Empty icon="light" title={t('rl.list_empty')}>
          {t('rl.list_empty_text')}
        </Empty>
      ) : (
        <ul class="auto-list">
          {[...list]
            .sort((a, b) => compare(a.name, b.name))
            .map((r) => (
              <li class="auto-item" key={r.place}>
                <Link href={`/room/${r.place}/lighting`} class="auto-main">
                  <span class="row-title">{r.name}</span>
                  <span class="row-sub">{stateText(r)}</span>
                  <span class="auto-state">
                    {r.on ? <Pill tone="ok">{t('automation.on')}</Pill> : <Pill>{t('automation.off')}</Pill>}
                    {r.last_run && <span>{`${runText(r.last_run)} · ${relative(r.last_run.at)}`}</span>}
                  </span>
                </Link>
              </li>
            ))}
        </ul>
      )}
      {configure && without.length > 0 && (
        <SelectField label={t('rl.set_up')} value="" placeholder={t('rl.set_up_pick')} options={without.map((p) => ({ value: p.id, label: p.name }))} onValue={(v) => v && go(`/room/${v}/lighting`)} />
      )}
      <p class="small">
        <Link href="/settings/adaptive">{t('rl.adaptive_link')}</Link>
      </p>
    </div>
  );
}
