// Energy: what the home's devices used and what it cost, as the core works
// it out (`GET /energy`), on a page of tabs (energy/slots.tsx: the
// Overview at /energy, Electricity at /energy/electricity, Gas and Water at
// /energy/gas and /energy/water while the home has them, and what other
// parts add there). Above them the period: today, this week, this month,
// this year, the electricity billing cycle (for a home with tariffs) or two
// chosen dates, ‹ and › to the period before or after, never past the one
// holding now, a line naming a period before now (a billing cycle always,
// by its dates), the choice of period marked only while it names what is
// shown ("Today" not on another day), and what it is compared with: nothing, the period before
// or the same dates a year before, as the person last chose on this device.
// The period, the chosen dates and the comparison stay as the tab changes.
// While the period holds now, the answer is read again as each hour begins,
// and when the page is shown again after an hour began while it was hidden;
// the figures stay on screen while it reads, and a read that fails keeps
// them with the time they are from and Try again. On a wall panel, only the
// tabs a panel lets through are listed; `wall`, the page is the panel's own.
// A tab of the power now (Now) has no period above it and draws from the
// live topic alone: the period's answer, its loading block and its errors
// are never on it. An address naming a period (`?period=week&day=2026-11-16`)
// opens the page on it. While energy is off in the home, the page is one
// card in place of all this, what Energy does with Turn on (energy/off.tsx),
// and reads nothing.
import { useEffect, useId, useRef, useState } from 'preact/hooks';
import { useLocation, useSearch } from 'wouter-preact';
import { tabMove } from '../app';
import { api } from '../api/client';
import type { EnergyUse } from '../api/types';
import { showsEnergy } from '../home/model';
import { Icon } from '../kit/icons';
import { Button, Empty, IconButton, PageHead, Segmented, SelectField, TextField } from '../kit/kit';
import { devices, useTopics } from '../state/live';
import { panel } from '../state/panel';
import { energyOn, session, system } from '../state/system';
import { dayOf, homeZone } from '../calendar/time';
import { dateTime, formatPrefs, time } from '../text/format';
import { t } from '../text/t';
import { billingLine, billingStep, fromSearch, holdsNow, periodLine, queryOf, step, type Compare, type Period, type Stepped } from '../energy/periods';
import { EnergyOff } from '../energy/off';
import { OVERVIEW, TABS, routeOf, tabOf, type EnergyContext, type EnergyTab, type EnergyView } from '../energy/slots';
import { isoDay } from './energyParts';
import '../styles/pages.css';
import '../energy/energy.css';

const HOUR = 3600_000;
/** After the hour begins, a little time for the core's batch of the minute. */
const LATE = 5_000;
/** A read again that the hour or the page shown again asks for within this of the last read is passed over. */
const SOON = 5_000;
/** A read with no answer after this has ended: the next may start, and its late answer is dropped. */
const STUCK = 30_000;

/** The start of the local hour holding `at` in the home's zone: in a zone of half or quarter hours, not the UTC hour. */
function hourStart(at: number): number {
  const p = new Intl.DateTimeFormat('en', { timeZone: homeZone(), minute: 'numeric', second: 'numeric' }).formatToParts(at);
  const n = (k: string) => Number(p.find((x) => x.type === k)?.value ?? 0);
  return at - ((n('minute') * 60 + n('second')) * 1000 + (at % 1000));
}

/** Where the comparison chosen is kept on this device, for the person signed in. */
const compareKey = () => `homesm.energy.compare.${session.peek()?.person.id ?? ''}`;

/** What the period is compared with, as the person last chose it on this device; kept where storage allows, for this page alone where not. */
function useCompare(): [Compare | null, (c: Compare | null) => void] {
  const [chosen, setChosen] = useState<Compare | null>(() => {
    try {
      const v = localStorage.getItem(compareKey());
      return v === 'previous' || v === 'last_year' ? v : null;
    } catch {
      return null;
    }
  });
  const choose = (c: Compare | null) => {
    setChosen(c);
    try {
      if (c) localStorage.setItem(compareKey(), c);
      else localStorage.removeItem(compareKey());
    } catch {
      /* storage may be off: the choice lasts while the page is open */
    }
  };
  return [chosen, choose];
}

/** The answer for a period, read when the period changes and again on request, kept on screen while it is read again. */
function useEnergy(query: ReturnType<typeof queryOf>, current: boolean) {
  const key = JSON.stringify(query);
  const [shown, setShown] = useState<{ key: string; use: EnergyUse; at: number } | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [again, setAgain] = useState(0);
  /** When the last read was asked for, and whether one is on its way. */
  const sent = useRef(0);
  const busy = useRef(false);
  const holds = useRef(current);
  holds.current = current;
  useEffect(() => {
    if (!query) return;
    let live = true;
    sent.current = Date.now();
    busy.current = true;
    api.energy(query).then(
      (use) => {
        if (!live) return;
        busy.current = false;
        setShown({ key, use, at: Date.now() });
        setFailed(null);
      },
      () => {
        if (!live) return;
        busy.current = false;
        setFailed(key);
      },
    );
    return () => {
      live = false;
    };
  }, [key, again]);
  // The hour's and the page's own reads again: one at a time, so that a page woken after its hour, whose timer
  // and `visibilitychange` come together, reads once; a read with no answer for STUCK has ended (its effect's
  // clean-up drops its late answer).
  const later = () => {
    if ((busy.current && Date.now() - sent.current < STUCK) || Date.now() - sent.current < SOON) return;
    sent.current = Date.now();
    setAgain((n) => n + 1);
  };
  // While the period holds now: again as the home's next local hour begins,
  useEffect(() => {
    if (!query || !current) return;
    const timer = setTimeout(later, hourStart(Date.now()) + HOUR - Date.now() + LATE);
    return () => clearTimeout(timer);
  }, [key, again, current]);
  // and when the page is shown again after an hour began since the last read.
  useEffect(() => {
    const shownAgain = () => {
      if (document.visibilityState === 'visible' && holds.current && hourStart(Date.now()) > hourStart(sent.current)) later();
    };
    document.addEventListener('visibilitychange', shownAgain);
    return () => document.removeEventListener('visibilitychange', shownAgain);
  }, []);
  const mine = shown?.key === key ? shown : null;
  return { use: mine?.use ?? null, at: mine?.at ?? null, failed: failed === key, reload: () => setAgain((n) => n + 1) };
}

/**
 * The tabs as a tablist: arrow keys move and select, Home and End go to the first and the last, one tab in the Tab order. Wider
 * than the page, as on a phone, it scrolls (energy.css, `.energy-tabs`), fading at its edges, and the tab shown is scrolled into
 * view, clear of the fade.
 */
function Tabs({ tabs, on, ids, onPick }: { tabs: EnergyTab[]; on: string; ids: (id: string) => { tab: string; panel: string }; onPick: (id: string) => void }) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  useEffect(() => refs.current[tabs.findIndex((x) => x.id === on)]?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' }), [on, tabs.length]);
  const key = (e: KeyboardEvent, i: number) => {
    const n = tabs.length;
    const to = e.key === 'ArrowRight' ? (i + 1) % n : e.key === 'ArrowLeft' ? (i - 1 + n) % n : e.key === 'Home' ? 0 : e.key === 'End' ? n - 1 : -1;
    if (to < 0) return;
    e.preventDefault();
    onPick(tabs[to]!.id);
    refs.current[to]?.focus();
  };
  return (
    <div class="tabs energy-tabs" role="tablist" aria-label={t('energy.title')}>
      {tabs.map((x, i) => (
        <button
          type="button"
          role="tab"
          class="tab"
          key={x.id}
          id={ids(x.id).tab}
          ref={(el) => void (refs.current[i] = el)}
          aria-selected={x.id === on}
          aria-controls={ids(x.id).panel}
          tabIndex={x.id === on ? 0 : -1}
          onClick={() => onPick(x.id)}
          onKeyDown={(e) => key(e, i)}
        >
          <Icon name={x.icon} size={16} />
          {t(x.label)}
        </button>
      ))}
    </div>
  );
}

/** The page; `wall`, a wall panel's own (shell/Panel.tsx). A route gives it `params`, which it does not read: the tab is the path's. */
export function EnergyPage(props: { wall?: boolean; params?: unknown }) {
  // With energy off, one card in place of the tabs: nothing is read, no topic held.
  if (!energyOn.value)
    return (
      <div class="page">
        <PageHead title={t('energy.title')} />
        <EnergyOff />
      </div>
    );
  return <Tabbed {...props} />;
}

/** The page while energy is on: the period, the tabs and the tab shown. */
function Tabbed({ wall = false }: { wall?: boolean; params?: unknown }) {
  useTopics('devices', 'places');
  const [path, go] = useLocation();
  const onPanel = !!panel.value;
  const tz = formatPrefs.value.timeZone;
  // An address that names a period (the weekly line's and the monthly letter's "Show me") opens the page on it, also while it is open.
  const search = useSearch();
  const named = fromSearch(search);
  const [chosen, setPeriod] = useState<Period>(named?.period ?? 'day');
  // The billing cycle for a home with tariffs (`GET /system`'s `energy`, which the shell reads), the month where it has none.
  const bills = !!system.value?.energy;
  const period: Period = chosen === 'billing' && !bills ? 'month' : chosen;
  /** A day in the period shown when it is one before now; null for the one holding now. */
  const [anchor, setAnchor] = useState<string | null>(named?.anchor ?? null);
  useEffect(() => {
    if (!named) return;
    setPeriod(named.period);
    setAnchor(named.anchor);
  }, [search]);
  const [from, setFrom] = useState(() => isoDay(Date.now() - 6 * 86400e3, tz));
  const [to, setTo] = useState(() => isoDay(Date.now(), tz));
  const [compare, setCompare] = useCompare();
  const query = queryOf(period, anchor, from, to, compare);
  const current =
    period === 'chosen' ? !!query && Date.parse(query.from!) <= Date.now() && Date.now() < Date.parse(query.to!) : period === 'billing' ? !anchor : holdsNow(period, anchor);
  const { use, at, failed, reload } = useEnergy(query, current);
  const bill = period === 'billing';
  /** The billing cycle holding now, from each Bill answer whose cycle holds now (the one asked with no anchor too): › comes back to it with no anchor. */
  const billNow = useRef<{ from: string; to: string } | null>(null);
  const holds = !!use && Date.parse(use.from) <= Date.now() && Date.now() < Date.parse(use.to);
  if (bill && use && (!anchor || holds)) billNow.current = { from: use.from, to: use.to };
  // A cycle asked by its day that holds now (› after the cycle known to hold now had ended) is then asked as the one holding now.
  useEffect(() => {
    if (bill && anchor && holds) setAnchor(null);
  }, [use]);
  const base = useId();
  const ids = (id: string) => ({ tab: `${base}-tab-${id}`, panel: `${base}-panel` });

  // The tabs listed: those that show for the last answer, this period's or, while it is read, the one before (what a tab
  // shows for is the home's, whatever the period); until the first is in, those that always show and the one the route
  // names; on a panel only those it lets through.
  const wanted = tabOf(path);
  const last = useRef<EnergyUse | null>(null);
  if (use) last.current = use;
  const known = last.current;
  const tabs = TABS.filter((x) => (!onPanel || x.panel) && (!x.shows || (known ? x.shows(known) : x.id === wanted)));
  const on = tabs.some((x) => x.id === wanted) ? wanted : OVERVIEW;
  // A route of a tab that is not listed: the Overview's, once the answer says so.
  useEffect(() => {
    if (wanted !== on && use && path.startsWith('/energy')) go(routeOf(OVERVIEW), { replace: true });
  }, [wanted, on, !!use]);
  const pick = (id: string) => {
    // The shell keeps the focus on the tab for this move (app.tsx).
    if (id === tabOf(path)) return;
    tabMove.now = !onPanel;
    go(routeOf(id));
  };
  const tab = tabs.find((x) => x.id === on)!;

  const periods: { value: Period; label: string }[] = [
    { value: 'day', label: t('energy.today') },
    { value: 'week', label: t('energy.week') },
    { value: 'month', label: t('energy.month') },
    { value: 'year', label: t('energy.year') },
    ...(bills ? [{ value: 'billing' as const, label: t('energy.billing') }] : []),
    { value: 'chosen', label: t('energy.chosen') },
  ];
  // Today, This week, This month and This year are marked while the page shows them: on one before now none is, the line beside ‹
  // and › says which it is, and a press on one goes to the period holding now. Bill and Chosen period name any of theirs.
  const marked = period === 'billing' || period === 'chosen' || current ? period : null;
  const choose = (p: Period) => {
    setPeriod(p);
    setAnchor(null);
  };
  // ‹ and ›: by the calendar, or a billing cycle by the dates of its answer, once it is in; while it is read, they keep their
  // place in the Tab order and the focus, marked aria-disabled, and a press is passed over.
  const waiting = bill && !use;
  const move = (by: -1 | 1) => {
    if (!waiting) setAnchor(bill ? billingStep(use!, by, billNow.current) : step(period as Stepped, anchor, by));
  };
  const ctx: EnergyContext | null = use && query ? { use, period, query, current, reload, wall } : null;
  // Said only once the devices have answered: never "Nothing counts energy yet" before.
  const none = !!devices.value && !devices.value.some(showsEnergy);
  return (
    <div class="page">
      <PageHead title={t('energy.title')} sub={t('energy.intro')} />
      <div class="stack">
        {!tab.now && (
          <div class="cluster">
            <Segmented value={marked} options={periods} onChange={choose} label={t('energy.period')} />
            {period !== 'chosen' && (
              <span class="cluster">
                <IconButton icon="left" label={t('energy.previous')} class="energy-step" aria-disabled={waiting || undefined} onClick={() => move(-1)} />
                <span class="energy-period-line" aria-live="polite">
                  {period === 'billing' ? (use ? billingLine(use.from, use.to) : '') : anchor ? periodLine(period, anchor) : ''}
                </span>
                {anchor && <IconButton icon="right" label={t('energy.next')} class="energy-step" aria-disabled={waiting || undefined} onClick={() => move(1)} />}
              </span>
            )}
            <SelectField
              label={t('energy.compare')}
              hideLabel
              value={compare ?? ''}
              onValue={(v) => setCompare(v === 'previous' || v === 'last_year' ? v : null)}
              options={[
                { value: '', label: t('energy.compare_none') },
                { value: 'previous', label: t('energy.compare_previous') },
                { value: 'last_year', label: t('energy.compare_last_year') },
              ]}
            />
          </div>
        )}
        {period === 'chosen' && !tab.now && (
          <div class="form-row">
            <TextField type="date" label={t('energy.from')} value={from} onValue={setFrom} max={to} />
            <TextField type="date" label={t('energy.to')} value={to} onValue={setTo} min={from} error={query ? null : t('energy.bad_period')} />
          </div>
        )}
        {tabs.length > 1 && <Tabs tabs={tabs} on={on} ids={ids} onPick={pick} />}
        <div class="stack" {...(tabs.length > 1 ? { role: 'tabpanel', id: ids(on).panel, 'aria-labelledby': ids(on).tab } : {})}>
          {tab.now ? (
            none ? (
              <Empty icon="meter" title={t('energy.none')}>
                {t('energy.none_text')}
              </Empty>
            ) : (
              <tab.component ctx={{ wall }} />
            )
          ) : (
            <PeriodTab ctx={ctx} failed={failed} at={at} query={!!query} none={none} reload={reload} view={tab.component} />
          )}
        </div>
      </div>
    </div>
  );
}

/** When figures kept on screen were read: the time, with the day when that was another day than today in the home. */
const asOf = (at: number) => (dayOf(at, homeZone()) === dayOf(Date.now(), homeZone()) ? time(at) : dateTime(at));

/** A tab of the period's figures: the answer, the place it holds while first read, its error, "As of" when a read again fails. */
function PeriodTab({ ctx, failed, at, query, none, reload, view: View }: { ctx: EnergyContext | null; failed: boolean; at: number | null; query: boolean; none: boolean; reload: () => void; view: EnergyView }) {
  return (
    <>
      {ctx && failed && (
        <p class="small muted" role="status">
          {t('energy.as_of', { time: asOf(at!) })} <Button size="sm" variant="quiet" onClick={reload}>{t('common.try_again')}</Button>
        </p>
      )}
      {!ctx ? (
        failed ? (
          <p class="muted" role="alert">
            {t('energy.failed')} <Button size="sm" variant="quiet" onClick={reload}>{t('common.try_again')}</Button>
          </p>
        ) : (
          query && <div class="energy-loading" aria-busy="true" />
        )
      ) : none ? (
        <Empty icon="meter" title={t('energy.none')}>
          {t('energy.none_text')}
        </Empty>
      ) : (
        <View ctx={ctx} />
      )}
    </>
  );
}
