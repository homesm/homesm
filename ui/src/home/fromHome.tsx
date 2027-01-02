// Devices shown from another home (Multihome): the small badge on their
// tiles, and the mark of a rule that depends on such a home.
import type { Device } from '../api/types';
import { Icon } from '../kit/icons';
import { Pill } from '../kit/kit';
import { useTopics } from '../state/live';
import { homeName } from '../state/homes';
import { t } from '../text/t';

/** The small home badge of a device shown from another home. */
export function FromHome({ device }: { device: Device }) {
  const text = t('homes.badge', { home: homeName(device.network) });
  return (
    <span class="tile-badge" title={text}>
      <Icon name="home" size={14} />
      <span class="visually-hidden">{text}</span>
    </span>
  );
}

/** "Depends on Home-1": a rule, routine or scene that uses devices of other homes. */
export function DependsOn({ links }: { links?: string[] }) {
  useTopics(links?.length ? 'modules' : undefined);
  if (!links?.length) return null;
  return (
    <>
      {links.map((l) => (
        <Pill tone="warn" icon="home" key={l}>
          {t('homes.depends_on', { home: homeName(l) })}
        </Pill>
      ))}
    </>
  );
}
