// Import and export of a list (lists/out/, a chunk loaded when the list's
// settings or this sheet first open): download the list as a file, plain text
// for a shopping list and calendar to-dos (.ics) for a to-do list and a list
// of chores, the other format beside it; copy it as text for a message; and,
// for someone who may change the list, bring items in from a file or from
// text pasted, one item a line. The hub reads them and never adds one twice;
// the toast says what came of it, and the list shows the items as they come.
import { useState } from 'preact/hooks';
import { copyMade, sayCopyRefused } from '../../kit/copy';
import { Dialog } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { Button } from '../../kit/kit';
import { demo } from '../../state/system';
import { toast } from '../../state/toasts';
import { bytes, num } from '../../text/format';
import { t } from '../../text/t';
import { type List, warn } from '../api';
import { type Format, type Imported, MAX_FILE, MAX_ITEMS, bringIn, download, exported, formatOf } from './api';
import './out.css';

type Props = { list: Pick<List, 'id' | 'name' | 'kind'>; control: boolean };

/** What came of bringing in, in one line; when nothing came, that first. */
function summary(r: Imported): string {
  const parts = [
    r.added ? t('listout.added', { count: r.added }) : '',
    r.back ? t('listout.back', { count: r.back }) : '',
    r.added || r.back ? '' : t('listout.nothing'),
    r.added || r.back ? (r.already ? t('listout.already', { count: r.already }) : '') : '',
    r.left_out ? t('listout.left_out', { count: r.left_out }) : '',
  ];
  return parts.filter(Boolean).join(' · ');
}

/** The part of a list's settings with import and export. */
export function ListFiles({ list, control }: Props) {
  const first = formatOf(list);
  const other: Format = first === 'text' ? 'ical' : 'text';
  const [busy, setBusy] = useState<string | null>(null);
  const [pasting, setPasting] = useState(false);
  const [pasted, setPasted] = useState('');
  // The list's text after a copy the browser did not allow, to copy by hand: the same export.
  const [byHand, setByHand] = useState<string | null>(null);
  const run = async (what: string, f: () => Promise<void>) => {
    setBusy(what);
    try {
      await f();
    } catch (e) {
      warn(e);
    } finally {
      setBusy(null);
    }
  };
  const save = (format: Format) => run(format, () => download(list, format));
  const copy = () =>
    run('copy', async () => {
      const { text, copied } = await copyMade(() => exported(list.id, 'text'));
      if (copied) {
        setByHand(null);
        toast({ tone: 'ok', text: t('listout.copied') });
      } else {
        sayCopyRefused();
        setByHand(text);
      }
    });
  const send = (text: string) =>
    run('in', async () => {
      const r = await bringIn(list.id, text);
      toast({ tone: r.added || r.back ? 'ok' : 'info', text: summary(r) });
      setPasted('');
      setPasting(false);
    });
  const choose = (file: File | undefined) => {
    if (!file) return;
    if (file.size > MAX_FILE) return toast({ tone: 'warn', text: t('listout.too_big', { size: bytes(MAX_FILE) }) });
    void file.text().then(send, warn);
  };
  const label = (f: Format) => t(f === 'text' ? 'listout.as_text' : 'listout.as_ical');
  return (
    <div class="list-out">
      {/* The hub writes the file: in a demo told in another language it would be in English. */}
      {!demo.value?.translated() && (
        <div class="field">
          <span class="field-label">{t('listout.export')}</span>
          <p class="field-hint">{t(`listout.export_hint.${first}`)}</p>
          <div class="cluster">
            <Button size="sm" icon="arrowdown" busy={busy === first} onClick={() => void save(first)}>
              {label(first)}
            </Button>
            <Button size="sm" variant="ghost" busy={busy === other} onClick={() => void save(other)}>
              {label(other)}
            </Button>
            <Button size="sm" variant="ghost" icon="copy" busy={busy === 'copy'} onClick={() => void copy()}>
              {t('listout.copy')}
            </Button>
          </div>
          {byHand !== null && (
            <label class="list-out-by-hand">
              <span class="field-hint">{t('listout.copy_by_hand')}</span>
              <textarea class="input" readOnly rows={5} value={byHand} spellcheck={false} onFocus={(e) => (e.currentTarget as HTMLTextAreaElement).select()} />
            </label>
          )}
        </div>
      )}
      {control && (
        <div class="field">
          <span class="field-label">{t('listout.import')}</span>
          <p class="field-hint">{t('listout.import_hint')}</p>
          <div class="cluster">
            <label class={`btn btn-secondary btn-sm${busy === 'in' ? ' is-busy' : ''}`}>
              <Icon name="arrowup" size={16} />
              {t('listout.choose')}
              <input
                type="file"
                accept=".txt,.ics,.ical,text/plain,text/calendar"
                hidden
                onChange={(e) => {
                  const input = e.currentTarget as HTMLInputElement;
                  choose(input.files?.[0]);
                  input.value = '';
                }}
              />
            </label>
            {!pasting && (
              <Button size="sm" variant="ghost" icon="text" onClick={() => setPasting(true)}>
                {t('listout.paste')}
              </Button>
            )}
          </div>
          {pasting && (
            <div class="list-out-paste">
              <label class="field-label" for="list-out-paste">
                {t('listout.paste_label')}
              </label>
              <textarea
                id="list-out-paste"
                class="input"
                rows={5}
                maxLength={MAX_FILE}
                value={pasted}
                onInput={(e) => setPasted((e.target as HTMLTextAreaElement).value)}
              />
              <div class="cluster">
                <Button size="sm" variant="primary" busy={busy === 'in'} disabled={!pasted.trim()} onClick={() => void send(pasted)}>
                  {t('listout.bring_in')}
                </Button>
                <Button size="sm" variant="ghost" onClick={() => setPasting(false)}>
                  {t('common.cancel')}
                </Button>
              </div>
            </div>
          )}
          <p class="field-hint">{t('listout.limit', { size: bytes(MAX_FILE), n: num(MAX_ITEMS) })}</p>
        </div>
      )}
    </div>
  );
}

/** Import and export as a sheet of its own, for someone who may not change the list's settings. */
export function ListFilesDialog({ onClose, ...props }: Props & { onClose: () => void }) {
  return (
    <Dialog
      open
      onClose={onClose}
      title={t('listout.title')}
      footer={<Button onClick={onClose}>{t('common.close')}</Button>}
    >
      <ListFiles {...props} />
    </Dialog>
  );
}
