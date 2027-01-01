// The mark every page carries while a program of the administrator's own is
// attached to this home (System.developer_mode; docs/running.md, "A program
// of your own as a module"). It cannot be closed: the pages of the main
// shell show it among their banners, and the pages that stand outside the
// shell show it too: a wall panel, the page that asks about an AI assistant
// and the page right after the first run. An administrator is led to the
// module's row, which says what the program is; nothing here or there
// attaches, installs or links to a program.
import { Icon } from '../kit/icons';
import { LinkButton } from '../kit/kit';
import { may, system } from '../state/system';
import { t } from '../text/t';

export function DeveloperMark({ link = true }: { link?: boolean }) {
  if (!system.value?.developer_mode) return null;
  return (
    <div class="banner tone-warn banner-developer" role="status">
      <Icon name="chip" size={18} />
      <span>{t('banner.developer_mode')}</span>
      {link && may('administer') && (
        <LinkButton size="sm" href="/modules">
          {t('banner.update_see')}
        </LinkButton>
      )}
    </div>
  );
}
