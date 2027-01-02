// The role questions waiting for an answer (docs/contracts/api.md, "Asked
// once, never set silently"), one a device and role asked, each one sentence
// with Yes and Not this one (for a meter replaced, Yes and No), naming the
// device and, where the question covers several, its parts: in Settings ›
// Energy, and first on the Energy page's Overview for someone who may
// configure the home. A question answered elsewhere meanwhile (409) is read
// again, so it leaves the list.
import { useState } from 'preact/hooks';
import { ApiError } from '../../../api/client';
import { deviceById } from '../../../home/model';
import { Button } from '../../../kit/kit';
import { errorText } from '../../../state/errors';
import { toast } from '../../../state/toasts';
import { list } from '../../../text/format';
import { partOwnName } from '../../../text/names';
import { t } from '../../../text/t';
import { energySetup, type EnergyRoles, type RoleQuestion } from './api';
import { refName } from './names';
import './questions.css';

export function QuestionList({ roles, onAnswered }: { roles: EnergyRoles; onAnswered: (r: EnergyRoles) => void }) {
  const [busy, setBusy] = useState<string | null>(null);
  const answer = async (q: RoleQuestion, yes: boolean) => {
    setBusy(`${q.device}/${q.ask}/${yes}`);
    try {
      onAnswered(await energySetup.answer(q, yes));
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) energySetup.roles().then(onAnswered, (x) => toast({ tone: 'warn', text: errorText(x) }));
      else toast({ tone: 'danger', text: errorText(e) });
    } finally {
      setBusy(null);
    }
  };
  return (
    <div class="list energy-answers">
      {roles.questions.map((q) => {
        const key = `${q.device}/${q.ask}`;
        const d = deviceById.value.get(q.device);
        // One part (a meter replaced, or a device of one part) is named with its device; several are named under it.
        const one = q.parts.length === 1 || !d;
        const names = d && !one ? list(q.parts.map((id) => d.parts.find((p) => p.id === id)).map((p, i) => (p ? partOwnName(d, p) || d.name : q.parts[i]!))) : '';
        return (
          <div class="row" key={key}>
            <span class="row-text">
              <span class="row-title">{one ? refName({ device: q.device, part: q.parts[0] ?? '' }) : (d?.name ?? q.device)}</span>
              <span class="row-sub">{t(`esetup.ask_${q.ask}`)}</span>
              {names && <span class="row-sub">{t('esetup.ask_parts', { parts: names })}</span>}
            </span>
            <span class="row-end">
              <Button size="sm" variant="primary" busy={busy === `${key}/true`} disabled={!!busy} onClick={() => void answer(q, true)}>
                {t('common.yes')}
              </Button>
              <Button size="sm" busy={busy === `${key}/false`} disabled={!!busy} onClick={() => void answer(q, false)}>
                {q.ask === 'replaced' ? t('common.no') : t('esetup.not_this')}
              </Button>
            </span>
          </div>
        );
      })}
    </div>
  );
}
