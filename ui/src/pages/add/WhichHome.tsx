// Adding a device in an installation of several homes: which home it is
// for, the home this page shows first. Choosing another opens this page in
// that home, so the pairing window or set-up conversation is that home's
// and what joins goes there. A person with one home sees nothing.
import { useEffect, useState } from 'preact/hooks';
import { api, here, openHome } from '../../api/client';
import type { InstallationHome } from '../../api/types';
import { SelectField } from '../../kit/kit';
import { session, system } from '../../state/system';
import { t } from '../../text/t';

export function WhichHome() {
  const several = (session.value?.homes ?? 1) > 1;
  const [homes, setHomes] = useState<InstallationHome[] | null>(null);
  useEffect(() => {
    if (several) api.installation().then((i) => setHomes(i.homes), () => setHomes(null));
  }, [several]);
  if (!several || !homes || homes.length < 2) return null;
  const current = here?.id ?? system.value?.home ?? session.value?.home ?? '';
  const choose = (id: string) => {
    if (id === current) return;
    const h = homes.find((x) => x.id === id);
    if (!h) return;
    const path = location.pathname;
    if (h.id === session.value?.home) openHome(null, path);
    else openHome({ id: h.id, name: h.name }, path);
  };
  return (
    <div class="which-home">
      <SelectField label={t('add.which_home')} hint={t('add.which_home_hint')} value={current} onValue={choose} options={homes.map((h) => ({ value: h.id, label: h.name }))} />
    </div>
  );
}
