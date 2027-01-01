// Choosing how the app looks (docs/development/ui.md, "Looks"): a theme, each
// shown in its own colours, an accent colour, and light or dark. In Settings
// › Look it is the person's own, saved at once and the same on every device
// of theirs; an administrator makes it everyone's with one button. While the
// home screen is edited it is the edited layer's (edit/background.tsx).
import { useEffect } from 'preact/hooks';
import { api } from '../api/client';
import { Icon } from '../kit/icons';
import { Button, Card, Segmented, cx } from '../kit/kit';
import { errorText } from '../state/errors';
import { dark, isDark, look, type Look, type Theme } from '../state/look';
import { THEMES, tokensOf } from '../state/look-colours';
import { isAdmin } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { below, belowKept, chooseMine, editingOwn, ensureScreen, layers, mine, screenLoaded } from './screen';
import { emptyLayer, mergeLook, withLook } from './layers';
import './look.css';

/** Accent colours offered beside the picker, with names for a screen reader. */
const ACCENTS = [
  ['green', '#19764a'],
  ['teal', '#0b7285'],
  ['blue', '#1769b5'],
  ['violet', '#7341c4'],
  ['pink', '#b8326b'],
  ['red', '#c0322b'],
  ['orange', '#b4530d'],
  ['yellow', '#8a6a00'],
] as const;

/** Makes the look shown everyone's: the home's layer takes it, and the edited layer follows the home's. */
async function lookForEveryone() {
  const all = mergeLook(layers.peek());
  try {
    const { look: _was, ...home } = belowKept.peek()[0] ?? emptyLayer();
    void _was;
    belowKept.value = [await api.putHomeScreen(Object.keys(all).length ? { ...home, look: all } : home), ...belowKept.peek().slice(1)];
    chooseMine((l) => {
      delete l.look;
      return l;
    });
    toast({ tone: 'ok', text: t('look.everyone_done') });
  } catch (e) {
    toast({ tone: 'warn', text: t('arrange.save_failed'), detail: errorText(e) });
  }
}

/** A theme as a small picture of the app in its colours, as light or dark as the page would be with it. */
function Swatch({ theme, mode }: { theme: Theme; mode: Look['mode'] }) {
  const night = isDark({ theme, mode });
  const k = tokensOf({ theme }, night);
  const at = (token: string, light: string, darker: string) => k[token] ?? (night ? darker : light);
  const bg = at('--bg', '#f3f5f4', '#0d1210');
  const surface = at('--surface', '#ffffff', '#141a17');
  const accent = at('--accent', '#19764a', '#4cc38a');
  const line = at('--text-3', '#5f6c65', '#93a19a');
  return (
    <svg viewBox="0 0 96 60" class="look-swatch" aria-hidden="true">
      <rect width="96" height="60" fill={bg} />
      <rect x="8" y="8" width="30" height="5" rx="2.5" fill={line} />
      <rect x="8" y="19" width="38" height="33" rx="6" fill={surface} />
      <rect x="50" y="19" width="38" height="33" rx="6" fill={accent} />
      <circle cx="18" cy="30" r="5" fill={accent} />
      <rect x="13" y="41" width="22" height="4" rx="2" fill={line} />
      <circle cx="60" cy="30" r="5" fill={surface} />
      <rect x="55" y="41" width="22" height="4" rx="2" fill={surface} />
    </svg>
  );
}

/** The choices: `value` is what is shown now, `own` what this layer says itself. */
export function LookFields({ value, own, onChange }: { value: Look; own: Look; onChange: (patch: Partial<Look>) => void }) {
  const theme = value.theme ?? 'homesm';
  const accent = value.accent ?? THEMES[theme].accent;
  return (
    <div class="look-fields">
      <div class="look-themes" role="radiogroup" aria-label={t('look.theme')}>
        {(Object.keys(THEMES) as Theme[]).map((id) => (
          <button
            type="button"
            role="radio"
            aria-checked={id === theme}
            class={cx('look-theme', id === theme && 'is-on')}
            key={id}
            // A theme comes with its own accent: one chosen before goes.
            onClick={() => onChange({ theme: id, accent: value.accent && value.accent !== THEMES[id].accent ? THEMES[id].accent : undefined })}
          >
            <Swatch theme={id} mode={value.mode} />
            <span>{t(`look.theme_${id}`)}</span>
          </button>
        ))}
      </div>
      {theme === 'night' ? (
        <p class="small muted">{t('look.night_hint')}</p>
      ) : (
        <Segmented
          label={t('look.mode')}
          value={value.mode ?? 'auto'}
          onChange={(mode) => onChange({ mode })}
          options={[
            { value: 'auto', label: t('look.mode_auto'), icon: 'monitor' },
            { value: 'light', label: t('look.mode_light'), icon: 'sun' },
            { value: 'dark', label: t('look.mode_dark'), icon: 'moon' },
          ]}
        />
      )}
      <div class="stack-sm">
        <h3 class="control-title">{t('look.accent')}</h3>
        <div class="look-accents" role="group" aria-label={t('look.accent')}>
          {ACCENTS.map(([name, hex]) => (
            <button
              type="button"
              class={cx('look-accent', hex === accent && 'is-on')}
              aria-pressed={hex === accent}
              aria-label={t(`look.accent_${name}`)}
              title={t(`look.accent_${name}`)}
              style={{ background: hex }}
              key={hex}
              onClick={() => onChange({ accent: hex })}
            >
              {hex === accent && <Icon name="check" size={16} />}
            </button>
          ))}
          <label class={cx('look-accent', 'look-accent-own', !ACCENTS.some(([, h]) => h === accent) && 'is-on')} title={t('look.accent_own')}>
            <Icon name="palette" size={18} />
            <span class="visually-hidden">{t('look.accent_own')}</span>
            <input type="color" value={accent} onChange={(e) => onChange({ accent: (e.target as HTMLInputElement).value.toLowerCase() })} />
          </label>
        </div>
        <p class="small muted">{t('look.accent_hint')}</p>
      </div>
      {Object.keys(own).length > 0 && (
        <div class="cluster">
          <Button size="sm" variant="quiet" icon="refresh" onClick={() => onChange({ theme: undefined, accent: undefined, mode: undefined })}>
            {t('look.as_home')}
          </Button>
        </div>
      )}
    </div>
  );
}

/** Settings › Look. */
export function LookSection() {
  useEffect(() => ensureScreen(), []);
  // Drawn anew when the device turns light or dark.
  void dark.value;
  const own = mine.value.look ?? {};
  const loaded = screenLoaded.value;
  const same = JSON.stringify(mergeLook(below.value)) === JSON.stringify(mergeLook([...below.value, mine.value]));
  return (
    <Card title={t('settings.look')}>
      <p class="muted small">{t('look.intro')}</p>
      <LookFields value={look.value} own={own} onChange={(patch) => loaded && chooseMine((l) => withLook(l, patch))} />
      {isAdmin.value && editingOwn.value && loaded && !same && (
        <div class="form-actions">
          <Button size="sm" icon="users" onClick={() => void lookForEveryone()}>
            {t('look.everyone')}
          </Button>
        </div>
      )}
      <p class="muted small">{t('look.background_hint')}</p>
    </Card>
  );
}
