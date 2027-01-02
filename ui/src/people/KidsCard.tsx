// What a person is in the Kids view, on their page (/people/{id}), part of its
// chunk (docs/development/ui.md, "People"): for an adult, what the children call
// them ("Mum"), which the person and administrators set and the Kids view says
// in place of their name ("Mum is busy"); for a child, their four wishes, each
// an emoji and a few words, which an administrator or one of the child's parents
// chooses (the core says who may: `writable`), else the usual four.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Person } from '../api/types';
import type { Wish } from '../calendar/api';
import { MAX_WISH_TEXT, usualWishes, wish } from '../calendar/wishes';
import { Button, Card, TextField } from '../kit/kit';
import { errorText } from '../state/errors';
import { loadPeople } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

/** Characters of what the children call someone (api.md, "A person"). */
const MAX_KIDS_NAME = 30;

/** The emoji a wish's words suggest, once the words are loaded (emoji/words.ts). */
let suggest: ((text: string) => string | undefined) | null = null;

/** What the children call an adult, set by the person or an administrator. */
export function KidsNameCard({ p, own }: { p: Person; own: boolean }) {
  const [v, setV] = useState(p.kids_name ?? '');
  const [busy, setBusy] = useState(false);
  useEffect(() => setV(p.kids_name ?? ''), [p.id, p.kids_name]);
  const save = async () => {
    setBusy(true);
    try {
      await api.patchPerson(p.id, { kids_name: v.trim() || null });
      await loadPeople(true);
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const said = v.trim() || p.name;
  return (
    <Card title={t('people.kids_name_title')}>
      <TextField
        label={own ? t('people.kids_name_you') : t('people.kids_name', { name: p.name })}
        value={v}
        onValue={setV}
        maxLength={MAX_KIDS_NAME}
        placeholder={p.name}
        hint={t('people.kids_name_hint', { said, name: p.name })}
      />
      <div class="form-actions">
        <Button variant="primary" busy={busy} disabled={v.trim() === (p.kids_name ?? '')} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}

type Row = Wish & { auto: boolean };

/** A child's four wishes, for those who may choose them: an emoji (following the words until one is typed) and a few words each. */
export function WishesCard({ p }: { p: Person }) {
  const [writable, setWritable] = useState(false);
  const [chosen, setChosen] = useState(false);
  const [rows, setRows] = useState<Row[]>([]);
  const [busy, setBusy] = useState(false);
  const [, ready] = useState(!!suggest);
  useEffect(() => {
    let live = true;
    void wish.read(p.id).then(
      (r) => {
        if (!live) return;
        setWritable(r.writable);
        setChosen(!!r.wishes);
        // The usual four's pictures follow new words; chosen ones stay.
        setRows((r.wishes ?? usualWishes()).map((w) => ({ ...w, auto: !r.wishes })));
      },
      () => live && setWritable(false),
    );
    if (!suggest) void import('../emoji/words').then((m) => ((suggest = m.iconFor), ready(true)));
    return () => void (live = false);
  }, [p.id]);
  if (!writable) return null;
  const set = (i: number, x: Partial<Row>) => setRows(rows.map((r, j) => (j !== i ? r : { ...r, ...x })));
  const ok = rows.every((r) => r.icon.trim() && r.text.trim());
  const save = async () => {
    setBusy(true);
    try {
      const r = await wish.save(p.id, rows.map(({ icon, text }) => ({ icon: icon.trim(), text: text.trim() })));
      setChosen(!!r.wishes);
      toast({ tone: 'ok', text: t('people.wishes_saved', { name: p.name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const usual = async () => {
    setBusy(true);
    try {
      await wish.usualAgain(p.id);
      setChosen(false);
      setRows(usualWishes().map((w) => ({ ...w, auto: true })));
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card title={t('people.wishes', { name: p.name })}>
      <p class="small muted">{t(chosen ? 'people.wishes_hint' : 'people.wishes_usual_hint', { name: p.name })}</p>
      <div class="stack-sm">
        {rows.map((r, i) => (
          <div class="wish-row" key={i}>
            <input
              class="input wish-icon"
              aria-label={t('people.wish_icon', { n: i + 1 })}
              value={r.icon}
              maxLength={16}
              onInput={(e) => set(i, { icon: (e.target as HTMLInputElement).value.replace(/\s/g, '').slice(0, 16), auto: false })}
            />
            <TextField
              class="grow"
              label={t('people.wish_text', { n: i + 1 })}
              value={r.text}
              maxLength={MAX_WISH_TEXT}
              onValue={(text) => set(i, { text, ...(r.auto || !r.icon ? { icon: suggest?.(text) ?? r.icon } : {}) })}
            />
          </div>
        ))}
      </div>
      <div class="form-actions">
        {chosen && (
          <Button variant="quiet" disabled={busy} onClick={() => void usual()}>
            {t('people.wishes_usual')}
          </Button>
        )}
        <Button variant="primary" busy={busy} disabled={!ok} onClick={() => void save()}>
          {t('common.save')}
        </Button>
      </div>
    </Card>
  );
}
