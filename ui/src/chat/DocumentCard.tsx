// A routine, a scene or an automation a message links, as a card below its
// words (Links.tsx): its icon and name, which came with the message, and a
// button that starts a routine or a scene for who may run one, asking first
// when it commands a protected kind, as a button on the home screen does; an
// automation says whether it is on. Pressing the card opens it, as its row on
// the Automation page does. A part of its own, loaded with the first such card.
import { useState } from 'preact/hooks';
import { runFrom } from '../home/act';
import { Button, Row } from '../kit/kit';
import { mayRun } from '../state/run-right';
import { may } from '../state/system';
import { t } from '../text/t';
import type { Part } from './api';
import { DOCUMENTS, type DocumentKind } from './documents';

export function DocumentCard({ p }: { p: Part }) {
  const [busy, setBusy] = useState(false);
  const to = p.to as DocumentKind;
  const id = p.id!;
  const { path, icon } = DOCUMENTS[to];
  const start = async () => {
    setBusy(true);
    await runFrom(to === 'scene' ? { action: 'run', scene: id } : { action: 'run', routine: id });
    setBusy(false);
  };
  const says = to === 'rule' ? t(p.on ? 'automation.on' : 'automation.off') : t(to === 'scene' ? 'cards.scene' : 'cards.routine');
  const run = t(to === 'scene' ? 'automation.apply' : 'automation.run');
  return (
    <div class="chat-device">
      <Row icon={icon} title={p.alt} sub={says} href={`/automation/${path}/${encodeURIComponent(id)}${may('configure') ? '' : '/runs'}`} />
      {to !== 'rule' && mayRun() && (
        <Button size="sm" busy={busy} aria-label={`${run}: ${p.alt}`} onClick={() => void start()}>
          {run}
        </Button>
      )}
    </div>
  );
}
