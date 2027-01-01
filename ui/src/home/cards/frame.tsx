// What every card is drawn with: its frame (icon, name, what it says, the
// controls below), the device and part or the place it names.
import type { ComponentChildren } from 'preact';
import { useContext } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import type { Device, Part } from '../../api/types';
import { Icon, type IconName } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { t } from '../../text/t';
import type { Card, CardOf, CardSize, Where } from '../cards';
import { deviceById, has, homePlace, placeById } from '../model';
import { act, ActsOf, useLongPress } from '../act';

export { Rows } from './rows';

export interface CardProps<T extends Card['type']> {
  card: CardOf<T>;
  size: CardSize;
  where?: Where;
}

/** A card's frame: its icon, name and what it says, the controls below; a tap opens `href`, or does what the card says, and so does a hold. */
export function Frame({ icon, name, state, tone, href, children, corner, label, class: cls }: { icon: IconName; name: string; state?: ComponentChildren; tone?: string | false; href?: string; children?: ComponentChildren; corner?: ComponentChildren; label?: string; class?: string }) {
  const [, go] = useLocation();
  const acts = useContext(ActsOf);
  const open = acts.open ?? href;
  const lp = useLongPress(() => act(acts.hold, () => open && go(open), go, open));
  const head = (
    <>
      <span class="tile-icon">
        <Icon name={icon} size={22} />
      </span>
      <span class="tile-name">{name}</span>
      {state !== undefined && <span class="tile-state num">{state}</span>}
    </>
  );
  return (
    <div class={cx('tile', 'tile-sensor', 'card', tone, cls)}>
      {href ? (
        <button
          type="button"
          class="tile-main"
          aria-label={label}
          {...(acts.hold ? lp.handlers : {})}
          onClick={() => {
            if (acts.hold && lp.fired.current) return;
            act(acts.tap, () => go(href), go, open);
          }}
        >
          {head}
        </button>
      ) : (
        <div class="tile-main">{head}</div>
      )}
      {corner && <div class="tile-corner">{corner}</div>}
      {children}
    </div>
  );
}

/** The device and part a card names: its part, else the one with the capability it needs. */
export function partFor(card: Card, need?: string): { device: Device; part: Part } | null {
  const device = card.device ? deviceById.value.get(card.device) : undefined;
  if (!device) return null;
  const part = (card.part ? device.parts.find((p) => p.id === card.part) : undefined) ?? (need ? device.parts.find((p) => has(p, need)) : undefined) ?? device.parts[0];
  return part ? { device, part } : null;
}

/** The place a card shows: its own, else the one it is in, else the home. */
export function placeFor(card: Card, where?: Where) {
  const id = card.place ?? where?.place ?? homePlace.value?.id;
  return id ? placeById.value.get(id) : undefined;
}

/** A card whose device or place is gone: said calmly while editing, else nothing. */
export function Gone({ name, text }: { name?: string; text?: string }) {
  return <Frame icon="warn" name={name || t('cards.gone')} state={text ?? t('cards.gone_text')} tone="is-off" />;
}
