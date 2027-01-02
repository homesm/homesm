// Settings › Connection, for whoever administers the installation: what runs
// beside HomeSM on its machine (docs/contracts/api.md, "Behind a web
// server" and "The machine's own page"). A switch for a web server that
// passes visitors on to HomeSM, and the name and address of the machine's
// own page, the button the menu shows (shell/OwnPage.tsx). What was given
// when HomeSM was started is shown and not changed here. Away through Remote
// Link or a tunnel the button is not there, and the settings are.
import { useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { SystemSettings } from '../../api/types';
import { Icon } from '../../kit/icons';
import { Button, Card, SwitchRow, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { ownPage } from '../../shell/OwnPage';
import { setSystem, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';

/** Characters of the button's name and of its address, as the core takes them. */
const NAME = 30;
const ADDRESS = 200;

export function BesideSection() {
  const s = system.value;
  const page = s?.own_page;
  const [name, setName] = useState(page?.name ?? '');
  const [address, setAddress] = useState(page?.address ?? '');
  const [busy, setBusy] = useState(false);
  // Only an administrator of the installation is told.
  if (s?.behind_web_server === undefined) return null;
  const given = s.given_at_start ?? [];
  const save = async (body: SystemSettings) => {
    setBusy(true);
    try {
      const now = await api.patchSystem(body);
      setSystem(now);
      if ('own_page' in body) {
        setName(now.own_page?.name ?? '');
        setAddress(now.own_page?.address ?? '');
      }
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
    setBusy(false);
  };
  const open = ownPage();
  const same = name.trim() === (page?.name ?? '') && address.trim() === (page?.address ?? '');
  return (
    <>
      <Card>
        <SwitchRow
          label={t('beside.server')}
          hint={t('beside.server_text')}
          checked={s.behind_web_server}
          onChange={(on) => void save({ behind_web_server: on })}
          disabled={busy || given.includes('behind_web_server')}
        />
        {given.includes('behind_web_server') && <p class="muted small">{t('beside.given')}</p>}
      </Card>
      <Card title={t('beside.page')}>
        <p class="muted small">{t('beside.page_text')}</p>
        {given.includes('own_page') ? (
          <p class="muted small">{t('beside.given')}</p>
        ) : (
          <form
            class="stack"
            onSubmit={(e) => {
              e.preventDefault();
              void save({ own_page: { name: name.trim(), address: address.trim() } });
            }}
          >
            <TextField label={t('beside.page_name')} value={name} onValue={setName} maxLength={NAME} />
            <TextField
              label={t('beside.page_address')}
              hint={t('beside.page_hint', { port: '8088', address: 'http://nas.local:5000' })}
              value={address}
              onValue={setAddress}
              maxLength={ADDRESS}
              autocapitalize="off"
              autocomplete="off"
              spellcheck={false}
            />
            <div class="form-actions">
              <Button type="submit" variant="primary" busy={busy} disabled={same || !name.trim() || !address.trim()}>
                {t('common.save')}
              </Button>
              {page && (
                <Button disabled={busy} onClick={() => void save({ own_page: null })}>
                  {t('common.remove')}
                </Button>
              )}
            </div>
          </form>
        )}
        {open && (
          <div class="cluster">
            <a class="btn btn-secondary" href={open.href} target="_blank" rel="noopener noreferrer">
              <Icon name="external" size={18} />
              <span class="btn-label">{t('beside.open', { name: open.name })}</span>
            </a>
          </div>
        )}
      </Card>
    </>
  );
}
