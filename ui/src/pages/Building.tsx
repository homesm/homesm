// Building, for the building's administrators (an installation right): the
// homes with their kind, whether a flat is lived in, its members and
// devices and whether its rules are paused, adding a flat or common areas,
// opening the common areas and a vacant flat, pausing a home's rules,
// renaming and removing a vacant home; what the common areas share with each
// flat; every device as hardware with its
// home; and the people who sign in, with their homes and who runs the
// building. Of a flat that is lived in it shows nothing more
// (docs/contracts/api.md, "A building"). Moving in with an invitation and
// moving out, and the devices that stay with a flat ("Moving in and moving
// out"). A home's own time zone and location (settings/HomeTime.tsx).
// Loaded when first shown.
import { useEffect, useState } from 'preact/hooks';
import { moves } from '../api/building';
import { api, ApiError, here, openHome } from '../api/client';
import { qrOf } from '../api/qr';
import type { Grant, Installation, InstallationDevice, InstallationHome, InstallationPerson, Invitation, Right } from '../api/types';
import { confirm, Dialog } from '../kit/dialog';
import { Button, Card, Empty, PageHead, Row, SelectField, Spinner, Switch, SwitchRow, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { runs, session } from '../state/system';
import { toast } from '../state/toasts';
import { dateTime, num, relative } from '../text/format';
import { t } from '../text/t';
import { RIGHTS } from './access';
import { MoveOutDialog } from './MoveOut';
import { HomeTimeDialog, hasTime, ownTime } from './settings/HomeTime';
import './step.css';

type Kind = 'residence' | 'common';

function AddDialog({ onClose, onAdded }: { onClose: () => void; onAdded: () => void }) {
  const [name, setName] = useState('');
  const [kind, setKind] = useState<Kind>('residence');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const h = await api.addInstallationHome(name.trim(), kind);
      toast({ tone: 'ok', text: t('here.added', { name: h.name }) });
      onAdded();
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
      title={t('building.add')}
      size="sm"
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
            {t('building.add')}
          </Button>
        </>
      }
    >
      <TextField label={t('here.name')} value={name} onValue={setName} maxLength={60} autoFocus required error={error} />
      <SelectField
        label={t('building.kind')}
        value={kind}
        onValue={(v) => setKind(v as Kind)}
        options={[
          { value: 'residence', label: t('building.flat') },
          { value: 'common', label: t('building.common') },
        ]}
      />
    </Dialog>
  );
}

/** Move in…: an invitation for the person who moves into a flat, its code and QR code shown once, and those waiting. */
function InviteDialog({ home, onClose }: { home: InstallationHome; onClose: () => void }) {
  const [name, setName] = useState('');
  const [made, setMade] = useState<Invitation | null>(null);
  const [qr, setQr] = useState<string | null>(null);
  const [waiting, setWaiting] = useState<Invitation[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const load = () => moves.invitations(home.id).then(setWaiting, () => setWaiting([]));
  useEffect(() => void load(), [home.id]);
  useEffect(() => () => void (qr && URL.revokeObjectURL(qr)), [qr]);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const i = await moves.invite(home.id, name.trim());
      setMade(i);
      if (i.code) qrOf(`${location.origin}/move-in?code=${i.code}`).then(setQr, () => setQr(null));
      void load();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const withdraw = async (i: Invitation) => {
    try {
      await moves.withdrawInvitation(i.id);
      toast({ tone: 'ok', text: t('building.withdrawn') });
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('building.move_in_title', { name: home.name })}
      description={made ? undefined : t('building.move_in_text')}
      onSubmit={() => void (made ? onClose() : submit())}
      footer={
        made ? (
          <Button type="submit" variant="primary">
            {t('common.done')}
          </Button>
        ) : (
          <>
            <Button onClick={onClose}>{t('common.cancel')}</Button>
            <Button type="submit" variant="primary" busy={busy} disabled={!name.trim()}>
              {t('building.invite')}
            </Button>
          </>
        )
      }
    >
      {made ? (
        <>
          <p class="small">{t('building.code_text', { date: dateTime(made.expires) })}</p>
          <p class="homes-code">{made.code}</p>
          {qr && (
            <div class="step-qr-code">
              <img src={qr} alt={t('building.code_title')} />
            </div>
          )}
        </>
      ) : (
        <TextField label={t('building.resident_name')} value={name} onValue={setName} maxLength={60} autoFocus required error={error} />
      )}
      {waiting.length > 0 && (
        <>
          <p class="small">
            <strong>{t('building.waiting')}</strong>
          </p>
          {waiting.map((i) => (
            <Row
              key={i.id}
              icon="key"
              title={i.name}
              sub={dateTime(i.expires)}
              end={
                <Button size="sm" variant="quiet" onClick={() => void withdraw(i)}>
                  {t('building.withdraw')}
                </Button>
              }
            />
          ))}
        </>
      )}
    </Dialog>
  );
}

/** A flat's limits of devices and values, within the installation's. */
function LimitsDialog({ home, onClose, onDone }: { home: InstallationHome; onClose: () => void; onDone: () => void }) {
  const [devices, setDevices] = useState(String(home.limits?.devices ?? 100));
  const [values, setValues] = useState(String(home.limits?.values ?? 1000));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.changeInstallationHome(home.id, { limits: { devices: Number(devices), values: Number(values) } });
      onDone();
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
      title={t('building.limits_title', { name: home.name })}
      description={t('building.limits_text')}
      size="sm"
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('building.limit_devices')} type="number" min={1} max={1000} value={devices} onValue={setDevices} required />
      <TextField label={t('building.limit_values')} type="number" min={1} max={5000} value={values} onValue={setValues} required error={error} />
    </Dialog>
  );
}

/** Opens a home of the building in this tab. */
function open(h: InstallationHome) {
  if (h.id === session.value?.home) openHome(null, '/');
  else openHome({ id: h.id, name: h.name }, '/');
}

function HomesCard({ inst, reload }: { inst: Installation; reload: () => void }) {
  const [adding, setAdding] = useState(false);
  const [inviting, setInviting] = useState<InstallationHome | null>(null);
  const [leaving, setLeaving] = useState<InstallationHome | null>(null);
  const [limiting, setLimiting] = useState<InstallationHome | null>(null);
  const [timing, setTiming] = useState<InstallationHome | null>(null);
  const first = inst.homes.find((h) => h.first);
  const pause = async (h: InstallationHome, paused: boolean) => {
    if (paused) {
      const ok = await confirm({ title: t('building.pause_title', { name: h.name }), text: t('building.pause_text'), yes: t('building.pause') });
      if (!ok) return;
    }
    try {
      await api.changeInstallationHome(h.id, { paused });
      toast({ tone: 'ok', text: paused ? t('building.paused_done', { name: h.name }) : t('building.resumed') });
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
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
      if (h.id === here?.id) openHome(null, '/building');
      else reload();
    } catch (e) {
      // A home that keeps chat: its chat is erased first, with its 7 days (A75).
      toast({ tone: 'warn', text: e instanceof ApiError && e.field === '/chat' ? t('here.remove_chat', { name: h.name }) : errorText(e) });
    }
  };
  return (
    <Card title={t('building.homes')}>
      {inst.homes.map((h) => {
        const sub = [
          t(h.kind === 'common' ? 'building.common' : 'building.flat'),
          h.kind !== 'common' ? t(h.occupied ? 'building.occupied' : 'building.vacant') : null,
          t('building.members', { count: h.members ?? 0 }),
          h.limits ? t('building.usage', { devices: num(h.devices), dl: num(h.limits.devices), values: num(h.values ?? 0), vl: num(h.limits.values) }) : t('building.device_count', { count: h.devices }),
          h.paused ? `${t('building.paused_short')} ${relative(h.paused.at)}` : null,
          ownTime(h),
        ].filter(Boolean);
        return (
          <Row
            key={h.id}
            icon={h.kind === 'common' ? 'door' : 'home'}
            title={h.name}
            sub={sub.join(' · ')}
            tone={h.paused ? 'warn' : undefined}
            end={
              <>
                {h.open && (
                  <Button size="sm" onClick={() => open(h)}>
                    {t('homes.open')}
                  </Button>
                )}
                {runs('administer') && h.kind === 'residence' && (
                  <Button size="sm" variant="quiet" icon="key" onClick={() => setInviting(h)}>
                    {t('building.move_in')}
                  </Button>
                )}
                {runs('administer') && h.limits && (
                  <Button size="sm" variant="quiet" icon="sliders" onClick={() => setLimiting(h)}>
                    {t('building.limits')}
                  </Button>
                )}
                {runs('administer') && h.occupied && (
                  <Button size="sm" variant="quiet" icon="logout" onClick={() => setLeaving(h)}>
                    {t('building.move_out')}
                  </Button>
                )}
                {runs('configure') && hasTime(h) && (
                  <Button size="sm" variant="quiet" icon="clock" onClick={() => setTiming(h)}>
                    {t('hometime.button')}
                  </Button>
                )}
                {runs('configure') && (
                  <Button size="sm" variant="quiet" icon={h.paused ? 'play' : 'pause'} onClick={() => void pause(h, !h.paused)}>
                    {h.paused ? t('building.resume') : t('building.pause')}
                  </Button>
                )}
                {runs('administer') && !h.first && !h.occupied && (
                  <Button size="sm" variant="quiet" icon="trash" onClick={() => void remove(h)} aria-label={t('here.remove_title', { name: h.name })}>
                    {''}
                  </Button>
                )}
              </>
            }
          />
        );
      })}
      {runs('administer') && (
        <div>
          <Button icon="plus" onClick={() => setAdding(true)}>
            {t('building.add')}
          </Button>
        </div>
      )}
      {adding && <AddDialog onClose={() => setAdding(false)} onAdded={reload} />}
      {inviting && <InviteDialog home={inviting} onClose={() => setInviting(null)} />}
      {timing && first && <HomeTimeDialog home={timing} first={first} onClose={() => setTiming(null)} onDone={reload} />}
      {limiting && <LimitsDialog home={limiting} onClose={() => setLimiting(null)} onDone={reload} />}
      {leaving && <MoveOutDialog home={leaving.id} name={leaving.name} onClose={() => setLeaving(null)} onDone={reload} />}
    </Card>
  );
}

/** Every device as hardware; a flat's may be marked to stay with it. */
function DevicesCard({ homes, flats, list, reload }: { homes: Map<string, string>; flats: Set<string>; list: InstallationDevice[] | null; reload: () => void }) {
  const fixture = async (d: InstallationDevice, on: boolean) => {
    try {
      await moves.fixture(d.id, on);
      reload();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  if (!list) return <Spinner />;
  return (
    <Card title={t('building.devices')}>
      {list.map((d) => (
        <Row
          key={d.id}
          icon={d.availability === 'offline' ? 'warn' : 'plug'}
          tone={d.availability === 'offline' || d.battery_low ? 'warn' : undefined}
          title={d.name}
          sub={[homes.get(d.home) ?? t('building.no_home'), [d.maker, d.model].filter(Boolean).join(' '), d.battery !== undefined ? `${Math.round(d.battery)} %` : null].filter(Boolean).join(' · ')}
          end={flats.has(d.home) && runs('configure') && <Switch label={t('building.fixture')} size="sm" checked={!!d.fixture} onChange={(on) => void fixture(d, on)} />}
        />
      ))}
    </Card>
  );
}

function PeopleCard() {
  const [list, setList] = useState<InstallationPerson[] | null>(null);
  const load = () => api.installationPeople().then(setList, () => setList([]));
  useEffect(() => void load(), []);
  const set = async (p: InstallationPerson, r: Right) => {
    try {
      await api.setInstallationRight(p.id, r);
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  if (!list) return <Spinner />;
  return (
    <Card title={t('building.people')}>
      {list.map((p) => (
        <Row
          key={p.id}
          icon="user"
          title={p.name}
          sub={p.homes.map((h) => h.name).join(', ') || t('building.no_home')}
          end={
            runs('administer') ? (
              <SelectField label={t('building.runs')} value={p.installation ?? 'none'} onValue={(v) => void set(p, v as Right)} options={RIGHTS.filter((r) => r !== 'control').map((r) => ({ value: r, label: t(`right.${r}`) }))} />
            ) : (
              p.installation && <span class="muted small">{t(`right.${p.installation}`)}</span>
            )
          }
        />
      ))}
    </Card>
  );
}

function ShareDialog({ inst, devices, onClose, onDone }: { inst: Installation; devices: InstallationDevice[]; onClose: () => void; onDone: () => void }) {
  const common = new Set(inst.homes.filter((h) => h.kind === 'common').map((h) => h.id));
  const flats = inst.homes.filter((h) => h.kind !== 'common');
  const shareable = devices.filter((d) => common.has(d.home));
  const [device, setDevice] = useState(shareable[0]?.id ?? '');
  const [to, setTo] = useState(flats[0]?.id ?? '');
  const [right, setRight] = useState<'see' | 'control'>('see');
  const [protectedKinds, setProtected] = useState(false);
  const [history, setHistory] = useState(false);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    const home = shareable.find((d) => d.id === device)?.home;
    if (!home || !to) return;
    setBusy(true);
    try {
      await api.addGrant({ home, to, device, right, protected_kinds: protectedKinds, history });
      toast({ tone: 'ok', text: t('building.shared_done') });
      onDone();
      onClose();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('building.share')}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!device || !to}>
            {t('building.share')}
          </Button>
        </>
      }
    >
      <SelectField label={t('building.share_device')} value={device} onValue={setDevice} options={shareable.map((d) => ({ value: d.id, label: d.name }))} />
      <SelectField label={t('building.share_flat')} value={to} onValue={setTo} options={flats.map((h) => ({ value: h.id, label: h.name }))} />
      <SelectField label={t('building.share_right')} value={right} onValue={(v) => setRight(v as 'see' | 'control')} options={(['see', 'control'] as const).map((r) => ({ value: r, label: t(`right.${r}`) }))} />
      <SwitchRow label={t('building.protected')} checked={protectedKinds} onChange={setProtected} />
      <SwitchRow label={t('building.history')} checked={history} onChange={setHistory} />
    </Dialog>
  );
}

/** What the common areas share with the flats. */
function SharedCard({ inst, devices }: { inst: Installation; devices: InstallationDevice[] }) {
  const [list, setList] = useState<Grant[] | null>(null);
  const [adding, setAdding] = useState(false);
  const load = () => api.grants().then(setList, () => setList([]));
  useEffect(() => void load(), []);
  const names = new Map(inst.homes.map((h) => [h.id, h.name]));
  const deviceNames = new Map(devices.map((d) => [d.id, d.name]));
  const remove = async (g: Grant) => {
    try {
      await api.removeGrant(g.id);
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  const can = runs('configure') && inst.homes.some((h) => h.kind === 'common') && inst.homes.some((h) => h.kind !== 'common');
  if (!list) return <Spinner />;
  if (!list.length && !can) return null;
  return (
    <Card title={t('building.shared')}>
      {list.map((g) => (
        <Row
          key={g.id}
          icon="link"
          title={(g.device ? deviceNames.get(g.device) : names.get(g.place ?? '')) ?? g.device ?? g.place ?? ''}
          sub={[names.get(g.to), t(`right.${g.right}`), g.protected_kinds ? t('building.protected') : null, g.history ? t('building.history') : null].filter(Boolean).join(' · ')}
          end={
            runs('configure') && (
              <Button size="sm" variant="quiet" icon="trash" onClick={() => void remove(g)} aria-label={t('building.unshare')}>
                {''}
              </Button>
            )
          }
        />
      ))}
      {can && (
        <div>
          <Button icon="plus" onClick={() => setAdding(true)}>
            {t('building.share')}
          </Button>
        </div>
      )}
      {adding && <ShareDialog inst={inst} devices={devices} onClose={() => setAdding(false)} onDone={() => void load()} />}
    </Card>
  );
}

export function BuildingPage() {
  const [devices, setDevices] = useState<InstallationDevice[] | null>(null);
  const loadDevices = () => api.installationDevices().then(setDevices, () => setDevices([]));
  useEffect(() => void loadDevices(), []);
  const [inst, setInst] = useState<Installation | null>(null);
  const load = () => api.installation().then(setInst, () => setInst(null));
  useEffect(() => void load(), []);
  if (!runs('see')) return <Empty icon="grid" title={t('nav.building')} />;
  if (!inst) return <Spinner />;
  const names = new Map(inst.homes.map((h) => [h.id, h.name]));
  const flats = new Set(inst.homes.filter((h) => h.kind === 'residence').map((h) => h.id));
  return (
    <div class="page">
      <PageHead title={inst.name} sub={t('nav.building')} />
      <div class="stack">
        <HomesCard inst={inst} reload={() => void load()} />
        <SharedCard inst={inst} devices={devices ?? []} />
        <DevicesCard homes={names} flats={flats} list={devices} reload={() => void loadDevices()} />
        <PeopleCard />
      </div>
    </div>
  );
}
