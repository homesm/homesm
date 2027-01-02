// The home switcher at the top of every page, for a person who may open
// more than one home of this installation, has Multihome on, or while
// another home is shown: the home this page shows, and a list of the others
// to switch to (loaded when first opened). A person with one home sees none.
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { away } from '../api/client';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { session, system } from '../state/system';
import { t } from '../text/t';

const HomesMenu = lazyPart(() => import('../pages/Homes').then((m) => m.HomesMenu));

/** Whether this person uses Multihome here, or this page shows a linked home: the Homes page. */
export const multihome = () => !!away || !!session.value?.multihome;

/** Whether the switcher shows: several homes to open, of this installation or linked. */
export const severalHomes = () => multihome() || (session.value?.homes ?? 1) > 1;

export function HomeBar() {
  const [open, setOpen] = useState(false);
  const [path] = useLocation();
  // The Homes page is above every home: it names none.
  if (!severalHomes() || path.startsWith('/homes')) return null;
  const name = system.value?.name || away?.name || '';
  return (
    <div class={cx('home-bar', away && 'is-away')}>
      <button type="button" class="home-switch" aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <Icon name="home" size={16} />
        <span class="home-switch-name">{away ? t('homes.in_home', { name }) : name}</span>
        <Icon name="down" size={14} />
      </button>
      {open && <HomesMenu onClose={() => setOpen(false)} />}
    </div>
  );
}
