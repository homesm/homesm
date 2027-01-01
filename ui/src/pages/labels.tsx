// Labels from the Automations list: a document's labels set from its row,
// and a new label put on several documents at once. The same rules as in the
// editor: at most 8 on a document, each 1 to 32 characters, there once in any
// case.
import { useState } from 'preact/hooks';
import { api } from '../api/client';
import type { AutomationType } from '../api/types';
import { Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, IconButton, Pill, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { t } from '../text/t';

/** At most this many labels on a document (rules.md). */
export const MAX_LABELS = 8;

export type Labelled = { id: string; name: string; labels?: string[]; [k: string]: unknown };

const has = (list: string[], l: string) => list.some((x) => x.toLocaleLowerCase() === l.trim().toLocaleLowerCase());
const fault = (l: string) => (l.trim().length >= 1 && l.trim().length <= 32 ? null : t('ed.label_rule'));

/** Saves a document with these labels (none: the field left out). */
async function save(type: AutomationType, doc: Labelled, labels: string[]) {
  const { labels: _old, ...rest } = doc;
  await api.saveAutomation(type, doc.id, labels.length ? { ...rest, labels } : rest);
}

/** One document's labels: remove one, add one in use, or a new one. */
export function LabelsDialog({ type, doc, known, onClose, onSaved }: { type: AutomationType; doc: Labelled; known: string[]; onClose: () => void; onSaved: () => void }) {
  const [mine, setMine] = useState<string[]>(doc.labels ?? []);
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const full = mine.length >= MAX_LABELS;
  const others = known.filter((l) => !has(mine, l));
  const problem = !text.trim() ? null : (fault(text) ?? (has(mine, text) ? t('automation.label_there') : null));
  const ready = !!text.trim() && !problem && !full;
  const add = (l: string) => {
    if (full || has(mine, l) || fault(l)) return;
    setMine([...mine, l.trim()]);
    setText('');
  };
  const submit = async () => {
    setBusy(true);
    try {
      // A new label typed but not added yet goes with it.
      await save(type, doc, ready ? [...mine, text.trim()] : mine);
      onSaved();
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
      title={t('automation.labels_of', { name: doc.name })}
      onSubmit={submit}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <p class="muted small">{t('ed.labels_hint')}</p>
      <div class="cluster">
        {mine.length ? (
          mine.map((l) => (
            <span class="cluster label-on" key={l}>
              <Pill icon="hash">{l}</Pill>
              <IconButton icon="x" size="sm" label={t('automation.label_remove', { label: l })} onClick={() => setMine(mine.filter((x) => x !== l))} />
            </span>
          ))
        ) : (
          <span class="muted">{t('automation.labels_none')}</span>
        )}
      </div>
      {full ? (
        <p class="muted small">{t('automation.labels_full', { count: MAX_LABELS })}</p>
      ) : (
        <>
          {others.length > 0 && (
            <div class="stack-sm">
              <span class="small">{t('automation.labels_in_use')}</span>
              <div class="cluster">
                {others.map((l) => (
                  <button type="button" class="chip" key={l} onClick={() => add(l)}>
                    <Icon name="plus" size={14} />
                    {l}
                  </button>
                ))}
              </div>
            </div>
          )}
          <div class="label-new">
            <TextField
              label={t('ed.label_new')}
              value={text}
              onValue={setText}
              hint={t('ed.label_rule')}
              error={problem}
              maxLength={32}
              onKeyDown={(e: KeyboardEvent) => {
                if (e.key !== 'Enter') return;
                e.preventDefault();
                if (ready) add(text);
              }}
            />
            <Button icon="plus" onClick={() => add(text)} disabled={!ready}>
              {t('common.add')}
            </Button>
          </div>
        </>
      )}
    </Dialog>
  );
}

/** A new label, put on the documents chosen from the list. */
export function NewLabelDialog({ type, docs, onClose, onSaved }: { type: AutomationType; docs: Labelled[]; onClose: () => void; onSaved: () => void }) {
  const [name, setName] = useState('');
  const [chosen, setChosen] = useState<ReadonlySet<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const problem = name.trim() ? fault(name) : null;
  const submit = async () => {
    const l = name.trim();
    if (!l || problem || !chosen.size) return;
    setBusy(true);
    let failed: unknown;
    for (const d of docs) {
      const mine = d.labels ?? [];
      if (!chosen.has(d.id) || has(mine, l) || mine.length >= MAX_LABELS) continue;
      try {
        await save(type, d, [...mine, l]);
      } catch (e) {
        failed = e;
      }
    }
    setBusy(false);
    onSaved();
    if (failed) toast({ tone: 'warn', text: errorText(failed) });
    else onClose();
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('automation.label_new_title')}
      onSubmit={submit}
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button type="submit" variant="primary" busy={busy} disabled={!name.trim() || !!problem || !chosen.size}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <TextField label={t('automation.label_name')} value={name} onValue={setName} hint={t('ed.label_rule')} error={problem} maxLength={32} autoFocus />
      <fieldset class="label-pick">
        <legend>{t('automation.label_put_on')}</legend>
        <ul>
          {docs.map((d) => {
            const mine = d.labels ?? [];
            const there = !!name.trim() && has(mine, name);
            const full = mine.length >= MAX_LABELS && !there;
            return (
              <li key={d.id}>
                <label class="label-pick-row">
                  <input
                    type="checkbox"
                    checked={there || chosen.has(d.id)}
                    disabled={there || full}
                    onChange={(e) => {
                      const next = new Set(chosen);
                      if ((e.target as HTMLInputElement).checked) next.add(d.id);
                      else next.delete(d.id);
                      setChosen(next);
                    }}
                  />
                  <span class="grow">{d.name}</span>
                  {full && <span class="muted small">{t('automation.labels_full_one')}</span>}
                  {mine.map((l) => (
                    <Pill key={l} icon="hash">
                      {l}
                    </Pill>
                  ))}
                </label>
              </li>
            );
          })}
        </ul>
      </fieldset>
    </Dialog>
  );
}
