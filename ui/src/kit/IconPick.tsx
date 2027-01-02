// A device's own icon, chosen from the UI's set. It shows the icon in use with
// "Change icon"; the set opens on request (its kind's first, no icon of its
// own, then the icons that can stand for a device, as a grid of buttons) and
// closes again with a pick: an icon is chosen once, not often. Used on a
// device's page and in a card's sheet.
import { useState } from 'preact/hooks';
import { Icon, type IconName } from './icons';
import { cx } from './kit';
import { t } from '../text/t';
import './icon-pick.css';

/** The icons a device can be given: the set's pictures of things, not its controls (arrows, ticks, pencils). */
export const DEVICE_ICONS: IconName[] = [
  'light', 'plug', 'switch', 'power', 'button', 'bolt', 'meter', 'battery', 'sun', 'moon', 'thermo', 'droplet', 'leak', 'wind',
  'fan', 'smoke', 'motion', 'door', 'blind', 'lock', 'key', 'shield', 'siren', 'bell', 'eye', 'valve', 'vacuum', 'speaker',
  'volume', 'monitor', 'chip', 'globe', 'wifi', 'signal', 'clock', 'home', 'room', 'layers', 'pin', 'star', 'sparkles',
  'palette', 'list', 'book', 'users', 'user', 'cloud', 'cloudsun', 'hash', 'text', 'grid', 'page',
];

export function IconPick({ value, auto, onPick, label, autoText, autoNow }: { value: string; auto: IconName; onPick: (icon: string) => void; label: string; autoText?: string; autoNow?: string }) {
  const [open, setOpen] = useState(false);
  const own = DEVICE_ICONS.find((i) => i === value);
  const pick = (icon: string) => {
    onPick(icon);
    setOpen(false);
  };
  return (
    <div class="icon-field">
      <div class="icon-now">
        <span class="icon-now-pic" aria-hidden="true">
          <Icon name={own ?? auto} size={22} />
        </span>
        <span class="icon-now-text">{own ? t('icon.own') : (autoNow ?? t('icon.auto_now'))}</span>
        <button type="button" class="btn btn-secondary btn-sm" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? t('icon.close') : t('icon.change')}
        </button>
      </div>
      {open && (
        <div class="icon-pick" role="radiogroup" aria-label={label}>
          <button type="button" role="radio" aria-checked={!own} class={cx('icon-opt', 'icon-opt-auto', !own && 'is-on')} onClick={() => pick('')}>
            <Icon name={auto} size={20} />
            <span>{autoText ?? t('icon.auto')}</span>
          </button>
          {DEVICE_ICONS.map((i, n) => (
            <button type="button" role="radio" aria-checked={own === i} class={cx('icon-opt', own === i && 'is-on')} key={i} aria-label={t('icon.option', { n: n + 1 })} onClick={() => pick(i)}>
              <Icon name={i} size={20} />
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
