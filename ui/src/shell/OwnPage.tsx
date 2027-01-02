// This machine's own page, such as its hub's or its NAS's, when one is set in
// Settings › Connection (docs/contracts/api.md, "The machine's own page"): a
// link after the menu's items, in the sidebar and under More on a phone.
// Loaded only in a home that has one.
import { away } from '../api/client';
import { Icon } from '../kit/icons';
import { session, system } from '../state/system';

/**
 * The page as a link: a port is at the host this page came from. None where only HomeSM answers, through
 * Remote Link, a tunnel or the phone app's link, nor for another home that is shown.
 */
export function ownPage(): { name: string; href: string } | null {
  const page = system.value?.own_page;
  const s = session.value;
  if (!page || away || s?.from_away || s?.linked) return null;
  return { name: page.name, href: /^\d+$/.test(page.address) ? `http://${location.hostname}:${page.address}/` : page.address };
}

/** The sidebar's link, its name alone as its title while the sidebar is folded; with `onClick` More's row. */
export function OwnPage({ folded, onClick }: { folded?: boolean; onClick?: () => void }) {
  const own = ownPage();
  if (!own) return null;
  const to = { href: own.href, target: '_blank', rel: 'noopener noreferrer' };
  if (onClick)
    return (
      <a {...to} class="row row-link" onClick={onClick}>
        <span class="row-icon">
          <Icon name="external" size={18} />
        </span>
        <span class="row-text">
          <span class="row-title">{own.name}</span>
        </span>
      </a>
    );
  return (
    <li>
      <a {...to} class="nav-link" title={folded ? own.name : undefined} aria-label={folded ? own.name : undefined}>
        <Icon name="external" />
        <span class="nav-label">{own.name}</span>
      </a>
    </li>
  );
}
