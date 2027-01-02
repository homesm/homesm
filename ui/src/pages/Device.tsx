// A device's page: every control it has, a history graph per value, what
// happened to it and why, its settings (name, room, kind, hidden, parts), its
// firmware and an update for it; for an administrator, who may use it.
import { useEffect, useMemo, useState } from 'preact/hooks';
import { Link, useLocation } from 'wouter-preact';
import { api, away } from '../api/client';
import type { Activity, Device, DeviceUses, Part, Replacement, Series } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Card, Empty, IconButton, LinkButton, Pill, Segmented, SelectField, SwitchRow, TextField, cx } from '../kit/kit';
import { IdentifyButton, OnOffSwitch, OutcomeMark } from '../controls/controls';
import { PartControls, RestartButton, SHOWN_BY_CONTROLS, ShutdownButton } from '../controls/more';
import { airLevel, LEVEL_TONE } from '../controls/values';
import { nothingOn, offlineText, qualityText, unconfirmed, unreachable, valueDef, valueText } from '../controls/values';
import { DIAGNOSTIC, capIcon, componentName, componentsOf, deviceById, deviceIcon, floorGroups, has, homePlace, kindIcon, placePath, tilesOf } from '../home/model';
import { IconPick } from '../kit/IconPick';
import { errorText } from '../state/errors';
import { devices, modules, onTopic, reading, useTopics } from '../state/live';
import { homeName } from '../state/homes';
import { technical } from '../state/menu';
import { deviceNetwork, howName, netWithRadio, networkHref, wayOf } from './add/connect';
import { OwnProgram } from './OwnProgram';
import { placeWords } from './placeWords';
import { Unreachable } from './Reconnect';
import { catalogue, energyOn, isAdmin, loadPeople, may, session } from '../state/system';
import { lazyPart } from '../kit/lazy';
import { groupName, groups, loadGroups } from '../people/groups';
import { toast } from '../state/toasts';
import { compare, date, relative, time, when } from '../text/format';
import { boolText, capName, eventName, kindName, optionName, partId, partName, valueName } from '../text/names';
import { t } from '../text/t';
import { activityText, assistantOf, causeOf, causeText, evidenceOf, loadAutomationNames, whoCaused } from './causes';
import { Chart } from './Chart';
import { HelperCard } from './helpers';
import { buttonName, isRemoteCap, isRemoteDevice, SendMark, sendIr } from '../controls/infrared';
import { isPrices, isSolarForecast, isWeather } from '../controls/weather';
import { PriceForecast, SolarForecast, WeatherForecast } from './Forecast';
import { SetupFlow } from './SetupFlow';
import { Dialog } from '../kit/dialog';
import { partOutcome } from '../state/commands';
import type { Module } from '../api/types';
import { ensureScreen, isFavourite, toggleFavourite } from '../home/screen';
import { ListPanel } from '../lists/ListPanel';

import { FirmwareCard, UpdateMark } from './firmware';
import { constantOffer, energyCard } from './energyParts';
import { EnergyOff, countsEnergy } from '../energy/off';
import '../styles/pages.css';

const WhoMayUse = lazyPart(() => import('./WhoMayUse').then((m) => m.WhoMayUse));
const ReplaceDialog = lazyPart(() => import('./Replace').then((m) => m.ReplaceDialog));
const MoveHomeDialog = lazyPart(() => import('./MoveHome').then((m) => m.MoveHomeDialog));
const EnergyCard = lazyPart(() => import('./EnergyCard').then((m) => m.EnergyCard));
const ConstantEntry = lazyPart(() => import('./EnergyCard').then((m) => m.ConstantEntry));
const RadarSection = lazyPart(() => import('../radar/RadarPanel').then((m) => m.RadarSection));

/** The core's devices of a home that stay in it and in the whole home: its Energy device and its rain radar. */
export const stays = (d: Device) => d.module === 'energy' || d.module === 'radar';

/** "Move to another home": for an administrator of an installation of several homes. */
function MoveButton({ device }: { device: Device }) {
  const [open, setOpen] = useState(false);
  if (!isAdmin.value || (session.value?.homes ?? 1) < 2 || away || stays(device)) return null;
  return (
    <>
      <Button variant="quiet" icon="home" onClick={() => setOpen(true)}>
        {t('device.move')}
      </Button>
      {open && <MoveHomeDialog device={device} onClose={() => setOpen(false)} />}
    </>
  );
}

/** The core's own devices have no hardware to replace. */
export const replaceable = (d: Device) => !['helpers', 'lists', 'machine', 'energy', 'radar'].includes(d.module);

/** Where it is used: each rule, routine, scene, screen or helper once, linked, with how many places within it. */
function UsedIn({ device }: { device: Device }) {
  const [uses, setUses] = useState<DeviceUses | null>(null);
  useEffect(() => {
    let live = true;
    api.deviceUses(device.id).then(
      (u) => live && setUses(u),
      () => live && setUses({ device: device.id, uses: [] }),
    );
    return () => {
      live = false;
    };
  }, [device.id]);
  const ofGroups = !!uses?.uses.some((u) => u.in.kind === 'screen' && u.in.id.startsWith('group:') && !u.in.name);
  useEffect(() => void (ofGroups && loadGroups()), [ofGroups]);
  if (!uses) return null;
  const owners = new Map<string, { kind: string; id: string; name?: string; n: number }>();
  for (const u of uses.uses) {
    const k = `${u.in.kind}/${u.in.id}`;
    const o = owners.get(k) ?? { ...u.in, n: 0 };
    o.n += 1;
    owners.set(k, o);
  }
  const href = (o: { kind: string; id: string }) =>
    o.kind === 'rule' ? `/automation/rules/${o.id}` : o.kind === 'routine' ? `/automation/routines/${o.id}` : o.kind === 'scene' ? `/automation/scenes/${o.id}` : o.kind === 'helper' ? `/device/${o.id}` : o.kind === 'screen' ? '/' : o.kind === 'adaptive_lighting' ? '/settings/adaptive' : o.kind === 'room_lighting' ? `/room/${o.id}/lighting` : undefined;
  // A home screen is named by whose it is: the core says a person's, a panel's and a group's own name; everyone's and a ready-made group's are said in the viewer's language.
  const nameOf = (o: { kind: string; id: string; name?: string }) =>
    o.name ?? (o.kind !== 'screen' ? o.id : o.id === 'home' ? t('menu.who_everyone') : groupName(groups.value?.find((g) => o.id === `group:${g.id}`)) || t('device.use_screen'));
  const list = [...owners.values()];
  return (
    <Card title={t('device.used_in')}>
      {!list.length ? (
        <p class="muted small">{t('device.used_in_none')}</p>
      ) : (
        <div class="list">
          {list.map((o) => {
            const to = href(o);
            const body = (
              <>
                <span class="row-text">
                  <span class="row-title">{nameOf(o)}</span>
                  <span class="row-sub">{t(`device.use_${o.kind}` as 'device.use_rule')}{o.n > 1 ? ` · ${t('device.use_places', { count: o.n })}` : ''}</span>
                </span>
              </>
            );
            return to ? (
              <Link href={to} class="row" key={`${o.kind}/${o.id}`}>
                {body}
              </Link>
            ) : (
              <div class="row" key={`${o.kind}/${o.id}`}>
                {body}
              </div>
            );
          })}
          {uses.more && <p class="muted small">{t('device.used_in_more', { count: uses.more })}</p>}
        </div>
      )}
    </Card>
  );
}

/** "Replace this device…": a button that opens the dialog, loaded when first used. */
function ReplaceButton({ device, label, size, variant = 'quiet' }: { device: Device; label: string; size?: 'sm'; variant?: 'quiet' | 'primary' | 'secondary' }) {
  const [open, setOpen] = useState(false);
  if (!replaceable(device)) return null;
  return (
    <>
      <Button variant={variant} size={size} icon="refresh" onClick={() => setOpen(true)}>
        {label}
      </Button>
      {open && <ReplaceDialog old={device} onClose={() => setOpen(false)} />}
    </>
  );
}

/** "Replaced on 8 Nov 2026: TRETAKT smart plug → Shelly Plus 1". */
const hardwareName = (h: Replacement['before']) => h.model || h.maker || h.module_device;
function replacedText(r: Replacement): string {
  return t('device.replaced_on', { when: date(r.at), before: hardwareName(r.before), after: hardwareName(r.after) });
}

function ValueRow({ device, part, cap, value }: { device: Device; part: Part; cap: string; value: string }) {
  const r = reading(device.id, part.id, cap, value).value;
  const nothing = nothingOn(device, cap, value, r);
  const q = nothing ? null : qualityText(r, device);
  const level = r && r.data !== undefined && cap !== 'air_quality' ? airLevel(cap, r.data) : null;
  return (
    <div class="value-row">
      <span class="value-name">{valueName(cap, value)}</span>
      <span class={cx('value-data num', q && 'is-untrusted')}>
        {nothing ? t('cal.nothing') : r && r.data !== undefined ? valueText(cap, value, r.data) : t('value.none')}
        {level && <span class={`pill tone-${LEVEL_TONE[level]}`}>{optionName(level)}</span>}
      </span>
      <span class="value-when">{q ?? (r && !nothing ? relative(r.at) : '')}</span>
    </div>
  );
}

/** The values a part reports, per capability, except the ones its controls already show. */
function valuesOf(part: Part, diagnostic: boolean, control = true): [string, string][] {
  const out: [string, string][] = [];
  for (const c of part.capabilities) {
    if (DIAGNOSTIC.has(c.capability) !== diagnostic) continue;
    if (SHOWN_BY_CONTROLS.has(c.capability) && control) continue;
    if (c.capability === 'list') continue;
    const def = catalogue.value?.capabilities.find((x) => x.id === c.capability);
    const ids = new Set([...(def?.values ?? []).filter((v) => !v.optional).map((v) => v.id), ...(c.values ?? [])]);
    for (const v of ids) out.push([c.capability, v]);
  }
  return out;
}

function PartSection({ device, part, title }: { device: Device; part: Part; title?: string }) {
  // A device too old for its module takes no commands: its parts are shown, not controlled.
  const control = may('control', { device: device.id, place: device.place }) && !device.firmware_required;
  const vals = valuesOf(part, false, control);
  const note = has(part, 'onoff') && !unreachable(device) ? unconfirmed(reading(device.id, part.id, 'onoff', 'on').value) : null;
  return (
    <div class="stack">
      {title && <h3 class="control-title">{title}</h3>}
      {has(part, 'onoff') && (
        <div class="switch-row big-switch">
          <span class="switch-row-text">
            <span class="switch-row-label">{capName('onoff')}</span>
            {note && <span class="switch-row-hint">{note}</span>}
          </span>
          <span class="cluster">
            <OutcomeMark device={device} part={part} />
            {control ? <OnOffSwitch device={device} part={part} label={partName(device, part)} /> : <span>{valueText('onoff', 'on', reading(device.id, part.id, 'onoff', 'on').value?.data)}</span>}
          </span>
        </div>
      )}
      <PartControls device={device} part={part} control={control} />
      {has(part, 'list') && <ListPanel device={device} control={control} />}
      {/* A calendar's events are on its page of the Calendar tab. */}
      {has(part, 'calendar') && (
        <LinkButton href={`/calendar/${encodeURIComponent(device.id)}`} icon="calendar">
          {t('cal.open')}
        </LinkButton>
      )}
      {vals.length > 0 && (
        <div class="values">
          {vals.map(([c, v]) => (
            <ValueRow device={device} part={part} cap={c} value={v} key={`${c}.${v}`} />
          ))}
        </div>
      )}
      {has(part, 'button') && <ButtonEvents device={device} />}
    </div>
  );
}

function ButtonEvents({ device }: { device: Device }) {
  const [list, setList] = useState<Activity[]>([]);
  useEffect(() => {
    api.activity({ device: device.id, limit: 50 }).then((p) => setList(p.entries.filter((e) => e.what === 'event').slice(0, 5)), () => undefined);
    return onTopic('activity', (m) => {
      const add = (Array.isArray(m.data) ? m.data : [m.data]) as Activity[];
      const mine = add.filter((a) => a && a.device === device.id && a.what === 'event');
      if (mine.length) setList((l) => [...mine, ...l].slice(0, 5));
    });
  }, [device.id]);
  return (
    <div class="values">
      {list.length ? (
        list.map((e) => (
          <div class="value-row" key={e.id}>
            <span class="value-name">{eventName(e.capability ?? 'button', e.value ?? '', e.data)}</span>
            <span class="value-data">{e.part && device.parts.length > 1 ? partName(device, device.parts.find((p) => p.id === e.part) ?? device.parts[0]!) : ''}</span>
            <span class="value-when">{relative(e.at)}</span>
          </div>
        ))
      ) : (
        <p class="muted small">{t('tile.no_press')}</p>
      )}
    </div>
  );
}

type Range = 'day' | 'week' | 'month';
const RANGE_MS: Record<Range, number> = { day: 86400e3, week: 7 * 86400e3, month: 30 * 86400e3 };
const RESOLUTION: Record<Range, 'raw' | '5m' | '1h'> = { day: 'raw', week: '5m', month: '1h' };

/** Values worth a graph: numbers that are measured or counted, and states that switch. */
function graphable(device: Device): { part: Part; cap: string; value: string }[] {
  const out: { part: Part; cap: string; value: string }[] = [];
  for (const part of device.parts)
    for (const c of part.capabilities) {
      if (DIAGNOSTIC.has(c.capability) && c.capability !== 'battery') continue;
      // A forecast is what was expected, not a history worth a graph.
      if (c.capability === 'weather' || c.capability === 'solar_forecast' || c.capability === 'electricity_price') continue;
      const def = catalogue.value?.capabilities.find((x) => x.id === c.capability);
      for (const v of def?.values ?? []) {
        if (v.optional && !(c.values ?? []).includes(v.id)) continue;
        if (v.statistics || v.type === 'boolean' || (c.capability === 'level' && v.id === 'level') || (c.capability === 'battery' && v.id === 'level'))
          if (!(c.capability === 'battery' && v.id !== 'level')) out.push({ part, cap: c.capability, value: v.id });
      }
    }
  return out;
}

function History({ device }: { device: Device }) {
  const options = useMemo(() => graphable(device), [device]);
  const [pick, setPick] = useState(0);
  const [range, setRange] = useState<Range>('day');
  const [series, setSeries] = useState<Series | null>(null);
  const [failed, setFailed] = useState(false);
  const [now, setNow] = useState(Date.now());
  const sel = options[pick] ?? options[0];
  // Read again after a replacement, so that the graph reaches its mark.
  useEffect(() => {
    if (!sel) return;
    const to = Date.now();
    setNow(to);
    setFailed(false);
    let gone = false;
    api
      .samples({ device: device.id, part: sel.part.id, capability: sel.cap, value: sel.value, from: new Date(to - RANGE_MS[range]).toISOString(), resolution: RESOLUTION[range] })
      .then(
        (s) => !gone && setSeries(s),
        () => !gone && (setSeries(null), setFailed(true)),
      );
    return () => {
      gone = true;
    };
  }, [device.id, sel?.part.id, sel?.cap, sel?.value, range, device.replacements?.[0]?.at]);
  if (!sel) return null;
  const def = valueDef(sel.cap, sel.value);
  const label = valueName(sel.cap, sel.value);
  return (
    <Card title={t('device.history')}>
      <div class="history-controls">
        {options.length > 1 && (
          <div class="chips" role="group" aria-label={t('device.history_value')}>
            {options.map((o, i) => (
              <button type="button" class="chip" aria-pressed={o === sel} onClick={() => setPick(i)} key={`${o.part.id}.${o.cap}.${o.value}`}>
                <Icon name={capIcon(o.cap)} size={14} />
                {valueName(o.cap, o.value)}
                {device.parts.length > 1 ? ` · ${partName(device, o.part)}` : ''}
              </button>
            ))}
          </div>
        )}
        <Segmented
          label={t('device.history_range')}
          value={range}
          onChange={setRange}
          options={[
            { value: 'day', label: t('device.range_day') },
            { value: 'week', label: t('device.range_week') },
            { value: 'month', label: t('device.range_month') },
          ]}
        />
      </div>
      {failed ? (
        <p class="muted">{t('device.history_failed')}</p>
      ) : series ? (
        <Chart
          series={series}
          from={now - RANGE_MS[range]}
          to={now}
          label={t('device.history_label', { value: label, name: device.name })}
          words={def?.type === 'boolean' ? [boolText(sel.cap, sel.value, true), boolText(sel.cap, sel.value, false)] : undefined}
          decimals={Math.min(def?.decimals ?? 1, 1)}
          marks={(device.replacements ?? []).map((r) => ({ at: Date.parse(r.at), label: t('chart.replaced'), text: replacedText(r) }))}
        />
      ) : (
        <div class="chart chart-loading" aria-busy="true" />
      )}
    </Card>
  );
}

/** Entries of "What happened" shown before "Show more". */
const ACTIVITY_SHOWN = 5;
/** Entries above which the open list offers filters by day and by who did it. */
const ACTIVITY_FILTERS = 10;

/** What happened to the device: the latest few; opened, every entry read so
 * far with older ones on request, and with many, filters by day and by who
 * or what did it, worked out from the entries already here. */
function ActivityList({ device }: { device: Device }) {
  const [list, setList] = useState<Activity[] | null>(null);
  const [next, setNext] = useState<string | undefined>();
  const [more, setMore] = useState(false);
  const [open, setOpen] = useState(false);
  const [day, setDay] = useState('');
  const [by, setBy] = useState('');
  useEffect(() => {
    setOpen(false);
    setDay('');
    setBy('');
    loadAutomationNames();
    void loadPeople();
    setList(null);
    api.activity({ device: device.id, limit: 30 }).then(
      (p) => {
        setList(p.entries);
        setNext(p.next);
      },
      () => setList([]),
    );
    return onTopic('activity', (m) => {
      const add = (Array.isArray(m.data) ? m.data : [m.data]) as Activity[];
      const mine = add.filter((a) => a && a.device === device.id);
      if (mine.length && m.type === 'changed') setList((l) => [...mine.filter((a) => !(l ?? []).some((x) => x.id === a.id)), ...(l ?? [])].slice(0, 300));
    });
  }, [device.id]);
  const loadMore = async () => {
    if (!next) return;
    setMore(true);
    try {
      const p = await api.activity({ device: device.id, limit: 50, before: next });
      setList((l) => [...(l ?? []), ...p.entries]);
      setNext(p.next);
    } finally {
      setMore(false);
    }
  };
  const byId = new Map((list ?? []).map((a) => [a.id, a]));
  const all = list ?? [];
  const whoOf = (a: Activity) => causeText(whoCaused(a), assistantOf(a))?.text ?? '';
  const filters = open && all.length > ACTIVITY_FILTERS;
  const days = filters ? [...new Set(all.map((a) => date(a.at)))] : [];
  const whos = filters ? [...new Set(all.map(whoOf).filter(Boolean))].sort(compare) : [];
  const shown = !open ? all.slice(0, ACTIVITY_SHOWN) : all.filter((a) => (!day || date(a.at) === day) && (!by || whoOf(a) === by));
  let lastDay = '';
  return (
    <Card title={t('device.activity')}>
      {filters && (
        <div class="form-row activity-filters">
          <SelectField label={t('device.activity_day')} value={day} onValue={setDay} options={[{ value: '', label: t('device.activity_every_day') }, ...days.map((d) => ({ value: d, label: d }))]} />
          <SelectField label={t('device.activity_by')} value={by} onValue={setBy} options={[{ value: '', label: t('device.activity_anyone') }, ...whos.map((w) => ({ value: w, label: w }))]} />
        </div>
      )}
      {list === null ? (
        <div class="chart-loading" aria-busy="true" />
      ) : !list.length ? (
        <p class="muted">{t('device.no_activity')}</p>
      ) : !shown.length ? (
        <p class="muted">{t('device.activity_none_match')}</p>
      ) : (
        <ol class="activity">
          {shown.map((a) => {
            const day = date(a.at);
            const head = day !== lastDay ? day : null;
            lastDay = day;
            const cause = causeText(whoCaused(a), assistantOf(a));
            const from = causeOf(a.cause)?.parent;
            const parent = from ? byId.get(from) : undefined;
            const ev = evidenceOf(a);
            return (
              <li key={a.id}>
                {head && <h3 class="activity-day">{head}</h3>}
                <div class="activity-item">
                  <span class="activity-time num">{time(a.at)}</span>
                  <div class="activity-body">
                    <span class="activity-what">
                      {activityText(a)}
                      {a.outcome && a.outcome !== 'confirmed' && !(isRemoteCap(a.capability) && a.outcome === 'sent') && (
                        <Pill tone={a.outcome === 'sent' ? 'neutral' : 'warn'}>{t(`outcome.${a.outcome}` as 'outcome.sent')}</Pill>
                      )}
                    </span>
                    {cause && (
                      <span class="activity-why">
                        <Icon name="why" size={14} />
                        {cause.href ? <Link href={cause.href}>{cause.text}</Link> : cause.text}
                        {parent && <span class="muted"> · {t('cause.because', { what: activityText(parent, true) })}</span>}
                      </span>
                    )}
                    {ev && technical.value && <span class="activity-evidence">{ev}</span>}
                  </div>
                </div>
              </li>
            );
          })}
        </ol>
      )}
      <div class="cluster">
        {!open && all.length > ACTIVITY_SHOWN && (
          <Button size="sm" variant="quiet" onClick={() => setOpen(true)}>
            {t('common.show_more')}
          </Button>
        )}
        {open && next && (
          <Button size="sm" onClick={loadMore} busy={more}>
            {t('device.activity_older')}
          </Button>
        )}
        {open && (
          <Button
            size="sm"
            variant="quiet"
            onClick={() => {
              setOpen(false);
              setDay('');
              setBy('');
            }}
          >
            {t('device.activity_fewer')}
          </Button>
        )}
      </div>
    </Card>
  );
}

function Settings({ device }: { device: Device }) {
  const [, go] = useLocation();
  const [name, setName] = useState(device.name);
  const [place, setPlace] = useState(device.place ?? '');
  const [kind, setKind] = useState(device.kind || 'other');
  const [hidden, setHidden] = useState(!!device.hidden);
  const [icon, setIcon] = useState(device.icon ?? '');
  const [parts, setParts] = useState<Record<string, string>>(Object.fromEntries(device.parts.map((p) => [p.id, p.name ?? ''])));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Again for another device, or new hardware behind this one.
  useEffect(() => {
    setName(device.name);
    setPlace(device.place ?? '');
    setKind(device.kind || 'other');
    setHidden(!!device.hidden);
    setIcon(device.icon ?? '');
    setParts(Object.fromEntries(device.parts.map((p) => [p.id, p.name ?? ''])));
  }, [device.id, device.module_device]);
  const home = homePlace.value;
  const placeOptions = [
    ...(home ? [{ value: home.id, label: t('device.whole_home') }] : []),
    ...floorGroups.value.flatMap((g) => [
      ...(g.floor ? [{ value: g.floor.id, label: g.floor.name, group: g.floor.name }] : []),
      ...g.rooms.map((r) => ({ value: r.id, label: r.name, group: g.floor?.name })),
    ]),
  ];
  const kindOptions = (catalogue.value?.kinds ?? []).map((k) => ({ value: k.id, label: kindName(k.id) }));
  const changed =
    name.trim() !== device.name || place !== (device.place ?? '') || kind !== (device.kind || 'other') || hidden !== !!device.hidden || icon !== (device.icon ?? '') || device.parts.some((p) => (parts[p.id] ?? '') !== (p.name ?? ''));
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const partChanges = Object.fromEntries(device.parts.filter((p) => (parts[p.id] ?? '') !== (p.name ?? '')).map((p) => [p.id, { name: parts[p.id] ?? '' }]));
      const saved = await api.patchDevice(device.id, {
        ...(name.trim() !== device.name ? { name: name.trim() } : {}),
        ...(place && place !== device.place ? { place } : {}),
        ...(kind !== device.kind ? { kind } : {}),
        ...(hidden !== !!device.hidden ? { hidden } : {}),
        ...(icon !== (device.icon ?? '') ? { icon } : {}),
        ...(Object.keys(partChanges).length ? { parts: partChanges } : {}),
      });
      devices.value = (devices.peek() ?? []).map((d) => (d.id === saved.id ? saved : d));
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const remove = () => removeDevice(device, go);
  return (
    <Card title={t('device.settings')}>
      <form
        class="form"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <TextField label={t('device.name')} value={name} onValue={setName} maxLength={60} required />
        {/* A device shown from another home is in that home, not in a room
            here; one built into another is where that one is. */}
        {device.module !== 'homes' && !device.part_of && !stays(device) && <SelectField label={t('device.room')} value={place} onValue={setPlace} options={placeOptions} placeholder={t('device.no_room')} />}
        <SelectField
          label={t('device.kind')}
          hint={device.kind_declared_by === 'device' || device.kind_declared_by === 'description' ? t('device.kind_from_device') : device.kind === 'other' ? t('device.kind_choose') : undefined}
          value={kind}
          onValue={setKind}
          options={kindOptions}
        />
        {device.parts.length > 1 &&
          !isRemoteDevice(device) &&
          device.parts.map((p) => (
            <TextField
              key={p.id}
              label={t('device.part_name', { part: partId(p.id) })}
              value={parts[p.id] ?? ''}
              onValue={(v) => setParts({ ...parts, [p.id]: v })}
              placeholder={partName(device, { ...p, name: undefined })}
              maxLength={60}
            />
          ))}
        <div class="field">
          <span class="field-label">{t('icon.title')}</span>
          <IconPick value={icon} auto={kindIcon(kind, device.parts[0])} onPick={setIcon} label={t('icon.title')} />
        </div>
        <SwitchRow label={t('device.hidden')} hint={t('device.hidden_hint')} checked={hidden} onChange={setHidden} />
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <div class="form-actions spread">
          {device.module === 'machine' || device.module === 'energy' ? (
            <span />
          ) : (
            <span class="cluster">
              <Button variant="quiet" icon="trash" onClick={remove}>
                {t('device.remove')}
              </Button>
              <ReplaceButton device={device} label={t('device.replace')} />
              <MoveButton device={device} />
            </span>
          )}
          <Button type="submit" variant="primary" busy={busy} disabled={!changed || !name.trim()}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </Card>
  );
}

function About({ device }: { device: Device }) {
  const diag = device.parts.flatMap((p) => valuesOf(p, true).map(([c, v]) => ({ p, c, v })));
  const identify = device.parts.find((p) => has(p, 'identify'));
  // The device's own restart; a program's is with the program.
  const restart = device.parts.find((p) => has(p, 'restart') && !has(p, 'program'));
  const shutdown = device.parts.find((p) => has(p, 'shutdown'));
  const control = !device.left_at && !device.firmware_required && may('control', { device: device.id });
  return (
    <Card title={t('device.about')}>
      {diag.length > 0 && (
        <div class="values">
          {diag.map(({ p, c, v }) => (
            <ValueRow device={device} part={p} cap={c} value={v} key={`${p.id}.${c}.${v}`} />
          ))}
        </div>
      )}
      <dl class="kv">
        {device.maker && (
          <>
            <dt>{t('device.maker')}</dt>
            <dd>{device.maker}</dd>
          </>
        )}
        {device.model && (
          <>
            <dt>{t('device.model')}</dt>
            <dd>{device.model}</dd>
          </>
        )}
        {/* A device that can be updated shows its firmware on its own card. */}
        {device.versions?.software && !device.firmware && (
          <>
            <dt>{t('device.software')}</dt>
            <dd>{device.versions.software}</dd>
          </>
        )}
        <ConnectedBy device={device} />
        {technical.value && (
          <>
            <dt>{t('device.module')}</dt>
            <dd>
              <Link href="/settings/technical">{device.module}</Link>
            </dd>
          </>
        )}
        {device.added && (
          <>
            <dt>{t('device.added')}</dt>
            <dd>{when(device.added)}</dd>
          </>
        )}
        {device.replacements?.[0] && (
          <>
            <dt>{t('device.replaced')}</dt>
            <dd>{replacedText(device.replacements[0])}</dd>
          </>
        )}
        {technical.value && (
          <>
            <dt>{t('device.id')}</dt>
            <dd class="mono">{device.id}</dd>
          </>
        )}
      </dl>
      {control && (identify || restart || shutdown) && (
        <div class="action-row">
          {identify && <IdentifyButton device={device} part={identify} />}
          {restart && <RestartButton device={device} part={restart} />}
          {shutdown && <ShutdownButton device={device} part={shutdown} />}
        </div>
      )}
    </Card>
  );
}

/** The devices built into this one (a gateway's radios), each with what it
 * is for, whether it answers and an update waiting, linked to its page. */
function Components({ device, list }: { device: Device; list: Device[] }) {
  useTopics(...list.map((c) => `values:${c.id}`));
  return (
    <Card title={t('device.components')}>
      <div class="list">
        {list.map((c) => {
          const main = c.parts.find((p) => has(p, 'network_radio'));
          const role = main && reading(c.id, main.id, 'network_radio', 'role').value;
          const sub = [role && typeof role.data === 'string' ? optionName(role.data, 'network_radio') : c.model, c.versions?.software].filter(Boolean).join(' · ');
          return (
            <Link key={c.id} href={`/device/${c.id}`} class="row row-link">
              <span class="row-icon">
                <Icon name={deviceIcon(c)} size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{componentName(c, device)}</span>
                {sub && <span class="row-sub">{sub}</span>}
              </span>
              <UpdateMark device={c} />
              {unreachable(c) && !unreachable(device) && <Pill tone="warn">{offlineText(c)}</Pill>}
              <Icon name="right" size={16} class="row-chevron" />
            </Link>
          );
        })}
      </div>
    </Card>
  );
}

/** Which network the device is on, or how it is connected. */
function ConnectedBy({ device }: { device: Device }) {
  const n = deviceNetwork(device);
  const how = wayOf(device);
  if (!n && !how) return null;
  return (
    <>
      <dt>{t('device.connected')}</dt>
      <dd>
        {/* A network's name is its module's word: whose module it is stands before it. */}
        <OwnProgram m={n?.module} />
        {n ? (
          <Link href={networkHref(n)}>{netWithRadio(n)}</Link>
        ) : (
          howName(how!)
        )}
      </dd>
    </>
  );
}

/** Stars the device's first tile: it comes first on the home screen. */
function FavouriteStar({ device }: { device: Device }) {
  useEffect(ensureScreen, []);
  const spec = tilesOf(device)[0];
  if (!spec) return null;
  const on = isFavourite(spec);
  return (
    <IconButton icon="star" class={cx(on && 'is-starred')} aria-pressed={on} label={on ? t('arrange.unstar') : t('arrange.star')} onClick={() => toggleFavourite(spec, tilesOf(device).length > 1, true)} />
  );
}

/** A remote-controlled device's buttons: send, rename, learn more, forget. */
function RemoteButtons({ device }: { device: Device }) {
  const [flow, setFlow] = useState<{ id: string; title: string } | null>(null);
  const [renaming, setRenaming] = useState<Part | null>(null);
  const [name, setName] = useState('');
  const control = may('control', { device: device.id, place: device.place });
  const configure = may('configure', { device: device.id, place: device.place });
  const mod = (modules.value ?? []).find((m) => m.id === device.module) as (Module & { setup_flows?: { id: string; title: string }[] }) | undefined;
  const flowTitle = (id: string, fallback: string) => mod?.setup_flows?.find((f) => f.id === id)?.title ?? fallback;
  const rename = async () => {
    if (!renaming) return;
    try {
      const saved = await api.patchDevice(device.id, { parts: { [renaming.id]: { name: name.trim() } } });
      devices.value = (devices.peek() ?? []).map((d) => (d.id === saved.id ? saved : d));
      setRenaming(null);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card title={t('ir.title')}>
      <p class="muted small">{t('ir.no_answer')}</p>
      <div class="list">
        {device.parts.map((p) => {
          const o = partOutcome(device.id, p.id);
          return (
            <div class="row" key={p.id}>
              <span class="row-icon">
                <Icon name="wifi" size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{buttonName(p)}</span>
              </span>
              <span class="row-end">
                <SendMark state={o?.state} />
                {configure && (
                  <IconButton
                    icon="pencil"
                    size="sm"
                    label={t('ir.rename', { button: buttonName(p) })}
                    onClick={() => {
                      setName(buttonName(p));
                      setRenaming(p);
                    }}
                  />
                )}
                {control && (
                  <Button size="sm" icon="play" onClick={() => sendIr(device, p)} disabled={device.availability === 'offline'}>
                    {t('ir.send')}
                  </Button>
                )}
              </span>
            </div>
          );
        })}
      </div>
      {configure && mod && (
        <div class="cluster">
          <Button size="sm" icon="plus" onClick={() => setFlow({ id: 'learn', title: flowTitle('learn', t('ir.learn')) })}>
            {t('ir.learn')}
          </Button>
          <Button size="sm" variant="quiet" icon="trash" onClick={() => setFlow({ id: 'forget', title: flowTitle('forget', t('ir.forget')) })}>
            {t('ir.forget')}
          </Button>
        </div>
      )}
      {flow && mod && (
        <SetupFlow module={mod.id} flow={flow.id} title={flow.title} pick={device.module_device} onClose={() => setFlow(null)} />
      )}
      {renaming && (
        <Dialog
          open
          size="sm"
          title={t('ir.rename', { button: buttonName(renaming) })}
          onClose={() => setRenaming(null)}
          onSubmit={() => name.trim() && void rename()}
          footer={
            <>
              <Button onClick={() => setRenaming(null)}>{t('common.cancel')}</Button>
              <Button type="submit" variant="primary" disabled={!name.trim()}>
                {t('common.save')}
              </Button>
            </>
          }
        >
          <TextField label={t('device.name')} value={name} onValue={setName} maxLength={60} autoFocus />
        </Dialog>
      )}
    </Card>
  );
}

/** Asks, then removes the device from HomeSM and from its network. */
async function removeDevice(device: Device, go: (to: string) => void) {
  const ok = await confirm({ title: t('device.remove_title', { name: device.name }), text: t('device.remove_text'), yes: t('device.remove'), danger: true });
  if (!ok) return;
  try {
    await api.removeDevice(device.id);
    toast({ tone: 'info', text: t('device.removing', { name: device.name }) });
    go('/');
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
  }
}

/** A device that does not answer: why, Reconnect or what to check, and "Replace it with a new one" and "Remove it". */
function NoAnswer({ device }: { device: Device }) {
  const [, go] = useLocation();
  const configure = may('configure', { device: device.id, place: device.place });
  return (
    <Unreachable device={device}>
      {configure && device.module !== 'homes' && (
        <>
          <ReplaceButton device={device} size="sm" variant="quiet" label={t('device.replace_broken')} />
          <Button size="sm" variant="quiet" icon="trash" onClick={() => void removeDevice(device, go)}>
            {t('device.remove_it')}
          </Button>
        </>
      )}
    </Unreachable>
  );
}

export function DevicePage({ params }: { params: { id: string } }) {
  useTopics('devices', 'places', 'modules', `values:${params.id}`, 'activity', 'operations');
  const d = deviceById.value.get(params.id);
  if (devices.value && !d)
    return (
      <div class="page">
        <Empty icon="search" title={t('device.gone')} action={<LinkButton href="/">{t('nav.home')}</LinkButton>} />
      </div>
    );
  if (!d) return <div class="page" aria-busy="true" />;
  const room = placePath(d.place).at(-1);
  const parts = d.parts.filter((p) => p.capabilities.some((c) => !DIAGNOSTIC.has(c.capability)));
  // A device built into another (a gateway's radio) is reached from that one's page.
  const parent = d.part_of ? deviceById.value.get(d.part_of) : undefined;
  const components = componentsOf.value.get(d.id) ?? [];
  return (
    <div class="page device-page">
      <header class="page-head device-head">
        <Link href={parent ? `/device/${parent.id}` : room ? `/room/${room.id}` : '/'} class="icon-btn page-back" aria-label={t('common.back')} title={t('common.back')}>
          <Icon name="back" />
        </Link>
        <span class="row-icon device-icon">
          <Icon name={deviceIcon(d)} size={22} />
        </span>
        <div class="page-titles">
          <h1 class="page-title">{d.name}</h1>
          {parent ? (
            <p class="page-sub">
              {t('device.built_into')} <Link href={`/device/${parent.id}`}>{parent.name}</Link>
            </p>
          ) : (
            <p class="page-sub">{[d.shared ? t('homes.from', { home: d.shared.name }) : d.module === 'homes' ? t('homes.from', { home: homeName(d.network) }) : placeWords(d.place) || t('device.no_room'), kindName(d.kind)].join(' · ')}</p>
          )}
        </div>
        {unreachable(d) && (
          <Pill tone="warn" title={offlineText(d)}>
            {offlineText(d)}
          </Pill>
        )}
        <FavouriteStar device={d} />
      </header>
      <div class="device-grid">
        <div class="stack">
          <NoAnswer device={d} />
          <Card>
            {isRemoteDevice(d) ? (
              <RemoteButtons device={d} />
            ) : isWeather(d) ? (
              <WeatherForecast device={d} />
            ) : isSolarForecast(d) ? (
              <SolarForecast device={d} />
            ) : isPrices(d) ? (
              <PriceForecast device={d} />
            ) : parts.length ? (
              parts.map((p) => <PartSection device={d} part={p} title={parts.length > 1 ? partName(d, p) : undefined} key={p.id} />)
            ) : (
              <p class="muted">{t('device.nothing_to_control')}</p>
            )}
          </Card>
          {(isWeather(d) || d.module === 'radar') && <RadarSection />}
          {components.length > 0 && <Components device={d} list={components} />}
          <History device={d} />
          {/* With energy off in the home, no energy card: the home's Energy device and one that counts something say so, with Turn on. */}
          {!energyOn.value ? (
            d.module === 'energy' ? <EnergyOff /> : countsEnergy(d) && <EnergyOff text={t('energy.off_device')} />
          ) : energyCard(d) ? (
            <EnergyCard device={d} />
          ) : (
            constantOffer(d) && <ConstantEntry device={d} part={constantOffer(d)!} />
          )}
        </div>
        <div class="stack">
          <ActivityList device={d} />
          {d.helper && may('configure', { device: d.id, place: d.place }) && <HelperCard device={d} />}
          {may('configure', { device: d.id, place: d.place }) && <UsedIn device={d} />}
          {may('configure', { device: d.id, place: d.place }) && <Settings device={d} />}
          {d.firmware && <FirmwareCard device={d} />}
          <About device={d} />
          {isAdmin.value && <WhoMayUse device={d} />}
        </div>
      </div>
    </div>
  );
}
