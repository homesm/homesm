// The sheet "Who is home", opened from the pill on the home screen: the
// residents at home, asleep, away and not known, each with since when; the
// visitors; the person's own buttons; for a person who may configure the
// home, a holiday for the whole home. A person opens their page from here
// when the asker may see it. A chunk of its own, loaded with the first tap.
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { api } from '../api/client';
import type { Holiday, HouseholdPerson } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Button, SwitchRow, TextField } from '../kit/kit';
import { householdText } from '../home/People';
import { errorText } from '../state/errors';
import { household, me, mayOpen, setPresence } from '../state/presence';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { compare, dayAhead, sinceWhen } from '../text/format';
import { t } from '../text/t';
import { groupOf, PersonRow, sourceName, sourceState, stateText, useSettings, type Group } from './words';
import { loadZones } from './whereabouts';
import '../styles/people.css';

const MAX_HOLIDAY_DAYS = 90;
const today = () => new Date().toLocaleDateString('sv');

/** Starts a holiday for the whole home: a last day, an optional first day, and whether it ends when someone comes home. */
export function HolidayDialog({ onClose, holiday }: { onClose: () => void; holiday?: Holiday }) {
  const [from, setFrom] = useState(holiday?.from ?? '');
  const [until, setUntil] = useState(holiday?.until ?? '');
  const [back, setBack] = useState(holiday?.end_on_return ?? true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = from || today();
  const days = until ? (Date.parse(until) - Date.parse(start)) / 86400_000 + 1 : 0;
  const problem = !until ? null : until < start ? t('presence.holiday_backwards') : days > MAX_HOLIDAY_DAYS ? t('presence.holiday_too_long', { count: MAX_HOLIDAY_DAYS }) : until < today() ? t('presence.holiday_past') : null;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      household.value = await api.patchHousehold({ holiday: { ...(from ? { from } : {}), until, end_on_return: back } });
      toast({ tone: 'ok', text: t('presence.holiday_set', { day: dayAhead(until) }) });
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      size="sm"
      title={t('presence.holiday_title')}
      description={t('presence.holiday_intro')}
      onSubmit={() => until && !problem && void save()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!until || !!problem}>
            {t('presence.holiday_start')}
          </Button>
        </>
      }
    >
      <div class="form-row">
        <TextField label={`${t('presence.holiday_from')} (${t('common.optional')})`} type="date" value={from} onValue={setFrom} min={today()} />
        <TextField label={t('presence.holiday_until_label')} type="date" value={until} onValue={setUntil} min={start} required error={problem} />
      </div>
      <SwitchRow label={t('presence.holiday_end_on_return')} hint={t('presence.holiday_end_on_return_hint')} checked={back} onChange={setBack} />
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

const GROUPS: Group[] = ['home', 'asleep', 'away', 'unknown'];

/** The person's own buttons: I'm home, I'm away, Going to sleep, I'm up. */
export function OwnButtons({ id }: { id: string }) {
  const p = household.value?.people.find((x) => x.id === id);
  if (!p) return null;
  const g = groupOf(p.presence);
  const go = (change: { home?: boolean; asleep?: boolean }) => async () => {
    try {
      await setPresence(id, change);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const own = id === me.value?.id;
  return (
    <div class="cluster">
      {g !== 'home' && g !== 'asleep' && (
        <Button size="sm" variant="primary" icon="home" onClick={go({ home: true })}>
          {own ? t('presence.i_am_home') : t('presence.mark_home')}
        </Button>
      )}
      {g === 'home' && (
        <Button size="sm" icon="moon" onClick={go({ asleep: true })}>
          {own ? t('presence.going_to_sleep') : t('presence.mark_asleep')}
        </Button>
      )}
      {g === 'asleep' && (
        <Button size="sm" variant="primary" icon="sun" onClick={go({ asleep: false })}>
          {own ? t('presence.i_am_up') : t('presence.mark_awake')}
        </Button>
      )}
      {(g === 'home' || g === 'asleep') && (
        <Button size="sm" icon="logout" onClick={go({ home: false })}>
          {own ? t('presence.i_am_away') : t('presence.mark_away')}
        </Button>
      )}
    </div>
  );
}

export function WhoSheet({ onClose }: { onClose: () => void }) {
  const h = household.value;
  const [holiday, setHoliday] = useState(false);
  const mine = me.value;
  const visible = h?.people ?? [];
  // For the person and administrators, why someone is not known: their sources, as last heard.
  const unknown = visible.filter((p) => groupOf(p.presence) === 'unknown' && mayOpen(p.id)).map((p) => p.id);
  const settings = useSettings(unknown);
  // "At Work since 8:02" needs the zones' names.
  useEffect(() => void loadZones(), []);
  if (!h) return null;
  const residents = visible.filter((p) => p.role === 'resident').sort((a, b) => compare(a.name, b.name));
  const visitors = visible.filter((p) => p.role === 'visitor').sort((a, b) => compare(a.name, b.name));
  const hidden = Math.max(0, (h.residents_home ?? 0) - residents.filter((p) => p.presence?.state === 'home').length);
  const why = (p: HouseholdPerson) => {
    const s = settings.get(p.id);
    if (!s) return null;
    if (!s.sources.length) return t('presence.only_by_hand');
    const first = s.sources[0]!;
    return `${sourceName(first)} · ${sourceState(first).text}`;
  };
  const sub = (p: HouseholdPerson) => {
    const g = groupOf(p.presence);
    if (g === 'unknown') return [stateText(p.presence), why(p)].filter(Boolean).join(' · ');
    const at = g === 'asleep' ? p.presence?.asleep_since : p.presence?.since;
    return at ? t('presence.since', { when: sinceWhen(at) }) : stateText(p.presence);
  };
  const configure = may('configure') && !!h.occupancy;
  return (
    <Dialog open onClose={onClose} title={t('presence.who_home')} description={householdText()}>
      {GROUPS.map((g) => {
        const list = residents.filter((p) => groupOf(p.presence) === g);
        if (!list.length && !(g === 'home' && hidden)) return null;
        return (
          <section class="who-group" key={g}>
            <h3 class="control-title">{t(`presence.group_${g}`)}</h3>
            <div class="list">
              {list.map((p) => (
                <PersonRow key={p.id} p={p} sub={sub(p)} faded={g === 'away' || g === 'unknown'} />
              ))}
            </div>
            {g === 'home' && hidden > 0 && <p class="small muted">{t('presence.hidden_home', { count: hidden })}</p>}
          </section>
        );
      })}
      {visitors.length > 0 && (
        <section class="who-group">
          <h3 class="control-title">{t('presence.group_visitors')}</h3>
          <div class="list">
            {visitors.map((p) => (
              <PersonRow key={p.id} p={p} sub={stateText(p.presence)} faded={p.presence?.state !== 'home'} />
            ))}
          </div>
        </section>
      )}
      {mine && (
        <section class="who-group">
          <h3 class="control-title">{t('presence.you')}</h3>
          <OwnButtons id={mine.id} />
        </section>
      )}
      {configure && (
        <section class="who-group">
          <h3 class="control-title">{t('presence.holiday')}</h3>
          {h.holiday ? (
            <div class="cluster">
              <span>
                {t('presence.holiday_until', { day: dayAhead(h.holiday.until) })}
                {h.holiday.event?.title && <span class="muted"> · {t('presence.holiday_from_event', { title: h.holiday.event.title })}</span>}
              </span>
              <Button
                size="sm"
                onClick={async () => {
                  try {
                    household.value = await api.patchHousehold({ holiday: null });
                    toast({ tone: 'ok', text: t('presence.holiday_ended') });
                  } catch (e) {
                    toast({ tone: 'warn', text: errorText(e) });
                  }
                }}
              >
                {t('presence.holiday_end')}
              </Button>
            </div>
          ) : (
            <div>
              <Button size="sm" icon="clock" onClick={() => setHoliday(true)}>
                {t('presence.holiday_start_more')}
              </Button>
            </div>
          )}
          <SwitchRow
            label={t('presence.holiday_automatic')}
            hint={t('presence.holiday_automatic_hint')}
            checked={h.holiday_from_calendars === 'automatic'}
            onChange={async (on) => {
              try {
                household.value = await api.patchHousehold({ holiday_from_calendars: on ? 'automatic' : 'suggest' });
              } catch (e) {
                toast({ tone: 'warn', text: errorText(e) });
              }
            }}
          />
        </section>
      )}
      <p class="small">
        <Link href="/people" onClick={onClose}>
          {t('presence.all_people')}
        </Link>
      </p>
      {holiday && <HolidayDialog onClose={() => setHoliday(false)} />}
    </Dialog>
  );
}
