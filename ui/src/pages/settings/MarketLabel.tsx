// An item's label of the marketplace (docs/contracts/marketplace.md, "The
// labels"): who made it, in HomeSM's own words. It is an element of its own,
// drawn before any text an author wrote; the one thing in it that is not
// ours is the name the core allowed for a label, or the repository the home
// read an app from. The Marketplace page draws it, and so do the list of
// device descriptions for those an item of the marketplace installed, and
// every page that shows an app (pages/OwnProgram.tsx).
import type { components } from '../../api/schema';
import { Icon } from '../../kit/icons';
import { t } from '../../text/t';
import '../../styles/pages.css';

export type Market = components['schemas']['Marketplace'];
export type Item = components['schemas']['MarketItem'];

/** The host the list is read from, for the mark of an item from another source. */
export const hostOf = (market: Market | null) => {
  try {
    return market?.source ? new URL(market.source).host : '';
  } catch {
    return '';
  }
};

/** An item's page. Its id has a dot, and an address that ends like a file's name is taken for a file: the two parts are two steps of the path. */
export const itemPage = (id: string) => `/settings/marketplace/${id.replace('.', '/')}`;

/** What a label is drawn from: an item of the list, or what the core kept of an installed one. */
export type Labelled = { label: Item['label']; author?: { name: string }; from?: string; repository?: string };

/** The label an installed item came under, as its record keeps it; an app's repository is its item's. */
export const installedLabel = (i: NonNullable<Item['installed']>, repository?: string): Labelled => ({ label: i.label, author: i.author ? { name: i.author } : undefined, from: i.from, repository });

/** Whether what is installed came under another label than the list gives the item now: from another source, or by another author. */
export const cameOtherwise = (item: Item): boolean => !!item.installed && (item.installed.label !== item.label || (item.label === 'community' && !!item.installed.author && item.installed.author !== item.author?.name));

/** A label's text with the one thing in it that is not HomeSM's in a place of its own. */
function Named({ text, name }: { text: (mark: string) => string; name: string }) {
  // The text with a mark where the name goes, cut at the mark.
  const mark = String.fromCharCode(1);
  const [before, after] = text(mark).split(mark);
  return (
    <span>
      {before}
      <bdi class="market-author">{name}</bdi>
      {after}
    </span>
  );
}

/**
 * Who made an item, in HomeSM's words. For a community item the author's
 * name stands in a place of its own inside the label, isolated from the
 * direction of the text around it, and so does the repository of an app
 * that is in no list. An item that names where it came from (`from`) is
 * marked with that host, not with the host the list is read from now.
 */
export function ItemLabel({ item, host = '' }: { item: Labelled; host?: string }) {
  if (item.label === 'official')
    return (
      <span class="market-label market-label-official">
        <Icon name="shield" size={14} />
        <span>{t('market.label.official')}</span>
      </span>
    );
  if (item.label === 'community' && item.author)
    return (
      <span class="market-label market-label-community">
        <Named text={(author) => t('market.label.community', { author })} name={item.author.name} />
      </span>
    );
  if (item.label === 'unlisted')
    return (
      <span class="market-label market-label-other">
        <Named text={(repository) => t('market.label.unlisted', { repository })} name={`github.com/${item.repository ?? item.from ?? '?'}`} />
      </span>
    );
  return (
    <span class="market-label market-label-other">
      <span>{t('market.label.other_source', { host: item.from || host || '?' })}</span>
    </span>
  );
}
