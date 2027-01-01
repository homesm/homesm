// The sections' icons: the kit's style (stroked shapes on a 24 px grid), in
// this part of its own so that the first load does not carry them; shown
// white on the section's colour, the colours of the people's avatars.
import type { Colour } from '../../api/types';
import { cx } from '../../kit/kit';
import type { SectionIcon } from './api';

const c = (x: number, y: number, r: number) => `M${x - r} ${y}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;

const paths: Record<SectionIcon, string> = {
  produce: 'M4.5 19.5c3-1 9.5-6.2 11-9.2a2.8 2.8 0 0 0-3.8-3.8c-3 1.5-8.2 8-9.2 11zM9 13l2 2M7 16l1.5 1.5M15 6.5l2-3.5M17.5 9l3.5-2M16.5 7.5 20 4',
  bread: 'M3.5 13a8.5 6.5 0 0 1 17 0v5a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18zM8 10.5l1.5 2.5M11.5 9l1.5 2.5M15 10l1.5 2.5',
  meat: 'M15 3.5a5.5 5.5 0 0 1 5.5 5.5c0 3-2.5 5.5-5.5 5.5-1 0-2 .5-2.7 1.2L9.5 18.5a2 2 0 1 1-2.8 1.3 2 2 0 1 1-1.4-2.6l2.8-2.9c.7-.7 1.2-1.7 1.2-2.7A5.5 5.5 0 0 1 15 3.5z',
  fish: 'M2.5 12c3-4.5 9-5.7 13.5-2.5L20.5 6v12L16 14.5C11.5 17.7 5.5 16.5 2.5 12zM8 11h.01',
  milk: 'M8.5 2.5h7v3l2.5 3.5V21H6V9l2.5-3.5zM6 9h12M8.5 5.5h7M9.5 13h5',
  egg: 'M12 3c3.5 0 6.5 5.2 6.5 9.5a6.5 6.5 0 0 1-13 0C5.5 8.2 8.5 3 12 3z',
  snow: 'M12 2.5v19M3.8 7.2l16.4 9.6M20.2 7.2 3.8 16.8M9.5 3.5 12 6l2.5-2.5M9.5 20.5 12 18l2.5 2.5M3 10.5l3.4-.9-.9-3.4M21 13.5l-3.4.9.9 3.4M3 13.5l3.4.9-.9 3.4M21 10.5l-3.4-.9.9-3.4',
  jar: 'M8 2.5h8V6H8zM7 6h10l1 2.5V20a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V8.5zM6 11h12v5H6z',
  candy: c(12, 12, 4) + 'M8 12 3 8.5v7zM16 12l5-3.5v7zM10.5 9.5l3 5',
  bottle: 'M10 2.5h4V6l2 3v11.5a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V9l2-3zM8 12.5h8v4H8z',
  coffee: 'M4 9h13v5a5 5 0 0 1-5 5H9a5 5 0 0 1-5-5zM17 10.5h1.5a2.5 2.5 0 0 1 0 5H17M8 2.5v3M12 2.5v3',
  wine: 'M7 3h10v4.5a5 5 0 0 1-10 0zM7.5 6.5h9M12 12.5v8M8 21h8',
  spray: 'M7.5 11h6.5l1 2v8H6.5v-8zM9 11V6.5h4V11M13 7.5h3.5l1.5-1M20 6h.01M21.5 8.5h.01M20 11h.01',
  pump: 'M8 11h8a1.5 1.5 0 0 1 1.5 1.5V20a1.5 1.5 0 0 1-1.5 1.5H8A1.5 1.5 0 0 1 6.5 20v-7.5A1.5 1.5 0 0 1 8 11zM12 11V6.5M9 3.5h5.5V6.5H9.5M14.5 4.5H17M9.5 15.5h5',
  baby: 'M10.5 2.5h3l1 3h-5zM8 7.5a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2V20a1.5 1.5 0 0 1-1.5 1.5h-5A1.5 1.5 0 0 1 8 20zM8 11.5h3M8 15.5h3',
  paw: c(6.5, 10.5, 1.8) + c(10, 6.5, 1.8) + c(14, 6.5, 1.8) + c(17.5, 10.5, 1.8) + 'M8 17.5C8 15 10 13 12 13s4 2 4 4.5c0 2-1.8 2.5-4 2.5s-4-.5-4-2.5z',
  flower: c(12, 7.5, 2) + c(12, 4, 1.6) + c(15.5, 7.5, 1.6) + c(12, 11, 1.6) + c(8.5, 7.5, 1.6) + 'M12 12.5V21M12 18c-1.5-2-3.5-2.5-5-1.5M12 16.5c1.5-2 3.5-2.5 5-1.5',
  gift: 'M3.5 8.5h17v4h-17zM5 12.5h14V21H5zM12 8.5V21M12 8.5c-1.5-3-6-3.5-6-1.2 0 1.2 3.2 1.2 6 1.2zM12 8.5c1.5-3 6-3.5 6-1.2 0 1.2-3.2 1.2-6 1.2z',
  tag: 'M3 12V4a1 1 0 0 1 1-1h8l9 9-9 9zM8 8h.01',
  cart: 'M3 4h2.5l2 11h10.5l2-8H6.3M9 20h.01M17 20h.01',
};

/** A section's icon in its colour; the section's name says the rest. */
export function SectionMark({ icon, color, size = 'md' }: { icon: SectionIcon; color: Colour | string; size?: 'sm' | 'md' }) {
  const px = size === 'sm' ? 14 : 18;
  return (
    <span class={cx('shop-mark', `shop-mark-${size}`, `c-${color}`)} aria-hidden="true">
      <svg viewBox="0 0 24 24" width={px} height={px} fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" focusable="false">
        <path d={paths[icon] ?? paths.tag} />
      </svg>
    </span>
  );
}
