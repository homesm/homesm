// Settings › Quiet hours, for administrators (docs/contracts/api.md, "Quiet
// hours"): when what the home's rules do happens more quietly, in which
// rooms, and how: lights dimmer and warmer, speakers softer, notifications
// without a sound, and whether to turn down what is on when they begin. A
// person's own commands are never changed, and neither are rules that answer
// safety; the card says so. Loaded when the section is shown.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { QuietHours, QuietHoursSettings } from '../../api/types';
import { Button, Card, Segmented, Slider, Spinner, SwitchRow, TextField } from '../../kit/kit';
import { places, useTopics } from '../../state/live';
import { errorText } from '../../state/errors';
import { toast } from '../../state/toasts';
import { compare, percent, time, weekday } from '../../text/format';
import { t } from '../../text/t';
import { DAYS, type Day } from '../week';

/** Places quiet hours may name at most, as the core allows. */
const MAX_PLACES = 50;

/** What the card edits: the settings, every field filled in. */
type Edit = Required<QuietHoursSettings>;

function editOf(q: QuietHours): Edit {
  return {
    on: q.on,
    from: q.from,
    until: q.until,
    days: q.days ?? [],
    places: q.places ?? [],
    light_level: q.light_level ?? 20,
    warm_light: q.warm_light ?? true,
    volume: q.volume ?? 20,
    silent_notifications: q.silent_notifications ?? true,
    dim_at_start: q.dim_at_start ?? false,
  };
}

/** Whether they are on now and until when, or when they begin next. */
function stateText(q: QuietHours): string {
  if (!q.on) return t('quiet.state_off');
  if (!q.next_change) return t(q.in_effect ? 'quiet.state_now' : 'quiet.state_later');
  const at = time(q.next_change);
  return q.in_effect ? t('quiet.state_now_until', { time: at }) : t('quiet.state_next', { time: at });
}

export function QuietHoursSection() {
  useTopics('places');
  const [saved, setSaved] = useState<QuietHours | null>(null);
  const [e, setE] = useState<Edit | null>(null);
  const [rooms, setRooms] = useState<'home' | 'rooms'>('home');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const take = (q: QuietHours) => {
    setSaved(q);
    setE(editOf(q));
    setRooms((q.places ?? []).length ? 'rooms' : 'home');
  };
  useEffect(() => {
    api.quietHours().then(take, (x) => setError(errorText(x)));
  }, []);
  if (!e || !saved)
    return (
      <Card title={t('settings.quiet')}>
        {error ? <p class="field-error">{error}</p> : <Spinner />}
      </Card>
    );
  const set = (x: Partial<Edit>) => setE({ ...e, ...x });
  const choosable = (places.value ?? []).filter((p) => p.type !== 'home').sort((a, b) => compare(a.name, b.name));
  const flipDay = (d: Day) => set({ days: e.days.includes(d) ? e.days.filter((x) => x !== d) : DAYS.filter((x) => x === d || e.days.includes(x)) });
  const flipPlace = (id: string) => set({ places: e.places.includes(id) ? e.places.filter((x) => x !== id) : [...e.places, id].slice(0, MAX_PLACES) });
  const body: Edit = { ...e, places: rooms === 'home' ? [] : e.places };
  const sameTime = e.from === e.until;
  const noRooms = rooms === 'rooms' && !e.places.length;
  const changed = JSON.stringify(body) !== JSON.stringify(editOf(saved));
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      take(await api.setQuietHours(body));
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (x) {
      setError(errorText(x));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('settings.quiet')}>
      <p class="muted small">{t('quiet.intro')}</p>
      <SwitchRow label={t('quiet.on')} hint={stateText(saved)} checked={e.on} onChange={(on) => set({ on })} />
      <form
        class="form"
        onSubmit={(x) => {
          x.preventDefault();
          if (!sameTime && !noRooms) void save();
        }}
      >
        <fieldset class="stack-sm" disabled={!e.on}>
          <legend>{t('quiet.when')}</legend>
          <div class="form-row">
            <TextField label={t('quiet.from')} type="time" value={e.from} onValue={(from) => set({ from })} required />
            <TextField
              label={t('quiet.until')}
              type="time"
              value={e.until}
              onValue={(until) => set({ until })}
              required
              hint={!sameTime && e.until < e.from ? t('quiet.next_morning') : undefined}
              error={sameTime ? t('quiet.same_time') : null}
            />
          </div>
          <div class="chips" role="group" aria-label={t('quiet.days')}>
            {DAYS.map((d, i) => (
              <button type="button" class="chip" aria-pressed={e.days.includes(d)} key={d} onClick={() => flipDay(d)}>
                {weekday(i)}
              </button>
            ))}
          </div>
          <p class="muted small">{e.days.length ? t('quiet.days_some') : t('quiet.days_every')}</p>
        </fieldset>
        <fieldset class="stack-sm" disabled={!e.on}>
          <legend>{t('quiet.where')}</legend>
          <Segmented
            label={t('quiet.where')}
            value={rooms}
            onChange={setRooms}
            options={[
              { value: 'home', label: t('quiet.whole_home') },
              { value: 'rooms', label: t('quiet.chosen_rooms') },
            ]}
          />
          {rooms === 'rooms' && (
            <>
              <div class="chips" role="group" aria-label={t('quiet.chosen_rooms')}>
                {choosable.map((p) => (
                  <button type="button" class="chip" aria-pressed={e.places.includes(p.id)} key={p.id} onClick={() => flipPlace(p.id)}>
                    {p.name}
                  </button>
                ))}
              </div>
              <p class={noRooms ? 'field-error' : 'muted small'}>{noRooms ? t('quiet.no_rooms') : t('quiet.rooms_hint')}</p>
            </>
          )}
        </fieldset>
        <fieldset class="stack-sm" disabled={!e.on}>
          <legend>{t('quiet.how')}</legend>
          <Slider label={t('quiet.light_level')} value={e.light_level} min={1} max={100} format={(v) => percent(v)} onCommit={(light_level) => set({ light_level })} />
          <SwitchRow label={t('quiet.warm_light')} hint={t('quiet.warm_light_hint')} checked={e.warm_light} onChange={(warm_light) => set({ warm_light })} />
          <Slider label={t('quiet.volume')} value={e.volume} min={0} max={100} format={(v) => percent(v)} onCommit={(volume) => set({ volume })} />
          <SwitchRow label={t('quiet.silent')} hint={t('quiet.silent_hint')} checked={e.silent_notifications} onChange={(silent_notifications) => set({ silent_notifications })} />
          <SwitchRow label={t('quiet.dim_at_start')} hint={t('quiet.dim_at_start_hint')} checked={e.dim_at_start} onChange={(dim_at_start) => set({ dim_at_start })} />
        </fieldset>
        <p class="muted small">{t('quiet.never')}</p>
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <div class="form-actions">
          <Button type="submit" variant="primary" busy={busy} disabled={!changed || sameTime || noRooms}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </Card>
  );
}
