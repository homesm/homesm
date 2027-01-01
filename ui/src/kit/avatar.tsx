// A person's avatar: their own picture when they have one (Person.picture,
// made in people/PictureEditor.tsx), in a thin ring so that a light picture
// keeps its edge, else a circle with the initials of their name in their
// colour (Person.colour). `picture` is its version as the answer that names
// the person gives it (chat's people), for who learns it nowhere else. A
// visitor's is outlined; one who is not at home is shown faded where a list
// says so. Where the asker may know it, a dot says whether the person uses
// HomeSM now (Person.active): green, or a hollow grey ring; the words are in
// its tooltip and on the person's card.
import type { Colour } from '../api/types';
import { activeOf, colourOf, initials, pictureOf } from '../state/presence';
import { relative } from '../text/format';
import { t } from '../text/t';
import { cx } from './kit';

export function Avatar({ id, name, colour, picture: given, size = 'md', outline, faded, status = true, class: cls }: { id: string; name: string; colour?: Colour; picture?: string; size?: 'sm' | 'md' | 'lg'; outline?: boolean; faded?: boolean; status?: boolean; class?: string }) {
  const picture = pictureOf(id, given);
  const active = status ? activeOf(id) : undefined;
  return (
    <span class={cx('avatar', `avatar-${size}`, `c-${colourOf({ id, colour })}`, outline && 'is-outline', faded && 'is-faded', picture && 'has-picture', cls)} aria-hidden="true">
      {picture ? <img src={picture} alt="" loading="lazy" decoding="async" /> : initials(name)}
      {active && (
        <span
          class={cx('avatar-dot', active.now ? 'is-on' : 'is-off')}
          title={active.now ? t('presence.active_now') : active.last ? t('presence.active_last', { when: relative(active.last) }) : t('presence.never_active')}
        />
      )}
    </span>
  );
}
