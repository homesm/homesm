// The home's mode at the top of the home screen (the badge `mode`): a pill
// with Home, Away, Night or Holiday, from the household the topic
// `presence` brings. A tap loads the sheet that changes it
// (people/ModeSheet.tsx, a chunk of its own).
import type { ComponentType } from 'preact';
import { useState } from 'preact/hooks';
import type { HomeMode } from '../api/types';
import { Icon, type IconName } from '../kit/icons';
import { cx } from '../kit/kit';
import { household, usePresence } from '../state/presence';
import { modeName } from '../text/names';
import { t } from '../text/t';

/** Each mode's icon. */
export const MODE_ICON: Record<HomeMode, IconName> = { home: 'home', away: 'logout', night: 'moon', holiday: 'calendar' };

let Sheet: ComponentType<{ onClose: () => void }> | null = null;
const loadSheet = () => (Sheet ? Promise.resolve() : import('../people/ModeSheet').then((m) => void (Sheet = m.ModeSheet)));

export function ModeBadge() {
  usePresence();
  const [open, setOpen] = useState(false);
  const st = household.value?.home_mode;
  if (!st) return null;
  return (
    <>
      <button
        type="button"
        class={cx('pill', 'badge', 'mode-pill', st.mode === 'home' ? 'tone-accent' : 'tone-neutral')}
        onClick={() => void loadSheet().then(() => setOpen(true))}
        aria-haspopup="dialog"
        title={t('mode.badge_hint')}
      >
        <Icon name={MODE_ICON[st.mode]} size={14} />
        <span class="badge-words">{modeName(st.mode)}</span>
        {st.by && <span class="mode-hand" aria-label={t('mode.chosen')} title={t('mode.chosen')} />}
      </button>
      {open && Sheet && <Sheet onClose={() => setOpen(false)} />}
    </>
  );
}
