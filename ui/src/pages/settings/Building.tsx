// A building (docs/contracts/api.md, "A building"). Settings › Advanced ›
// Use for a building: a household's administrator turns the installation
// into a building, saying of each home whether it is a flat or the common
// areas; a building's administrator turns it back while it has one home.
// Settings › The building, in a building: who looks after it and what they
// see, and a pause of this home's rules with the way to resume them; for a
// flat's administrators, what the building made for the flat while it was
// vacant, the flat's own data to take along, and moving out. Loaded when
// shown.
import { useEffect, useState } from 'preact/hooks';
import { exportUrl, historyUrl, moves, packageUrl } from '../../api/building';
import { api, here } from '../../api/client';
import type { Installation, InstallationHome, SetAside } from '../../api/types';
import { confirm, Dialog } from '../../kit/dialog';
import { Button, Card, Row, SelectField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { building, isAdmin, runs, session, system } from '../../state/system';
import { toast } from '../../state/toasts';
import { dateTime, num, relative } from '../../text/format';
import { t } from '../../text/t';
import { MoveOutDialog } from '../MoveOut';

type Kind = 'residence' | 'common';

function KindsDialog({ homes, onClose }: { homes: InstallationHome[]; onClose: () => void }) {
  const [kinds, setKinds] = useState<Record<string, Kind>>(() => Object.fromEntries(homes.map((h) => [h.id, homes.length > 1 && h.first ? 'common' : 'residence'])));
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    setBusy(true);
    try {
      const i = await api.useInstallation({ use: 'building', kinds });
      toast({ tone: 'ok', text: t('building.turned_on', { name: i.name }) });
      // Everyone's rights are memberships now: the page starts again with them.
      location.assign('/');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('building.kinds_title')}
      description={t('building.kinds_text')}
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy}>
            {t('building.use')}
          </Button>
        </>
      }
    >
      {homes.map((h) => (
        <SelectField
          key={h.id}
          label={h.name}
          value={kinds[h.id] ?? 'residence'}
          onValue={(v) => setKinds({ ...kinds, [h.id]: v as Kind })}
          options={[
            { value: 'residence', label: t('building.flat') },
            { value: 'common', label: t('building.common') },
          ]}
        />
      ))}
    </Dialog>
  );
}

/** Settings › Advanced: use this installation for a building, or as a household again. */
export function UseSection() {
  const [inst, setInst] = useState<Installation | null>(null);
  const [asking, setAsking] = useState(false);
  useEffect(() => void api.installation().then(setInst, () => setInst(null)), []);
  if (!inst) return null;
  if (!building.value) {
    if (!isAdmin.value) return null;
    return (
      <Card title={t('building.use_title')}>
        <p class="muted small">{t('building.use_text')}</p>
        <div>
          <Button icon="grid" onClick={() => setAsking(true)}>
            {t('building.use')}
          </Button>
        </div>
        {asking && <KindsDialog homes={inst.homes} onClose={() => setAsking(false)} />}
      </Card>
    );
  }
  const back = async () => {
    const ok = await confirm({ title: t('building.back'), text: t('building.back_text'), yes: t('building.back') });
    if (!ok) return;
    try {
      const i = await api.useInstallation({ use: 'household' });
      toast({ tone: 'ok', text: t('building.back_done', { name: i.name }) });
      location.assign('/');
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card title={t('building.title')}>
      <p class="muted small">{t('building.is_text', { name: inst.name })}</p>
      {runs('administer') && (
        <>
          <p class="muted small">{t('building.back_text')}</p>
          <div>
            <Button disabled={inst.homes.length > 1} onClick={() => void back()}>
              {t('building.back')}
            </Button>
          </div>
        </>
      )}
    </Card>
  );
}

/** What the building made for the flat while it was vacant: taken over or deleted. */
function SetAsideCard() {
  const [list, setList] = useState<SetAside[]>([]);
  const load = () => moves.setAside().then(setList, () => setList([]));
  useEffect(() => void load(), []);
  const act = async (s: SetAside, keep: boolean) => {
    try {
      if (keep) await moves.takeOver(s);
      else await moves.deleteSetAside(s);
      toast({ tone: 'ok', text: keep ? t('building.taken_over') : t('building.deleted') });
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  if (!list.length) return null;
  return (
    <Card title={t('building.set_aside_title')}>
      <p class="muted small">{t('building.set_aside_text')}</p>
      {list.map((s) => (
        <Row
          key={`${s.type}/${s.id}`}
          icon="sparkles"
          title={s.name}
          sub={relative(s.since)}
          end={
            <>
              <Button size="sm" onClick={() => void act(s, true)}>
                {t('building.take_over')}
              </Button>
              <Button size="sm" variant="quiet" icon="trash" onClick={() => void act(s, false)} aria-label={t('building.delete')}>
                {''}
              </Button>
            </>
          }
        />
      ))}
    </Card>
  );
}

/** The flat's own data to take along, and moving out of it. */
function MovingCard({ name, reload }: { name: string; reload: () => void }) {
  const [asking, setAsking] = useState(false);
  const [waiting, setWaiting] = useState<string | null>(null);
  const load = () => moves.check().then((c) => setWaiting(c.at ?? null), () => setWaiting(null));
  useEffect(() => void load(), []);
  return (
    <>
      <Card title={t('building.download_title')}>
        <p class="muted small">{t('building.download_text')}</p>
        <div class="form-actions">
          <a class="btn btn-secondary" href={packageUrl} download>
            {t('move.download_package')}
          </a>
          <a class="btn btn-quiet" href={exportUrl} download>
            {t('building.download')}
          </a>
          <a class="btn btn-quiet" href={historyUrl} download>
            {t('building.download_history')}
          </a>
        </div>
      </Card>
      <Card title={t('building.moving_title')}>
        <p class="muted small">{waiting ? t('building.moving_out', { when: dateTime(waiting) }) : t('building.moving_text')}</p>
        <div>
          <Button icon="logout" onClick={() => setAsking(true)}>
            {t('building.moving_start')}
          </Button>
        </div>
        {asking && (
          <MoveOutDialog
            name={name}
            onClose={() => setAsking(false)}
            onDone={() => {
              void load();
              reload();
            }}
          />
        )}
      </Card>
    </>
  );
}

/** Settings › The building: what its administrators see of this home; its rules paused. */
export function BuildingSection() {
  const [inst, setInst] = useState<Installation | null>(null);
  const load = () => api.installation().then(setInst, () => setInst(null));
  useEffect(() => void load(), []);
  const shown = here?.id ?? system.value?.home ?? session.value?.home;
  const mine = inst?.homes.find((h) => h.id === shown);
  const resume = async () => {
    if (!mine) return;
    try {
      await api.changeInstallationHome(mine.id, { paused: false });
      toast({ tone: 'ok', text: t('building.resumed') });
      void load();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <>
      {runs('see') && (
        <Card title={t('building.title')}>
          <Row icon="grid" title={t('building.pages')} href="/building" />
        </Card>
      )}
      {mine?.paused && (
        <Card title={t('building.paused_short')}>
          <Row icon="pause" title={t('building.paused', { name: mine.paused.by_name ?? '' })} sub={relative(mine.paused.at)} end={isAdmin.value && <Button onClick={() => void resume()}>{t('building.resume')}</Button>} />
        </Card>
      )}
      <Card title={t('building.yours_title')}>
        <p class="muted small">{t('building.yours_text')}</p>
        {mine?.limits && <p class="small">{t('building.usage', { devices: num(mine.devices), dl: num(mine.limits.devices), values: num(mine.values ?? 0), vl: num(mine.limits.values) })}</p>}
      </Card>
      {mine?.kind === 'residence' && isAdmin.value && mine.occupied && (
        <>
          <SetAsideCard />
          <MovingCard name={mine.name} reload={() => void load()} />
        </>
      )}
    </>
  );
}
