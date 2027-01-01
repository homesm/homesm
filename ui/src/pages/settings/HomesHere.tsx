// Settings › Homes › Homes on this hub: for an administrator the homes of
// this installation with their devices, adding another (a garden flat, a
// cottage on the same plot), renaming one and removing one that holds no
// devices; for anyone who may configure a home other than the first, that
// home's own time zone and location (HomeTime.tsx), as the API lets them.
// With one home it is only an administrator's way to add a second. Loaded
// with the Homes section.
import { useEffect, useState } from 'preact/hooks';
import { api, ApiError, here, openHome } from '../../api/client';
import type { InstallationHome } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Card, Row, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { isAdmin, may, session, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import { HomeTimeDialog, hasTime, ownTime } from './HomeTime';
import { lazyPart } from '../../kit/lazy';

/** Moving a home to another hub: loaded when opened. */
const MoveAwayDialog = lazyPart(() => import('./Moving').then((m) => m.MoveAwayDialog));

/** The home this page shows: another of this installation, or the one plain paths answer for. */
const shownHome = () => here?.id ?? system.value?.home ?? session.value?.home;

/** Opens a home of this installation in this tab. */
function openLocal(h: InstallationHome) {
  if (h.id === session.value?.home) openHome(null, '/');
  else openHome({ id: h.id, name: h.name }, '/');
}

function NameDialog({ title, text, start, yes, onClose, onName }: { title: string; text?: string; start: string; yes: string; onClose: () => void; onName: (n: string) => Promise<void> }) {
  const [name, setName] = useState(start);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await onName(name.trim());
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={title}
      description={text}
      size="sm"
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim() || name.trim() === start}>
            {yes}
          </Button>
        </>
      }
    >
      <TextField label={t('here.name')} value={name} onValue={setName} maxLength={60} autoFocus required error={error} />
    </Dialog>
  );
}

export function HomesHere() {
  const [homes, setHomes] = useState<InstallationHome[] | null>(null);
  const [adding, setAdding] = useState(false);
  const [renaming, setRenaming] = useState<InstallationHome | null>(null);
  const [moving, setMoving] = useState<InstallationHome | null>(null);
  const [timing, setTiming] = useState<InstallationHome | null>(null);
  const load = () =>
    api.installation().then(
      (i) => setHomes(i.homes),
      () => setHomes([]),
    );
  useEffect(() => void load(), []);
  const remove = async (h: InstallationHome) => {
    if (h.devices > 0) {
      toast({ tone: 'info', text: t('here.remove_devices') });
      return;
    }
    const ok = await confirm({ title: t('here.remove_title', { name: h.name }), text: t('here.remove_text'), yes: t('here.remove'), danger: true });
    if (!ok) return;
    try {
      await api.removeInstallationHome(h.id);
      toast({ tone: 'ok', text: t('here.removed', { name: h.name }) });
      // A tab that showed it goes back to the home plain paths answer for.
      if (h.id === here?.id) openHome(null, '/');
      else void load();
    } catch (e) {
      // A home that keeps chat: its chat is erased first, with its 7 days (A75).
      toast({ tone: 'warn', text: e instanceof ApiError && e.field === '/chat' ? t('here.remove_chat', { name: h.name }) : errorText(e) });
    }
  };
  // Several homes in the installation, though the person may open fewer.
  const several = (homes?.length ?? 0) > 1 || !!homes?.some((h) => h.effective);
  const current = shownHome();
  const first = homes?.find((h) => h.first);
  const admin = isAdmin.value;
  /** Whether the person may set this home's own time zone and location: `configure` for it. */
  const sets = (h: InstallationHome) => hasTime(h) && may('configure', { place: h.id });
  // Someone who is no administrator sees this only to set a home's time.
  if (!admin && !homes?.some(sets)) return null;
  return (
    <Card title={t('here.title')} class="homes-here">
      {!several && admin && <p class="muted small">{t('here.intro')}</p>}
      {several &&
        homes?.map((h) => (
          <Row
            key={h.id}
            icon="home"
            title={h.name}
            sub={[h.first ? t('here.first') : null, t('here.devices', { count: h.devices }), ownTime(h)].filter(Boolean).join(' · ')}
            end={
              <>
                {h.id !== current && (
                  <Button size="sm" onClick={() => openLocal(h)}>
                    {t('homes.open')}
                  </Button>
                )}
                {admin && (
                  <Button size="sm" variant="quiet" icon="pencil" onClick={() => setRenaming(h)}>
                    {t('common.rename')}
                  </Button>
                )}
                {sets(h) && (
                  <Button size="sm" variant="quiet" icon="clock" onClick={() => setTiming(h)}>
                    {t('hometime.button')}
                  </Button>
                )}
                {admin && !h.first && (
                  <Button size="sm" variant="quiet" icon="logout" onClick={() => setMoving(h)}>
                    {t('move.move')}
                  </Button>
                )}
                {admin && !h.first && (
                  <Button size="sm" variant="quiet" icon="trash" onClick={() => void remove(h)} aria-label={t('here.remove_title', { name: h.name })}>
                    {''}
                  </Button>
                )}
              </>
            }
          />
        ))}
      {admin && (
        <div>
          <Button variant={several ? 'secondary' : 'primary'} icon="plus" onClick={() => setAdding(true)}>
            {t('here.add')}
          </Button>
        </div>
      )}
      {adding && (
        <NameDialog
          title={t('here.add')}
          text={t('here.add_text')}
          start=""
          yes={t('here.add')}
          onClose={() => setAdding(false)}
          onName={async (name) => {
            const h = await api.addInstallationHome(name);
            toast({ tone: 'ok', text: t('here.added', { name: h.name }) });
            // The new home opens, empty, in this tab.
            openHome({ id: h.id, name: h.name }, '/');
          }}
        />
      )}
      {moving && (
        <MoveAwayDialog
          home={moving}
          onClose={() => setMoving(null)}
          onDone={() => {
            // A tab that showed it goes back to the home plain paths answer for.
            if (moving.id === here?.id) openHome(null, '/');
            else void load();
          }}
        />
      )}
      {timing && first && <HomeTimeDialog home={timing} first={first} onClose={() => setTiming(null)} onDone={() => void load()} />}
      {renaming && (
        <NameDialog
          title={t('here.rename_title', { name: renaming.name })}
          start={renaming.name}
          yes={t('common.rename')}
          onClose={() => setRenaming(null)}
          onName={async (name) => {
            await api.renameInstallationHome(renaming.id, name);
            void load();
            if (renaming.id === current) location.reload();
          }}
        />
      )}
    </Card>
  );
}
