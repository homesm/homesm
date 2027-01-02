// A draft of an AI assistant as the editor shows it: who drafted it and why,
// approving it (saving it, a rule switched on) and deleting it. Loaded only
// when a draft is opened, so the editor carries none of it otherwise.
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import type { AutomationEntry, AutomationType } from '../api/types';
import { confirm } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import type { Doc } from './doc';

export interface DraftProps {
  type: AutomationType;
  doc: Doc;
  draft: NonNullable<AutomationEntry['state']['draft']>;
  busy: boolean;
  approve: () => void;
}

export function DraftNote({ type, doc, draft, busy, approve }: DraftProps) {
  const [, go] = useLocation();
  const drop = async () => {
    if (!(await confirm({ title: t('automation.delete_title', { name: doc.name }), yes: t('common.delete'), danger: true }))) return;
    await api.deleteAutomation(type, doc.id).then(
      () => go(`/automation/${type}`),
      (e) => toast({ tone: 'warn', text: errorText(e) }),
    );
  };
  return (
    <div class="notice tone-info" role="status">
      <Icon name="sparkles" />
      <div class="notice-body">
        <strong>{t('ed.drafted', { name: draft.assistant })}</strong>
        <span>{draft.why}</span>
        <div class="cluster">
          <Button size="sm" variant="primary" icon="check" busy={busy} onClick={approve}>
            {t(doc.type === 'rule' ? 'ed.draft_on' : 'ed.draft_keep')}
          </Button>
          <Button size="sm" icon="trash" onClick={drop}>
            {t('common.delete')}
          </Button>
        </div>
      </div>
    </div>
  );
}
