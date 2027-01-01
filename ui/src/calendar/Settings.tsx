// Settings › Calendar, loaded when shown: the person's own (week
// numbers, the view each size of screen opens with, working hours
// shaded, a new event's length, reminder and calendar, where reminders come
// from, cancelled and declined events, a second time zone found by its city,
// and "When I am away, show times where I am"), kept with their
// view on the hub; their wake-up alarm (`pages/alarm.tsx`, loaded when
// shown); the holidays of the home and the person's own (Holidays.tsx);
// what others see of
// a newly made personal calendar, for those who may configure the home; and
// each calendar's own settings, each for whoever may set it: its colour,
// who sees it at which level and who may change it (its owner), shown or
// edited and how often it is read (a synced one's owner), whether its events
// are its owner's days off or vacation, and trusted (administrators).
import { useEffect, useState } from 'preact/hooks';
import { Dialog } from '../kit/dialog';
import { Card, LinkButton, Row, SelectField, SwitchRow, TextField } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { errorText } from '../state/errors';
import { COLOURS } from '../state/presence';
import { demo, isAdmin, may, people, session } from '../state/system';
import { toast } from '../state/toasts';
import { bytes, duration, relative } from '../text/format';
import { t } from '../text/t';
import { type Calendar, type CalendarChange, type HomeSettings, type Level, type ViewSettings, isLayer, isSynced } from './api';
import { edit } from './edit';
import { HolidayCards } from './Holidays';
import { ownerName, ownsIt, providerOf } from './words';
import { readCalendars, setView, useCalendars } from './store';
import { remindText } from './remind';
import { ZonePicker } from './tz';
import './items.css';

const LEVELS: Level[] = ['full', 'titles', 'busy', 'hidden'];
/** The viewer's own wake-up alarm, loaded when Settings › Calendar is shown. */
const WakeAlarm = lazyPart(() => import('../pages/alarm').then((m) => m.WakeAlarm));
const VIEWS = ['upcoming', 'day', 'week', 'month'] as const;
const LENGTHS = [15, 30, 45, 60, 90, 120, 180];
const REMINDERS = [0, 5, 10, 15, 30, 60, 1440];
/** The largest file the hub brings in: its request is at most 1 MiB, the API's limit for a body. */
const MAX_FILE = 1024 * 1024;
/** Before an event of whole days, which starts at midnight: the evening before at 18:00, 19:00 or 20:00, two days and a week before at 19:00; only times of the day, never midnight. */
const REMINDERS_DAY = [360, 300, 240, 1740, 8940];

/** Saves one of the person's settings at once (on the hub, with their view). */
const put = (x: Partial<ViewSettings>) => setView((v) => ({ ...v, settings: { ...v.settings, ...x } }));
const drop = (k: keyof ViewSettings) =>
  setView((v) => {
    const s = { ...v.settings };
    delete s[k];
    return { ...v, settings: s };
  });

/** One calendar's settings, each shown to whoever may set it; the core checks again. */
export function CalendarDialog({ calendar: c0, onClose }: { calendar: Calendar; onClose: () => void }) {
  const [c, setC] = useState(c0);
  // As the home has it: a change from elsewhere (an undo, another device) shows here too.
  const live = useCalendars().all?.find((x) => x.id === c0.id);
  useEffect(() => {
    if (live) setC(live);
  }, [live]);
  const mine = ownsIt(c);
  const synced = isSynced(c);
  const personal = !!c.owner && c.owner !== 'home';
  const patch = async (b: CalendarChange) => {
    try {
      setC(await edit.change(c.id, b));
      void readCalendars(true);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const others = c.levels?.others ?? (personal ? 'busy' : 'full');
  const folks = (people.value ?? []).filter((p) => p.id !== c.owner);
  return (
    <Dialog open title={c.name} description={`${providerOf(c)} · ${ownerName(c)}`} onClose={onClose}>
      <div class="stack-sm">
        {c.synced_at && <p class="small muted">{t('cal.updated', { when: relative(c.synced_at) })}</p>}
        {mine && <SelectField label={t('cal.colour')} value={c.colour ?? ''} onValue={(v) => void patch({ colour: v as NonNullable<CalendarChange['colour']> })} options={COLOURS.map((x) => ({ value: x, label: t(`colour.${x}`) }))} />}
        {mine && !synced && <TextField type="number" label={t('cal.soon')} hint={t('cal.soon_hint')} value={String(c.soon)} min={0} max={1440} onValue={(v) => void patch({ soon: Math.min(1440, Math.max(0, Number(v) || 0)) })} />}
        {mine && (
          <fieldset class="stack-sm">
            <legend>{t('cal.who_sees')}</legend>
            <SelectField label={t('cal.others_see')} value={others} onValue={(v) => void patch({ levels: { ...c.levels, others: v as Level } })} options={LEVELS.map((l) => ({ value: l, label: t(`cal.level_${l}`) }))} />
            {folks.map((p) => (
              <SelectField
                key={p.id}
                label={p.name}
                value={c.levels?.people?.[p.id] ?? ''}
                onValue={(v) => {
                  const people2 = { ...c.levels?.people };
                  if (v) people2[p.id] = v as Level;
                  else delete people2[p.id];
                  void patch({ levels: { others, ...c.levels, people: people2 } });
                }}
                options={[{ value: '', label: t('cal.as_others') }, ...LEVELS.map((l) => ({ value: l, label: t(`cal.level_${l}`) }))]}
              />
            ))}
          </fieldset>
        )}
        {mine && personal && (
          <fieldset class="stack-sm">
            <legend>{t('cal.may_edit')}</legend>
            {/* Only a person with a sign-in can add or change an event. */}
            {folks
              .filter((p) => !!p.user)
              .map((p) => {
                const on = !!c.grants?.edit?.people?.includes(p.id);
                return <SwitchRow key={p.id} label={p.name} checked={on} onChange={(v) => void patch({ grants: { edit: { ...c.grants?.edit, people: v ? [...(c.grants?.edit?.people ?? []), p.id] : (c.grants?.edit?.people ?? []).filter((x) => x !== p.id) } } })} />;
              })}
          </fieldset>
        )}
        {mine && synced && c.account?.write === 'password' && <SwitchRow label={t('cal.edit_there')} hint={t('cal.edit_there_hint')} checked={!!c.edit} onChange={(v) => void patch({ edit: v })} />}
        {mine && synced && c.source !== 'link' && (
          <SelectField label={t('cal.every')} value={String(c.every ?? 15)} onValue={(v) => void patch({ every: Number(v) })} options={[5, 10, 15, 30, 60].map((m) => ({ value: String(m), label: t('cal.every_n', { count: m }) }))} />
        )}
        {mine && synced && c.source === 'link' && (
          <SelectField label={t('cal.every')} value={String(c.every ?? 15)} onValue={(v) => void patch({ every: Number(v) })} options={[15, 30, 60].map((m) => ({ value: String(m), label: t('cal.every_n', { count: m }) }))} />
        )}
        {mine && personal && <SelectField label={t('cal.mark')} hint={t('cal.mark_hint')} value={c.mark ?? 'none'} onValue={(v) => void patch({ mark: v as NonNullable<CalendarChange['mark']> })} options={(['none', 'days_off', 'vacation'] as const).map((m) => ({ value: m, label: t(`cal.mark_${m}`) }))} />}
        {mine && personal && (
          <>
            <SwitchRow label={t('cal.ai')} hint={t('cal.ai_hint')} checked={!!c.ai} onChange={(v) => void patch({ ai: v })} />
            <SwitchRow label={t('cal.speakers')} hint={t('cal.speakers_hint')} checked={!!c.speakers} onChange={(v) => void patch({ speakers: v })} />
            {!synced && <SwitchRow label={t('cal.package')} hint={t('cal.package_hint')} checked={!!c.package} onChange={(v) => void patch({ package: v })} />}
          </>
        )}
        {isAdmin.value && c.source === 'homesm' && <SwitchRow label={t('cal.trusted')} hint={t('cal.trusted_hint')} checked={!!c.trusted} onChange={(v) => void patch({ trusted: v })} />}
        {!mine && (personal || !isAdmin.value) && <p class="muted small">{t('cal.not_yours')}</p>}
        {c.source === 'homesm' && (
          <div class="cluster">
            {/* The hub writes the file: in a demo told in another language it would be in English. */}
            {!demo.value?.translated() && (
              <a class="btn btn-secondary btn-sm" href={`/api/v1/calendars/${encodeURIComponent(c.id)}/calendar.ics`} download>
                {t('cal.write_out')}
              </a>
            )}
            {c.writable && (
              <label class="btn btn-secondary btn-sm">
                {t('cal.bring_in')}
                <input
                  type="file"
                  accept=".ics,text/calendar"
                  hidden
                  onChange={async (e) => {
                    const file = (e.currentTarget as HTMLInputElement).files?.[0];
                    if (!file) return;
                    if (file.size > MAX_FILE) return toast({ tone: 'warn', text: t('listout.too_big', { size: bytes(MAX_FILE) }) });
                    try {
                      const r = await edit.bringIn(c.id, await file.text(), false);
                      toast({ tone: 'ok', text: t('cal.brought_in', { count: r.added }) + (r.left_out ? ` ${t('cal.left_out', { count: r.left_out })}` : '') });
                    } catch (err) {
                      toast({ tone: 'warn', text: errorText(err) });
                    }
                  }}
                />
              </label>
            )}
          </div>
        )}
      </div>
    </Dialog>
  );
}

/** Settings › Calendar. */
export function CalendarSection() {
  const { all, view } = useCalendars();
  const [home, setHome] = useState<HomeSettings | null>(null);
  const [open, setOpen] = useState<Calendar | null>(null);
  const configure = may('configure');
  useEffect(() => {
    if (configure) void edit.homeSettings().then(setHome, () => setHome(null));
  }, []);
  const s = view?.settings ?? {};
  const can = (all ?? []).filter((c) => c.writable && !isLayer(c.id));
  const wh = s.working_hours;
  return (
    <>
      <Card title={t('cal.mine')}>
        <SwitchRow label={t('cal.week_numbers')} checked={!!s.week_numbers} onChange={(v) => put({ week_numbers: v })} />
        <SwitchRow label={t('kids.start')} hint={t('kids.start_hint')} checked={!!s.kids} onChange={(v) => put({ kids: v })} />
        <SelectField label={t('kids.times')} value={s.kids_times ?? (s.kids ? 'words' : 'clock')} onValue={(v) => put({ kids_times: v as 'clock' | 'words' })} options={[{ value: 'clock', label: t('kids.times_clock') }, { value: 'words', label: t('kids.times_words') }]} />
        {(['phone', 'tablet', 'desktop'] as const).map((k) => (
          <SelectField
            key={k}
            label={t(`cal.default_${k}`)}
            value={s.default_view?.[k] ?? ''}
            onValue={(v) => put({ default_view: { ...s.default_view, [k]: v || undefined } })}
            options={[{ value: '', label: t('cal.default_last') }, ...VIEWS.map((v) => ({ value: v, label: t(`cal.view_${v}`) }))]}
          />
        ))}
        <SwitchRow label={t('cal.working')} hint={t('cal.working_hint')} checked={!!wh} onChange={(v) => (v ? put({ working_hours: { from: '08:00', to: '17:00', days: ['mon', 'tue', 'wed', 'thu', 'fri'] } }) : drop('working_hours'))} />
        {wh && (
          <div class="form-row">
            <TextField type="time" label={t('cal.working_from')} value={wh.from} onValue={(v) => v && put({ working_hours: { ...wh, from: v } })} />
            <TextField type="time" label={t('cal.working_to')} value={wh.to} onValue={(v) => v && put({ working_hours: { ...wh, to: v } })} />
          </div>
        )}
        <SelectField label={t('cal.length')} value={String(s.event_minutes ?? 60)} onValue={(v) => put({ event_minutes: Number(v) })} options={LENGTHS.map((m) => ({ value: String(m), label: duration(m * 60) }))} />
        <SelectField
          label={t('cal.default_reminder')}
          value={s.reminder === undefined ? '' : String(s.reminder)}
          onValue={(v) => (v ? put({ reminder: Number(v) }) : drop('reminder'))}
          options={[{ value: '', label: t('cal.remind_none') }, ...REMINDERS.map((m) => ({ value: String(m), label: remindText(m) }))]}
        />
        <SelectField
          label={t('cal.default_reminder_all_day')}
          value={s.all_day_reminder === undefined ? '' : String(s.all_day_reminder)}
          onValue={(v) => (v ? put({ all_day_reminder: Number(v) }) : drop('all_day_reminder'))}
          options={[{ value: '', label: t('cal.remind_none') }, ...[...new Set([...REMINDERS_DAY, ...(s.all_day_reminder ? [s.all_day_reminder] : [])])].map((m) => ({ value: String(m), label: remindText(m, true) }))]}
        />
        <SelectField label={t('cal.default_calendar')} value={s.calendar ?? ''} onValue={(v) => (v ? put({ calendar: v }) : drop('calendar'))} options={[{ value: '', label: t('cal.last_used') }, ...can.map((c) => ({ value: c.id, label: c.name }))]} />
        <SelectField label={t('cal.reminders_from')} hint={t('cal.reminders_from_hint')} value={s.reminders_from ?? 'homesm'} onValue={(v) => put({ reminders_from: v as 'homesm' | 'phone' })} options={[{ value: 'homesm', label: t('cal.from_homesm') }, { value: 'phone', label: t('cal.from_phone') }]} />
        {session.value && <Row icon="phone" title={t('calapps.title')} sub={t('calapps.card_text')} href={`/people/${encodeURIComponent(session.value.person.id)}/calendar-apps`} />}
        <SwitchRow label={t('cal.show_cancelled')} checked={!!s.show_cancelled} onChange={(v) => put({ show_cancelled: v })} />
        <SwitchRow label={t('cal.show_declined')} checked={!!s.show_declined} onChange={(v) => put({ show_declined: v })} />
        <SwitchRow label={t('cal.times_where_i_am')} hint={t('cal.times_where_i_am_hint')} checked={!!s.times_where_i_am} onChange={(v) => put({ times_where_i_am: v })} />
        <ZonePicker label={t('cal.second_zone')} value={s.second_zone} at={Date.now()} unset={t('cal.second_zone_none')} onValue={(z) => (z ? put({ second_zone: z }) : drop('second_zone'))} />
      </Card>
      <WakeAlarm />
      <HolidayCards />
      {configure && home && (
        <Card title={t('cal.home_settings')}>
          <SelectField
            label={t('cal.personal_level')}
            hint={t('cal.personal_level_hint')}
            value={home.personal_level ?? 'busy'}
            onValue={async (v) => {
              try {
                setHome(await edit.setHomeSettings({ personal_level: v as Level }));
              } catch (e) {
                toast({ tone: 'warn', text: errorText(e) });
              }
            }}
            options={LEVELS.map((l) => ({ value: l, label: t(`cal.level_${l}`) }))}
          />
        </Card>
      )}
      <Card title={t('cal.calendars')}>
        {(all ?? []).map((c) => (
          <Row key={c.id} icon="calendar" title={c.name} sub={isLayer(c.id) ? t('cal.layer_sub') : `${providerOf(c)} · ${c.owner === session.value?.person.id ? t('cal.yours') : ownerName(c)}`} onClick={isLayer(c.id) ? undefined : () => setOpen(c)} />
        ))}
        {!(all ?? []).length && <p class="muted small">{t('cal.none_text')}</p>}
        <div>
          <LinkButton size="sm" icon="plus" href="/calendar">
            {t('cal.new')}
          </LinkButton>
        </div>
      </Card>
      {open && <CalendarDialog calendar={open} onClose={() => setOpen(null)} />}
    </>
  );
}
