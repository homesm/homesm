// Settings › Marketplace, "Cards of your own" (docs/contracts/cards.md): a
// starter card to begin with, a card added from its file, which takes the
// place of the one with its id, and for each one here Share and Remove. A
// file that is no card is said in the core's own words, with the place in
// it: whoever reads them wrote the file.
import { useState } from 'preact/hooks';
import type { MadeCard } from '../../api/types';
import { ApiError, api } from '../../api/client';
import { loadMadeCards, useMadeCards } from '../../home/made';
import { confirm } from '../../kit/dialog';
import { download } from '../../kit/download';
import { Icon } from '../../kit/icons';
import { Button, Card, IconButton, cx } from '../../kit/kit';
import { lazyPart } from '../../kit/lazy';
import { errorText } from '../../state/errors';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';
import starter from './starter.card.html?raw';

const ShareDialog = lazyPart(() => import('./Share').then((m) => m.ShareDialog));

/** The largest file of a card (the contract's). */
const MAX = 60 * 1024;

export function OwnCards() {
  const all = useMadeCards();
  const own = (all ?? []).filter((c) => c.own);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sharing, setSharing] = useState<MadeCard | null>(null);
  const add = async (file: File) => {
    setError(null);
    if (file.size > MAX) return setError(t('owncards.too_large'));
    setBusy(true);
    try {
      const made = await api.addMadeCard(await file.text());
      await loadMadeCards(true);
      toast({ tone: 'ok', text: t('owncards.added', { name: made.document.name }) });
    } catch (e) {
      setError(e instanceof ApiError && e.code === 'invalid' && e.detail ? t('owncards.not_a_card', { why: e.detail }) : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const remove = async (c: MadeCard) => {
    if (!(await confirm({ title: t('owncards.remove_title', { name: c.document.name }), text: t('market.remove_text.card'), yes: t('common.remove'), danger: true }))) return;
    try {
      await api.removeMadeCard(c.item);
      await loadMadeCards(true);
      toast({ tone: 'ok', text: t('market.removed', { name: c.document.name }) });
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Card title={t('owncards.title')}>
      <p class="muted small">{t('owncards.intro')}</p>
      <div class="cluster">
        <Button size="sm" icon="arrowdown" onClick={() => download('my_first_card.card.html', starter, 'text/html')}>
          {t('owncards.starter')}
        </Button>
        <label class={cx('btn btn-secondary btn-sm file-btn', busy && 'is-busy')} aria-busy={busy || undefined}>
          {busy ? <span class="spinner" aria-hidden="true" /> : <Icon name="plus" size={16} />}
          <span class="btn-label">{t('owncards.add')}</span>
          <input
            type="file"
            accept=".html,text/html"
            class="visually-hidden"
            disabled={busy}
            onChange={(e) => {
              const input = e.currentTarget as HTMLInputElement;
              const file = input.files?.[0];
              // The same file can be chosen again, once it was changed.
              if (file) void add(file).finally(() => (input.value = ''));
            }}
          />
        </label>
        <a class="btn btn-quiet btn-sm" href="https://home-sm.com/docs/contracts/cards/" target="_blank" rel="noopener noreferrer">
          <Icon name="book" size={16} />
          <span class="btn-label">{t('owncards.how')}</span>
        </a>
      </div>
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
      {own.length > 0 && (
        <div class="list">
          {own.map((c) => (
            <div class="row" key={c.item}>
              <span class="row-icon">
                <Icon name="layers" size={18} />
              </span>
              <span class="row-text">
                <span class="row-title">{c.document.name}</span>
                {c.document.summary && <span class="row-sub">{c.document.summary}</span>}
              </span>
              <Button size="sm" onClick={() => setSharing(c)}>
                {t('owncards.share')}
              </Button>
              <IconButton icon="trash" size="sm" label={t('owncards.remove', { name: c.document.name })} onClick={() => void remove(c)} />
            </div>
          ))}
        </div>
      )}
      {sharing && <ShareDialog kind="card" id={sharing.item} onClose={() => setSharing(null)} />}
    </Card>
  );
}
