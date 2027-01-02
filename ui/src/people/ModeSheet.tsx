// The sheet "The home's mode", opened from its badge on the home screen:
// the four modes to choose from, the one the home is in marked; why it is in
// it (what HomeSM went by, or who chose it and until when that holds); and,
// for a person who may configure the home, what changes it by itself. Holiday
// is the holiday: choosing it starts one, and choosing another mode on
// holiday ends it first. A chunk of its own, loaded with the first tap.
import { useState } from 'preact/hooks';
import { api } from '../api/client';
import type { HomeMode, HomeModeSettings } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { cx, SwitchRow } from '../kit/kit';
import { MODE_ICON } from '../home/Mode';
import { errorText } from '../state/errors';
import { household } from '../state/presence';
import { may, people } from '../state/system';
import { toast } from '../state/toasts';
import { dayAhead, sinceWhen } from '../text/format';
import { modeName } from '../text/names';
import { t } from '../text/t';
import { HolidayDialog } from './WhoSheet';
import '../styles/people.css';

const MODES: HomeMode[] = ['home', 'away', 'night', 'holiday'];
const DEFAULTS: HomeModeSettings = { away_when_empty: true, night_with_quiet_hours: true, night_when_asleep: true };

/** Why the home is in its mode: who chose it, or what HomeSM went by. */
function why(): string[] {
  const h = household.value;
  const st = h?.home_mode;
  if (!h || !st) return [];
  const when = sinceWhen(st.since);
  const out: string[] = [];
  if (st.by?.kind === 'manual') {
    const id = st.by.person;
    const name = h.people.find((p) => p.id === id)?.name ?? people.value?.find((p) => p.id === id)?.name ?? t('presence.someone');
    out.push(t('mode.chosen_by', { name, when }));
  } else if (st.by?.kind === 'rule') out.push(t('mode.set_by_rule', { when }));
  else if (st.mode === 'holiday' && h.holiday) out.push(t('mode.why_holiday', { day: dayAhead(h.holiday.until) }));
  else if (st.mode === 'away') out.push(t('mode.why_away'));
  else if (st.mode === 'night') out.push(t(h.occupancy === 'everyone_asleep' ? 'mode.why_asleep' : 'mode.why_quiet'));
  else out.push(t(h.residents_known ? 'mode.why_home' : 'mode.why_nobody_known'));
  if (st.by) out.push(st.automatic === st.mode ? t('mode.holds_same') : t('mode.holds', { mode: modeName(st.automatic) }));
  return out;
}

export function ModeSheet({ onClose }: { onClose: () => void }) {
  const h = household.value;
  const [holiday, setHoliday] = useState(false);
  const [busy, setBusy] = useState<HomeMode | null>(null);
  const st = h?.home_mode;
  if (!h || !st) return null;
  const control = may('control');
  const configure = may('configure');
  const onHoliday = st.mode === 'holiday' && !!h.holiday;
  const choose = async (m: HomeMode) => {
    if (m === st.mode) return;
    if (m === 'holiday') return setHoliday(true);
    if (onHoliday) {
      const day = dayAhead(h.holiday!.until);
      if (!(await confirm({ title: t('mode.end_holiday_title'), text: t('mode.end_holiday_text', { day, mode: modeName(m) }), yes: t('presence.holiday_end') }))) return;
    }
    setBusy(m);
    try {
      if (onHoliday) household.value = await api.patchHousehold({ holiday: null });
      household.value = await api.setHomeMode(m);
      toast({ tone: 'ok', text: t('mode.now', { mode: modeName(m) }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  const settings = h.home_mode_settings ?? DEFAULTS;
  const setting = async (k: keyof HomeModeSettings, v: boolean) => {
    try {
      household.value = await api.patchHousehold({ home_mode_settings: { ...settings, [k]: v } });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  // Choosing needs the right to control; a holiday, starting or ending it, the right to configure.
  const can = (m: HomeMode) => control && (m === 'holiday' || onHoliday ? configure : true);
  return (
    <Dialog open onClose={onClose} title={t('mode.title')} description={t('mode.intro')}>
      <div class="mode-choices" role="radiogroup" aria-label={t('mode.title')}>
        {MODES.map((m) => (
          <button
            type="button"
            role="radio"
            aria-checked={st.mode === m}
            class={cx('mode-choice', st.mode === m && 'is-on')}
            key={m}
            disabled={!can(m) || busy !== null}
            aria-busy={busy === m}
            onClick={() => void choose(m)}
          >
            <Icon name={MODE_ICON[m]} size={20} />
            <span class="mode-choice-name">{modeName(m)}</span>
            <span class="mode-choice-text">{t(`mode.${m}_text` as 'mode.home_text')}</span>
          </button>
        ))}
      </div>
      {why().map((x, i) => (
        <p class={i ? 'small muted' : 'small'} key={i}>
          {x}
        </p>
      ))}
      {onHoliday && !configure && control && <p class="small muted">{t('mode.holiday_by_others')}</p>}
      {configure && (
        <section class="who-group">
          <h3 class="control-title">{t('mode.by_itself_title')}</h3>
          <SwitchRow label={t('mode.away_when_empty')} hint={t('mode.away_when_empty_hint')} checked={settings.away_when_empty} onChange={(v) => void setting('away_when_empty', v)} />
          <SwitchRow label={t('mode.night_with_quiet_hours')} hint={t('mode.night_with_quiet_hours_hint')} checked={settings.night_with_quiet_hours} onChange={(v) => void setting('night_with_quiet_hours', v)} />
          <SwitchRow label={t('mode.night_when_asleep')} hint={t('mode.night_when_asleep_hint')} checked={settings.night_when_asleep} onChange={(v) => void setting('night_when_asleep', v)} />
          <p class="small muted">{t('mode.holiday_always')}</p>
        </section>
      )}
      {holiday && <HolidayDialog onClose={() => setHoliday(false)} />}
    </Dialog>
  );
}
