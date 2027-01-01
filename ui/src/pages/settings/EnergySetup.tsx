// Settings › Energy, for someone who may configure the home (docs/development/
// ui.md, "Energy"; loaded when the section is shown): first the home's energy
// switch (docs/contracts/api.md, "Energy is a switch"): while it is off, what
// Energy does with Turn on for an administrator of the home (energy/off.tsx)
// and nothing else, since nothing of energy runs; while it is on, for an
// administrator, the switch, turned off after saying what stops and that the
// data is kept. Then, while it is on, the role questions
// waiting for an answer, the meters and their roles with the parts found and
// not used and replacing a meter, bringing in a meter's history from a file
// (a chunk of its own, loaded when opened), the prices of each medium with
// the home's currency, and what comes with later steps.
import { useEffect, useState } from 'preact/hooks';
import { lazyPart } from '../../kit/lazy';
import { confirm } from '../../kit/dialog';
import { Button, Card, Spinner, SwitchRow } from '../../kit/kit';
import { EnergyOff, turnEnergy } from '../../energy/off';
import { errorText } from '../../state/errors';
import { useTopics } from '../../state/live';
import { energyOn, may } from '../../state/system';
import { t } from '../../text/t';
import { energySetup, type EnergyRoles } from './energySetup/api';
import { QuestionList } from './energySetup/Questions';
import { FoundCard, ReplaceCard, RolesCard } from './energySetup/Roles';
import { TariffsCard } from './energySetup/Tariffs';
import './energySetup/setup.css';

/** Bring in history: loaded when opened. */
const BringIn = lazyPart(() => import('./energySetup/BringIn').then((m) => m.BringIn));

/** A meter's hours from before HomeSM counted it, from a file: the card, and what it loads when opened. */
function HistoryCard({ roles }: { roles: EnergyRoles | null }) {
  const [open, setOpen] = useState(false);
  return (
    <Card title={t('ehist.title')}>
      <div class="stack-sm">
        <p class="muted small">{t('ehist.intro')}</p>
        {open ? (
          <BringIn roles={roles} />
        ) : (
          <div>
            <Button icon="plus" onClick={() => setOpen(true)}>
              {t('ehist.open')}
            </Button>
          </div>
        )}
      </div>
    </Card>
  );
}

/** The home's energy switch: while off, what Energy does and Turn on; while on, the switch for an administrator of the home, nothing for anyone else. */
function EnergySwitch() {
  const [busy, setBusy] = useState(false);
  if (!energyOn.value) return <EnergyOff />;
  if (!may('administer')) return null;
  const off = async () => {
    if (!(await confirm({ title: t('esetup.off_title'), text: t('esetup.off_text'), yes: t('esetup.off_yes') }))) return;
    setBusy(true);
    await turnEnergy(false);
    setBusy(false);
  };
  return (
    <Card title={t('settings.energy')}>
      <SwitchRow label={t('esetup.on')} hint={t('esetup.on_hint')} checked onChange={(v) => !v && !busy && void off()} disabled={busy} />
    </Card>
  );
}

export function EnergySetupSection() {
  return (
    <div class="stack energy-setup">
      <EnergySwitch />
      {energyOn.value && <Setup />}
    </div>
  );
}

/** What is set while energy is on: the questions, the meters and their roles, their history, the prices. */
function Setup() {
  useTopics('devices');
  const [roles, setRoles] = useState<EnergyRoles | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const load = () => {
    setFailed(null);
    energySetup.roles().then(setRoles, (e) => setFailed(errorText(e)));
  };
  useEffect(load, []);
  return (
    <>
      {roles && roles.questions.length > 0 && (
        <Card title={t('esetup.questions')}>
          <QuestionList roles={roles} onAnswered={setRoles} />
        </Card>
      )}
      {roles ? (
        <>
          <RolesCard roles={roles} onRoles={setRoles} />
          <FoundCard roles={roles} onRoles={setRoles} />
          <ReplaceCard roles={roles} onRoles={setRoles} />
          <HistoryCard roles={roles} />
        </>
      ) : (
        <Card title={t('esetup.meters')}>
          {failed ? (
            <p class="field-error" role="alert">
              {failed} <Button size="sm" variant="quiet" onClick={load}>{t('common.try_again')}</Button>
            </p>
          ) : (
            <Spinner />
          )}
        </Card>
      )}
      <TariffsCard roles={roles} />
      <Card title={t('esetup.later')}>
        <ul class="small muted energy-later">
          <li>{t('esetup.later_fuse')}</li>
          <li>{t('esetup.later_battery')}</li>
        </ul>
      </Card>
    </>
  );
}
