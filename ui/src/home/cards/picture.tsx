// A picture with devices on it, a chunk of its own (docs/development/ui.md,
// "Cards"): a photo of a room, a drawing of the garden, a plan of one's own.
// What is placed on it stands by its middle, in percent of the picture, and
// so stays where it was put at every size. A device is its tile, drawn as a
// round button (Tile.tsx, picture.css): it has its state's colour, does what
// its tile does, opens the device when held, and says its name and state to
// a screen reader. A value is written, and a tap on it opens its device. A
// button opens a page or runs a routine or a scene. A device that is gone,
// or that the person may not see, is not drawn; while editing it is marked,
// so that it can be taken off (edit/options-picture.tsx).
import type { ComponentChildren, JSX } from 'preact';
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import type { PictureItem } from '../../api/types';
import { api } from '../../api/client';
import { Icon, isIconName } from '../../kit/icons';
import { cx } from '../../kit/kit';
import { t } from '../../text/t';
import { act } from '../act';
import { resolve } from '../cards';
import { shownOf } from '../shows';
import { Tile } from '../Tile';
import type { TileSpec } from '../model';
import type { CardProps } from './frame';
import './picture.css';

/** A picture card's items; the contract's anyOf leaves them untyped. */
export const itemsOf = (card: CardProps<'picture'>['card']) => (card.options.items ?? []) as PictureItem[];

/** The device an item shows, when it is there. */
export const specOf = (it: PictureItem): TileSpec | undefined => (it.device ? resolve({ device: it.device, ...(it.part ? { part: it.part } : {}) }) : undefined);

export const at = (it: PictureItem): JSX.CSSProperties => ({ left: `${it.x}%`, top: `${it.y}%` });

/** The picture as wide as it is given room, as high as it needs, with what stands on it. */
export function Stage({ picture, children, stageRef, ...rest }: { picture: string; children?: ComponentChildren; stageRef?: { current: HTMLDivElement | null } } & Omit<JSX.HTMLAttributes<HTMLDivElement>, 'ref'>) {
  const [gone, setGone] = useState(false);
  return (
    <div class="picture-stage" ref={stageRef} {...rest}>
      {gone ? <p class="picture-gone muted">{t('pic.gone')}</p> : <img src={api.screenPictureUrl(picture)} alt="" draggable={false} onError={() => setGone(true)} key={picture} />}
      {children}
    </div>
  );
}

/** What an item draws: its button or its value, and its words. */
export function Mark({ it }: { it: PictureItem }) {
  const [, go] = useLocation();
  const spec = specOf(it);
  if (it.device && !spec) return <span class="picture-dot is-gone"><Icon name="warn" size={18} /></span>;
  if (spec && it.capability && it.value) {
    const v = shownOf(spec.device, spec.part, [{ part: spec.part.id, capability: it.capability, value: it.value }])[0];
    const open = `/device/${spec.device.id}`;
    return (
      <button type="button" class={cx('picture-value', 'num', !v?.ok && 'is-off')} aria-label={`${it.name || spec.device.name}: ${v?.text ?? t('value.none')}`} onClick={() => act(it.tap, () => go(open), go, open)}>
        {v?.text ?? t('value.none')}
      </button>
    );
  }
  if (spec) return <Tile spec={spec} look={{ name: it.name, size: 'small', tap: it.tap, icon: isIconName(it.icon) ? it.icon : undefined }} />;
  const label = it.name || t(it.tap?.action === 'page' ? 'pic.opens_page' : 'pic.runs');
  return (
    <button type="button" class="picture-dot" aria-label={label} title={label} onClick={() => act(it.tap, () => undefined, go)}>
      <Icon name={isIconName(it.icon) ? it.icon : it.tap?.action === 'page' ? 'page' : 'play'} size={20} />
    </button>
  );
}

export function PictureCard({ card }: CardProps<'picture'>) {
  const items = itemsOf(card);
  return (
    <div class="tile card picture-card">
      {card.name && <div class="picture-name">{card.name}</div>}
      <Stage picture={card.options.picture}>
        {items.map((it, i) =>
          it.device && !specOf(it) ? null : (
            <div class="picture-spot" style={at(it)} key={i}>
              <Mark it={it} />
              {it.name && <span class="picture-word" aria-hidden="true">{it.name}</span>}
            </div>
          ),
        )}
      </Stage>
    </div>
  );
}
