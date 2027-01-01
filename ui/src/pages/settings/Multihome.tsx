// Settings › Homes: for an administrator, the homes on this hub and adding
// another; one's own Multihome switch; for an administrator, a one-time
// code that adds this home to someone's Multihome; and the links other
// homes hold to this one, each of which can be cut. Loaded when shown.
import { useEffect, useState } from 'preact/hooks';
import { api, away } from '../../api/client';
import type { GrantedLink, HomeCode } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Card, Row, SelectField, SwitchRow } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { building, isAdmin, loadPeople, people, session } from '../../state/system';
import { toast } from '../../state/toasts';
import { dateTime, relative } from '../../text/format';
import { t } from '../../text/t';
import { HomesHere } from './HomesHere';
import '../../styles/homes.css';

function Switch() {
  const me = session.value?.person.id;
  const [busy, setBusy] = useState(false);
  const on = !!session.value?.multihome;
  const set = async (v: boolean) => {
    if (!me) return;
    setBusy(true);
    try {
      const r = await api.setMultihome(me, v);
      if (session.value) session.value = { ...session.value, multihome: r.on };
      toast({ tone: 'ok', text: r.on ? t('multihome.turned_on') : t('multihome.turned_off') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('multihome.title')}>
      <SwitchRow label={t('multihome.switch')} hint={t('multihome.switch_hint')} checked={on} disabled={busy} onChange={(v) => void set(v)} />
    </Card>
  );
}

function CodeDialog({ code, onClose }: { code: HomeCode; onClose: () => void }) {
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('multihome.code_title')}
      footer={
        <Button variant="primary" onClick={onClose}>
          {t('common.done')}
        </Button>
      }
    >
      <p class="homes-code">{code.code}</p>
      <p>{t('multihome.code_text', { until: dateTime(code.expires) })}</p>
      <p class="muted small">{t('multihome.code_address', { address: location.origin })}</p>
    </Dialog>
  );
}

function MakeCode() {
  const me = session.value?.person.id ?? '';
  const [person, setPerson] = useState(me);
  const [code, setCode] = useState<HomeCode | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => void loadPeople(), []);
  const make = async () => {
    setBusy(true);
    try {
      setCode(await api.homeCode(person === me ? undefined : person));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const list = (people.value ?? []).filter((p) => p.sign_in !== false && (p.effective ?? p.rights) && !(p.effective ?? p.rights)?.home_network_only);
  return (
    <Card title={t('multihome.code_card')}>
      <p class="muted small">{t('multihome.code_intro')}</p>
      {list.length > 1 && <SelectField label={t('multihome.code_for')} value={person} onValue={setPerson} options={list.map((p) => ({ value: p.id, label: p.name }))} />}
      <div>
        <Button variant="primary" icon="key" busy={busy} onClick={() => void make()}>
          {t('multihome.make_code')}
        </Button>
      </div>
      {code && <CodeDialog code={code} onClose={() => setCode(null)} />}
    </Card>
  );
}

function Granted() {
  const [list, setList] = useState<GrantedLink[] | null>(null);
  const load = () => api.granted().then(setList, () => setList([]));
  useEffect(() => void load(), []);
  const cut = async (g: GrantedLink) => {
    const ok = await confirm({ title: t('multihome.cut_title', { home: g.home }), text: t('multihome.cut_text', { name: g.person_name }), yes: t('multihome.cut'), danger: true });
    if (!ok) return;
    try {
      await api.cutLink(g.id);
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  // Shown only when other homes hold links to this one.
  if (!list?.length) return null;
  return (
    <Card title={t('multihome.granted')}>
      {list?.map((g) => (
        <Row
          key={g.id}
          icon="link"
          title={g.home}
          sub={[t('multihome.acts_as', { name: g.person_name }), g.last_used ? t('multihome.used', { when: relative(g.last_used) }) : t('multihome.added', { when: relative(g.added) })].join(' · ')}
          end={
            <Button size="sm" onClick={() => void cut(g)}>
              {t('multihome.cut')}
            </Button>
          }
        />
      ))}
    </Card>
  );
}

/** Whether Homes on this hub has anything for the person: an administrator's
 * homes, or a home of several whose time zone they may set (`configure` for
 * it, or for its place). */
function homesHere(): boolean {
  if (isAdmin.value) return true;
  const r = session.value?.rights;
  const configures = (x?: string) => x === 'configure' || x === 'administer';
  return ((session.value?.homes ?? 1) > 1 && configures(r?.home)) || Object.values(r?.places ?? {}).some(configures);
}

export function MultihomeSection() {
  return (
    <>
      {homesHere() && !building.value && !away && <HomesHere />}
      <Switch />
      {isAdmin.value && <MakeCode />}
      <Granted />
    </>
  );
}
