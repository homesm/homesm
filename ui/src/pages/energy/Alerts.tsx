// The Energy page's alerts card (`GET /energy/alerts`, docs/contracts/api.md,
// "The Energy device and ready-made alerts"): each ready-made alert with a
// one-tap switch, protective or nudge said in words, its limits, and for an
// administrator its people; a part left on with a picker of the parts that
// draw power; the alerts active now; "Make it a rule" opens the rule editor
// with the same check as an ordinary rule (rules.ts). A protective alert is
// switched by someone who may configure the home; a nudge by anyone, for
// themselves alone, with their own price where it needs one. The page's
// address `/energy?rule=<id>` (a notification's "Make it a rule") opens the
// editor with that alert's rule. A chunk of its own, loaded with the card
// (energy/slots.tsx, `CARDS`). The core decides everything; nothing is
// counted here.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { request } from '../../api/client';
import type { Device, EnergyAlert, EnergyAlerts } from '../../api/types';
import type { EnergyContext } from '../../energy/slots';
import { Button, Card, Pill, Row, SelectField, Switch, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { devices } from '../../state/live';
import { loadPeople, may, people, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { sinceWhen, when } from '../../text/format';
import { partName } from '../../text/names';
import { t } from '../../text/t';
import { alertRule, openRule } from './rules';

const enc = encodeURIComponent;

/** A part that may be watched for being left on: it measures power, or switches with an estimate. */
const drawsPower = (d: Device) =>
  d.module !== 'energy' && d.module !== 'helpers' && d.module !== 'lists' && d.module !== 'homes'
    ? d.parts.filter((p) => p.capabilities.some((c) => c.capability === 'power_measurement') || (!!p.estimate && p.capabilities.some((c) => c.capability === 'onoff')))
    : [];

/** An alert's name: the part's, for one left on. */
function title(a: EnergyAlert): string {
  if (a.kind === 'left_on') {
    const d = devices.value?.find((x) => x.id === a.device);
    const p = d?.parts.find((x) => x.id === a.part);
    return t('energy.alert_left_on', { name: d && p ? partName(d, p) : (a.device ?? '') });
  }
  return t(TITLES[a.kind] ?? 'energy.alert_price_above');
}

const TITLES: Record<string, Parameters<typeof t>[0]> = {
  meter_silent: 'energy.alert_meter_silent',
  far_above_usual: 'energy.alert_far_above_usual',
  water_running: 'energy.alert_water_running',
  capacity_peak: 'energy.alert_capacity_peak',
  phase_overload: 'energy.alert_phase_overload',
  solar_below_forecast: 'energy.alert_solar_below_forecast',
};

/** Its limits in words. */
function limits(a: EnergyAlert): string {
  const l = { ...a.limits, ...(a.my_limits ?? {}) };
  if (a.kind === 'left_on') {
    const p = devices.value?.find((x) => x.id === a.device)?.parts.find((x) => x.id === a.part);
    const powered = p?.capabilities.some((c) => c.capability === 'power_measurement');
    return powered ? t('energy.alert_limit_left_on', { watts: l.watts ?? 50, minutes: l.minutes ?? 180 }) : t('energy.alert_limit_on', { minutes: l.minutes ?? 180 });
  }
  if (a.kind === 'meter_silent') return t('energy.alert_limit_meter', { minutes: l.minutes ?? 60 });
  if (a.kind === 'far_above_usual') return t('energy.alert_limit_far', { percent: l.percent ?? 50 });
  if (a.kind === 'water_running') return t('energy.alert_limit_water', { minutes: l.minutes ?? 30 });
  if (a.kind === 'capacity_peak') return t('energy.alert_limit_capacity');
  if (a.kind === 'phase_overload') return t('energy.alert_limit_phase', { percent: l.percent ?? 100, minutes: l.minutes ?? 2 });
  if (a.kind === 'solar_below_forecast') return t('energy.alert_limit_solar', { percent: Math.round((l.share ?? 0.5) * 100), minutes: l.minutes ?? 60 });
  return l.price === null || l.price === undefined ? t('energy.alert_limit_price_none') : t('energy.alert_limit_price', { price: l.price });
}

/** The fields of an alert's limits. */
type Field = 'watts' | 'minutes' | 'price' | 'percent' | 'share';
const FIELDS: Record<string, Field[]> = {
  left_on: ['watts', 'minutes'],
  meter_silent: ['minutes'],
  far_above_usual: ['percent'],
  price_above: ['price'],
  water_running: ['minutes'],
  phase_overload: ['percent', 'minutes'],
  solar_below_forecast: ['share', 'minutes'],
};
const LABEL = { watts: 'energy.alert_watts', minutes: 'energy.alert_minutes', price: 'energy.alert_price', percent: 'energy.alert_percent', share: 'energy.alert_share' } as const;
/** A field's label: a phase's percent is of the main fuse. */
const label = (kind: string, f: Field) => t(kind === 'phase_overload' && f === 'percent' ? 'energy.alert_load' : LABEL[f]);

/** One alert: its switch, its words, and, opened, its limits and people. */
function AlertRow({ a, all, set, energy }: { a: EnergyAlert; all: EnergyAlerts; set: (x: EnergyAlerts) => void; energy: string }) {
  const [, go] = useLocation();
  const admin = may('configure');
  // Open for the person's own limit (a nudge turned on that needs a price), or for the home's limits and people.
  const [open, setOpen] = useState<false | 'mine' | 'home'>(false);
  const [busy, setBusy] = useState(false);
  const own = !a.protective;
  const [form, setForm] = useState<Record<string, string>>({});
  const [chosen, setChosen] = useState<string[] | null>(a.people);
  const value = (f: Field) => form[f] ?? String((open === 'mine' ? a.my_limits?.[f] : undefined) ?? a.limits[f] ?? '');
  const numbers = () => {
    const out: Record<string, number> = {};
    for (const f of FIELDS[a.kind] ?? []) {
      const v = value(f).trim();
      if (v !== '') out[f] = Number(v.replace(',', '.'));
    }
    return out;
  };
  const put = (path: string, body: unknown) => request<EnergyAlerts>('PUT', `/energy/alerts/${enc(a.id)}${path}`, body);
  const run = async (f: () => Promise<EnergyAlerts>) => {
    setBusy(true);
    try {
      set(await f());
      setOpen(false);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const on = own ? a.mine : a.on;
  const needsPrice = a.kind === 'price_above' && (a.my_limits?.price ?? a.limits.price) == null;
  // A nudge is the person's own switch; a protective alert the home's, with its limits and people kept.
  const flip = (v: boolean) => {
    if (own && v && needsPrice) return setOpen('mine');
    void run(() => (own ? put('/mine', { on: v }) : put('', { on: v, limits: a.limits, people: a.people })));
  };
  // The person's own limit turns their nudge on; an administrator's form is the home's: the limits and
  // the people, for a nudge with its price, never the person's own switch.
  const save = () =>
    run(() =>
      open === 'mine' ? put('/mine', { on: true, limits: numbers() }) : put('', { on: own ? true : a.on, people: chosen, limits: numbers() }),
    );
  const remove = async () => {
    setBusy(true);
    try {
      await request('DELETE', `/energy/alerts/${enc(a.id)}`);
      set({ ...all, alerts: all.alerts.filter((x) => x.id !== a.id) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const rule = () => {
    const doc = alertRule(a, energy, session.value?.person.id ?? '', devices.value ?? []);
    if (doc) openRule(doc, go);
  };
  const who = a.people ? t('energy.alert_people_chosen', { count: a.people.length }) : t(a.protective ? 'energy.alert_protective' : 'energy.alert_nudge');
  return (
    <div class="stack-sm">
      <div class="switch-row">
        <div class="stack-xs">
          <b>{title(a)}</b>
          <span class="small muted">
            {limits(a)} · {who}
          </span>
          {a.quiet_until && <span class="small muted">{t('energy.alert_quiet', { when: when(a.quiet_until) })}</span>}
        </div>
        <Switch checked={on} onChange={flip} label={title(a)} disabled={busy || (!own && !admin)} />
      </div>
      <div class="cluster">
        {(admin || own) && (
          <Button size="sm" variant="quiet" onClick={() => setOpen(open ? false : admin ? 'home' : 'mine')}>
            {t(admin ? 'energy.alert_more' : 'energy.alert_mine_limits')}
          </Button>
        )}
        {admin && (
          <Button size="sm" variant="quiet" icon="bolt" onClick={rule}>
            {t('energy.alert_rule')}
          </Button>
        )}
        {admin && a.kind === 'left_on' && (
          <Button size="sm" variant="quiet" busy={busy} onClick={() => void remove()}>
            {t('energy.alert_remove')}
          </Button>
        )}
      </div>
      {open && (
        <form
          class="stack-sm"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          {(FIELDS[a.kind] ?? []).map((f) => (
            <TextField key={f} label={label(a.kind, f)} value={value(f)} inputMode="decimal" onValue={(v) => setForm({ ...form, [f]: v })} />
          ))}
          {admin && open === 'home' && (
            <fieldset class="stack-xs">
              <legend class="small">{t('energy.alert_people')}</legend>
              <label class="cluster small">
                <input type="checkbox" checked={chosen === null} onChange={() => setChosen(chosen === null ? [] : null)} />
                {t(a.protective ? 'energy.alert_protective' : 'energy.alert_nudge')}
              </label>
              {chosen !== null &&
                (people.value ?? []).map((p) => (
                  <label class="cluster small" key={p.id}>
                    <input type="checkbox" checked={chosen.includes(p.id)} onChange={() => setChosen(chosen.includes(p.id) ? chosen.filter((x) => x !== p.id) : [...chosen, p.id])} />
                    {p.name}
                  </label>
                ))}
            </fieldset>
          )}
          <Button type="submit" size="sm" variant="primary" busy={busy}>
            {t('energy.alert_save')}
          </Button>
        </form>
      )}
    </div>
  );
}

/** Watching another part for being left on: a picker of the parts that draw power. */
function AddLeftOn({ all, set }: { all: EnergyAlerts; set: (x: EnergyAlerts) => void }) {
  const [pick, setPick] = useState('');
  const [busy, setBusy] = useState(false);
  const taken = new Set(all.alerts.map((a) => a.id));
  const options = (devices.value ?? []).flatMap((d) => drawsPower(d).map((p) => ({ value: `left_on:${d.id}:${p.id}`, label: partName(d, p) }))).filter((o) => !taken.has(o.value));
  if (!options.length) return null;
  const add = async () => {
    if (!pick) return;
    setBusy(true);
    try {
      set(await request<EnergyAlerts>('PUT', `/energy/alerts/${enc(pick)}`, { on: true }));
      setPick('');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="cluster">
      <SelectField label={t('energy.alert_add')} value={pick} onValue={setPick} options={options} placeholder={t('energy.alert_add_pick')} />
      <Button size="sm" busy={busy} disabled={!pick} onClick={() => void add()}>
        {t('energy.alert_add_do')}
      </Button>
    </div>
  );
}

/** What fired and is not answered yet. */
function Active({ all }: { all: EnergyAlerts }) {
  if (!all.active.length) return null;
  return (
    <div class="list">
      {all.active.map((x) => {
        const a = all.alerts.find((y) => y.id === x.alert);
        return (
          <Row
            key={`${x.alert}/${x.since}`}
            icon="warn"
            tone="warn"
            title={a ? title(a) : x.alert}
            sub={t('energy.alert_since', { when: sinceWhen(x.since) })}
            end={<Pill tone="warn">{t(a?.protective ? 'energy.alert_kind_protective' : 'energy.alert_kind_nudge')}</Pill>}
          />
        );
      })}
    </div>
  );
}

/** An answer of `GET /energy/alerts` as such; one not of its shape is a read that failed, never drawn. */
function shaped(x: EnergyAlerts): EnergyAlerts {
  if (!Array.isArray(x?.alerts) || !Array.isArray(x.active)) throw new Error('not an answer of the alerts');
  return x;
}

export function AlertsCard(_: { ctx: EnergyContext }) {
  const [all, setAll] = useState<EnergyAlerts | null | 'failed'>(null);
  const [, go] = useLocation();
  useEffect(() => {
    let live = true;
    if (may('configure')) void loadPeople();
    request<EnergyAlerts>('GET', '/energy/alerts')
      .then(shaped)
      .then(
        (x) => {
          if (!live) return;
          setAll(x);
          // A notification's "Make it a rule": the editor with that alert's rule.
          const id = new URLSearchParams(location.search).get('rule');
          const a = id ? x.alerts.find((y) => y.id === id) : undefined;
          const doc = a && x.device ? alertRule(a, x.device, session.value?.person.id ?? '', devices.value ?? []) : null;
          if (doc) openRule(doc, go, true);
        },
        () => live && setAll('failed'),
      );
    return () => {
      live = false;
    };
  }, []);
  return (
    <Card title={t('energy.alerts')}>
      {all === 'failed' ? (
        <p class="muted">{t('energy.alerts_failed')}</p>
      ) : !all ? (
        <div class="chart-loading" aria-busy="true" />
      ) : (
        <div class="stack">
          <p class="small muted">{t('energy.alerts_intro')}</p>
          <Active all={all} />
          {all.alerts.map((a) => (
            <AlertRow key={a.id} a={a} all={all} set={setAll} energy={all.device ?? ''} />
          ))}
          {may('configure') && <AddLeftOn all={all} set={setAll} />}
        </div>
      )}
    </Card>
  );
}
