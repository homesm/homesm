// A page a demo has nothing to show on (Marketplace, Updates, Backups, Connection, Remote Link, Phones):
// what it is for in a home of one's own, in a sentence and three points, and one line that it is no part of
// the demo. Loaded in a demo alone, by the settings page (docs/development/ui.md, "A demo").
import { Icon, type IconName } from '../kit/icons';
import { t } from '../text/t';
import './in-your-home.css';

const PAGES = {
  marketplace: ['book', 'shield', 'cloud'],
  updates: ['copy', 'info', 'chip'],
  backup: ['down', 'refresh', 'move'],
  connection: ['ethernet', 'tunnel', 'signpost'],
  remote_link: ['globe', 'lock', 'home'],
  phones: ['pin', 'user', 'x'],
} as const satisfies Record<string, readonly IconName[]>;
export type NotShown = keyof typeof PAGES;

export function InYourHome({ page }: { page: NotShown }) {
  return (
    <section class="card in-home" aria-labelledby="in-home">
      <h2 class="card-title" id="in-home">
        {t(`settings.${page}`)}
      </h2>
      <p class="in-home-lead">{t(`demo.${page}`)}</p>
      <ul class="in-home-points">
        {PAGES[page].map((icon, i) => (
          <li key={icon}>
            <span class="row-icon">
              <Icon name={icon} size={18} />
            </span>
            <span>{t(`demo.${page}_${(i + 1) as 1 | 2 | 3}`)}</span>
          </li>
        ))}
      </ul>
      <p class="in-home-note">
        <Icon name="eye" size={16} />
        <span>{t('demo.not_here')}</span>
      </p>
    </section>
  );
}
