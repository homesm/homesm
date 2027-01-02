// "Undo" after a change. Every answer that made a change which can be undone
// names it (X-Change); the confirming toast, or one of its own, offers to
// undo it, and an undo offers to undo the undo. Settings → History lists
// the rest.
import { api, whenChanged } from '../api/client';
import type { Change } from '../api/types';
import { t } from '../text/t';
import { errorText } from './errors';
import { offerUndo, toast } from './toasts';

const undone: ((c: Change) => void)[] = [];
/** Called after an undo with the undo's own change, so what shows the subject reads it again. */
export function whenUndone(f: (c: Change) => void) {
  undone.push(f);
}

export async function undo(id: string): Promise<boolean> {
  try {
    const c = await api.undoChange(id);
    for (const f of undone) f(c);
    toast({ tone: 'ok', text: t('changes.undone') });
    return true;
  } catch (e) {
    toast({ tone: 'warn', text: errorText(e) });
    return false;
  }
}

whenChanged((id) => offerUndo({ label: t('common.undo'), run: () => undo(id) }, () => ({ tone: 'ok', text: t('changes.saved') })));
