// On the home screen, after the rooms: the devices shown from each other
// home (Multihome), folded under its name. They have no room here: a lamp in
// another home's hall is in that home. In a building, what the common areas
// share with this home, folded under their name the same way.
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { devices } from '../state/live';
import { OTHER_HOMES, homeName } from '../state/homes';
import { compare } from '../text/format';
import { t } from '../text/t';
import { tilesOf } from './model';
import { Tile } from './Tile';

export function OtherHomeSections() {
  const shown = (devices.value ?? []).filter((d) => (d.module === OTHER_HOMES || d.shared) && !d.hidden);
  if (!shown.length) return null;
  const byHome = new Map<string, Device[]>();
  for (const d of shown) {
    const k = d.shared ? `shared:${d.shared.name}` : (d.network ?? '');
    if (!byHome.has(k)) byHome.set(k, []);
    byHome.get(k)!.push(d);
  }
  return (
    <>
      {[...byHome].map(([link, list]) => (
        <details class="room other-home-room" key={link}>
          <summary class="room-head">
            <h2 class="room-name">
              <Icon name="home" size={18} class="inline-icon" /> {t('homes.from', { home: link.startsWith('shared:') ? link.slice(7) : homeName(link) })}
            </h2>
            <span class="room-climate num">{list.length}</span>
          </summary>
          <div class="tiles">
            {list
              .sort((a, b) => compare(a.name, b.name))
              .flatMap(tilesOf)
              .map((spec) => (
                <Tile spec={spec} key={spec.key} />
              ))}
          </div>
        </details>
      ))}
    </>
  );
}
