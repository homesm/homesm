// The Energy page's first Overview card, for someone who may configure the
// home (energy/slots.tsx): the role questions waiting for an answer, as
// Settings › Energy asks them, with a way there; nothing when none waits. A
// chunk of its own, loaded only for whoever may answer. The page draws its
// cards again for each period it reads, so the roles are read once a minute
// at most (an answer here or in Settings › Energy is taken at once).
import { useEffect, useState } from 'preact/hooks';
import { Link } from 'wouter-preact';
import { Card } from '../kit/kit';
import { t } from '../text/t';
import { energySetup, keptRoles, type EnergyRoles } from '../pages/settings/energySetup/api';
import { QuestionList } from '../pages/settings/energySetup/Questions';
import type { EnergyContext } from './slots';

const MINUTE = 60_000;

export function QuestionsCard({ ctx }: { ctx: EnergyContext }) {
  const [roles, setRoles] = useState<EnergyRoles | null>(() => keptRoles(MINUTE));
  useEffect(() => {
    if (!keptRoles(MINUTE)) energySetup.roles().then(setRoles, () => setRoles(null));
  }, []);
  // An answer that holds none (or a core without roles yet) shows nothing.
  if (!roles?.questions?.length) return null;
  return (
    <Card title={t('esetup.questions')} actions={<Link href="/settings/energy">{t('esetup.open')}</Link>}>
      <QuestionList
        roles={roles}
        onAnswered={(r) => {
          setRoles(r);
          ctx.reload();
        }}
      />
    </Card>
  );
}
