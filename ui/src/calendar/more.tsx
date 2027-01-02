// What the Calendar tab shows rarely or only when asked, loaded when first
// shown, so that the tab's own chunk carries what draws its views: adding a
// calendar (one kept in HomeSM, the home's or the person's own, or one
// linked from an account or a shared link, `calsync`'s conversation
// `link_calendar`, offered while `calsync` is stopped too), the More views
// row, when synced calendars were last read with "Sync now" and what one on
// screen needs (a new sign-in, too large, stale), the chip that says times
// are where the person is ("Times in Lisbon · Show home time"), the pages
// with no calendar at all or one no longer there, what stands in place of
// the typed field where a person may add to no calendar, what says that
// nothing is chosen to show, and a child's wish made an event
// (`/calendar/wish`, a notification's "Make it an event").
import { useEffect, useRef, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Empty, LinkButton, PageHead, Row, SelectField } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { cityOf } from '../home/cards/zones';
import { errorText } from '../state/errors';
import { modules, useTopics } from '../state/live';
import { may, session } from '../state/system';
import { toast } from '../state/toasts';
import { relative } from '../text/format';
import { t } from '../text/t';
import { type Calendar, isSynced } from './api';
import { edit } from './edit';
import type { Draft } from './CalendarTab';
import { addDays, instant, today, weekdayOf } from './time';
import { readCalendars, setView, useCalendars } from './store';
import { ownsIt } from './words';
import './sheet.css';
import './more.css';

const NewCalendar = lazyPart(() => import('../pages/Calendar').then((m) => m.CalendarDialog));
const SetupFlow = lazyPart(() => import('../pages/SetupFlow').then((m) => m.SetupFlow));
const Sheet = lazyPart(() => import('./Sheet').then((m) => m.EventSheet));

/** The set-up conversation that links a calendar, when `calsync` offers it (listed while it is stopped too) and the person may start it: Control of the home, and rights that hold at all hours. */
const linkFlow = () => (may('control') && !session.value?.rights.valid ? modules.value?.find((m) => m.id === 'calsync')?.setup_flows?.find((f) => f.id === 'link_calendar') : undefined);

/** Adding a calendar: one kept in HomeSM, the home's or one's own, or one linked from an account or a link. */
export function AddCalendar({ onClose }: { onClose: () => void }) {
  // The modules, for whether `calsync` offers linking.
  useTopics('modules');
  const [how, setHow] = useState<'kept' | 'link' | null>(null);
  const link = linkFlow();
  if (how === 'kept') return <NewCalendar onClose={onClose} />;
  if (how === 'link' && link) return <SetupFlow module="calsync" flow={link.id} title={link.title || t('cal.link')} onClose={onClose} next={{ label: t('cal.see_calendar'), run: () => void readCalendars(true) }} />;
  return (
    <Dialog open size="sm" title={t('cal.new')} onClose={onClose}>
      <div class="stack-sm">
        <Row icon="calendar" title={t('cal.add_kept')} sub={t('cal.add_kept_text')} onClick={() => setHow('kept')} />
        {link && <Row icon="link" title={t('cal.link')} sub={t('cal.link_text')} onClick={() => setHow('link')} />}
      </div>
    </Dialog>
  );
}

/** More views, opened from the bar: 3 or N days, a work week, week numbers on or off, print. */
export function MoreViews({ n, weekNumbers, onChange }: { n: number; weekNumbers?: boolean; onChange: (c: { name: 'days' | 'work_week' | 'kids'; n?: number }) => void }) {
  return (
    <div class="cal-more-views cluster" role="group" aria-label={t('cal.more_views')}>
      <Button size="sm" onClick={() => onChange({ name: 'kids' })}>
        {t('kids.view')}
      </Button>
      <Button size="sm" onClick={() => onChange({ name: 'days', n: 3 })}>
        {t('cal.view_n_days', { count: 3 })}
      </Button>
      <SelectField label={t('cal.n_days')} value={String(n)} onValue={(v) => onChange({ name: 'days', n: Number(v) })} options={Array.from({ length: 13 }, (_, i) => ({ value: String(i + 2), label: t('cal.view_n_days', { count: i + 2 }) }))} />
      <Button size="sm" onClick={() => onChange({ name: 'work_week' })}>
        {t('cal.view_work_week')}
      </Button>
      <Button size="sm" icon="hash" onClick={() => setView((v) => ({ ...v, settings: { ...v.settings, week_numbers: !v.settings?.week_numbers } }))}>
        {weekNumbers ? t('cal.week_numbers_off') : t('cal.week_numbers_on')}
      </Button>
      <Button size="sm" icon="page" onClick={() => print()}>
        {t('cal.print')}
      </Button>
    </div>
  );
}

/** A new event's draft from a child's wish ("Make it an event" in a notification): its words, icon and star, for the child, in the calendar the wish went to, on the next Saturday at 10:00 for two hours. */
export function wishDraft(): Draft {
  const q = new URLSearchParams(location.search);
  let day = addDays(today(), 1);
  while (weekdayOf(day) < 5) day = addDays(day, 1);
  const at = instant(day, 600);
  const who = q.get('for');
  const d: Draft = { calendar: q.get('calendar') ?? '', starts: new Date(at).toISOString(), ends: new Date(at + 2 * 3_600_000).toISOString(), all_day: false, title: q.get('wish') ?? '', icon: q.get('icon') ?? undefined, star: true, people: who ? [who] : undefined };
  return d;
}

/** What the calendars on screen need: a new sign-in (with the way to it for their owner), too large, stale. */
export function Trouble({ calendars }: { calendars: Calendar[] }) {
  return (
    <>
      {calendars.map((c) => (
        <span key={c.id} class="cal-trouble" role="status">
          <Icon name="warn" size={14} />
          {t(`cal.state_${c.state}` as 'cal.state_stale', { name: c.name, count: c.left_out ?? 0 })}
          {c.state === 'sign_in_again' && ownsIt(c) && (
            <LinkButton size="sm" href={`/device/${encodeURIComponent(c.id)}`}>
              {t('cal.sign_in_again')}
            </LinkButton>
          )}
        </span>
      ))}
    </>
  );
}

/** When the tab last asked for its synced calendars to be read more often. */
let watched = 0;

/** When the synced calendars shown were last read, "Sync now", and what any of them needs. */
export function Freshness({ shown }: { shown: Calendar[] }) {
  const synced = shown.filter(isSynced);
  const oldest = synced.map((c) => c.synced_at).filter((x): x is string => !!x).sort()[0];
  const trouble = shown.filter((c) => c.state && c.state !== 'ok');
  const line = useRef<HTMLDivElement>(null);
  const ids = synced.map((c) => c.id).slice(0, 20);
  // While the person touches the tab, these are read every 2 minutes for 5 (asked for at most once a minute, never by an untouched screen).
  useEffect(() => {
    const tab = line.current?.closest('.cal-page');
    const f = () => {
      if (Date.now() - watched < 60_000) return;
      watched = Date.now();
      void edit.watch(ids).catch(() => undefined);
    };
    tab?.addEventListener('pointerdown', f);
    tab?.addEventListener('keydown', f);
    return () => {
      tab?.removeEventListener('pointerdown', f);
      tab?.removeEventListener('keydown', f);
    };
  }, [ids.join()]);
  return (
    <div class="cal-fresh small" ref={line}>
      {oldest && <span class="muted">{t('cal.updated', { when: relative(oldest) })}</span>}
      <Button
        size="sm"
        variant="ghost"
        icon="refresh"
        onClick={() => {
          for (const c of synced) void edit.sync(c.id).catch((e) => toast({ tone: 'warn', text: errorText(e) }));
          toast({ tone: 'info', text: t('cal.syncing') });
        }}
      >
        {t('cal.sync_now')}
      </Button>
      {trouble.length > 0 && <Trouble calendars={trouble} />}
    </div>
  );
}

/** Away, with "show times where I am": the zone the times are in, and the other to switch to. */
export function Away({ zone, home, onHome }: { zone: string; home: boolean; onHome: (home: boolean) => void }) {
  const city = cityOf(zone);
  return (
    <p class="cal-away">
      <Icon name="globe" size={14} />
      {home ? t('cal.times_home') : t('cal.times_in', { city })} ·
      <button type="button" class="link-btn" onClick={() => onHome(!home)}>
        {home ? t('cal.show_here', { city }) : t('cal.show_home')}
      </button>
    </p>
  );
}

/** "Make it an event" from a child's wish (`/calendar/wish?wish=…`, a notification's button): the new event's sheet, filled in; then the tab. */
function WishSheet() {
  const { all } = useCalendars();
  const [, go] = useLocation();
  const [d] = useState(wishDraft);
  return (
    <div class="page">
      <PageHead title={t('nav.calendar')} back="/calendar" />
      {all && <Sheet draft={d} all={all} onClose={() => go('/calendar')} />}
    </div>
  );
}

/** One calendar's page for a calendar the person does not see (removed, or no longer shared). */
export function Gone() {
  if (location.pathname.endsWith('/calendar/wish')) return <WishSheet />;
  return (
    <div class="page">
      <PageHead title={t('nav.calendar')} back="/calendar" />
      <Empty icon="search" title={t('cal.gone')} action={<LinkButton href="/calendar">{t('nav.calendar')}</LinkButton>} />
    </div>
  );
}

/** In the calendar while everything is switched off: that nothing is chosen, and where it can be changed everything again. */
export function NothingChosen({ onAll }: { onAll?: () => void }) {
  return (
    <p class="cal-none" role="status">
      {t('cal.none_chosen')}
      {onAll && (
        <Button size="sm" onClick={onAll}>
          {t('cal.show_everything')}
        </Button>
      )}
    </p>
  );
}

/** In place of the typed field for a person who may add to no calendar shown: why, and on the tab a calendar of their own. */
export function NoneWritable({ onNew }: { onNew?: () => void }) {
  return (
    <p class="muted small">
      {t('cal.none_writable')} {t('cal.none_writable_why')}
      {onNew && (
        <>
          {' '}
          <Button size="sm" variant="quiet" onClick={onNew}>
            {t('cal.new')}
          </Button>
        </>
      )}
    </p>
  );
}

/** The tab when the person sees no calendar at all: what it is for, and adding the first (`adding`, kept by the tab, so that the dialog stays when the first calendar comes). */
export function NoCalendars({ adding, setAdding }: { adding: boolean; setAdding: (on: boolean) => void }) {
  return (
    <div class="page">
      <PageHead title={t('nav.calendar')} />
      <Empty
        icon="calendar"
        title={t('cal.none')}
        action={
          <Button variant="primary" icon="plus" onClick={() => setAdding(true)}>
            {t('cal.new')}
          </Button>
        }
      >
        {t('cal.none_text')}
      </Empty>
      {adding && <AddCalendar onClose={() => setAdding(false)} />}
    </div>
  );
}
