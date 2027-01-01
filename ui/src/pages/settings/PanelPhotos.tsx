// The photos the home's wall panels show while nobody touches them, in
// Settings › This browser beside the wall panel, for administrators: how
// many there are; opened, each small with a button that removes it, and
// "Add photos", which takes several at once. Each is made smaller on this
// device first (home/pictures.ts), so nothing of its place or camera leaves it.
import { useEffect, useState } from 'preact/hooks';
import { ApiError } from '../../api/client';
import { panels } from '../../api/panels';
import { smaller } from '../../home/pictures';
import { confirm } from '../../kit/dialog';
import { Icon } from '../../kit/icons';
import { cx, IconButton, Row } from '../../kit/kit';
import { photoUrl } from '../../shell/photos';
import { errorText } from '../../state/errors';
import { onTopic, useTopics } from '../../state/live';
import { toast } from '../../state/toasts';
import { t } from '../../text/t';

/** The photos a home keeps at most (the contract's limit). */
const MAX = 50;

export function PanelPhotos() {
  useTopics('screens');
  const [ids, setIds] = useState<string[] | null>(null);
  const [open, setOpen] = useState(false);
  /** Which of how many is being added. */
  const [adding, setAdding] = useState<{ n: number; of: number } | null>(null);
  const load = () =>
    panels.photos().then(
      (r) => setIds(r.photos.map((p) => p.id)),
      () => undefined,
    );
  useEffect(() => {
    void load();
    return onTopic('screens', (m) => {
      if ((m.data as { owner?: string } | null)?.owner === 'photos') void load();
    });
  }, []);

  const add = async (files: File[]) => {
    let unread = 0;
    let done = 0;
    for (const [i, file] of files.entries()) {
      setAdding({ n: i + 1, of: files.length });
      let photo: Blob;
      try {
        photo = await smaller(file);
      } catch {
        unread++;
        continue;
      }
      try {
        const { id } = await panels.addPhoto(photo);
        done++;
        setIds((old) => (old?.includes(id) ? old : [...(old ?? []), id]));
      } catch (e) {
        // The home has as many as it may, or does not answer: the rest would fare the same.
        toast({ tone: 'warn', text: e instanceof ApiError && e.code === 'limit_reached' ? t('panel.photos_full') : errorText(e) });
        break;
      }
    }
    setAdding(null);
    if (unread) toast({ tone: 'warn', text: t('panel.photos_unread', { count: unread }) });
    if (done) toast({ tone: 'ok', text: t('panel.photos_added', { count: done }) });
  };
  const remove = async (id: string) => {
    if (!(await confirm({ title: t('panel.photo_remove_title'), text: t('panel.photo_remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await panels.removePhoto(id);
    } catch (e) {
      // Gone already: someone else removed it.
      if (!(e instanceof ApiError && e.status === 404)) return void toast({ tone: 'warn', text: errorText(e) });
    }
    setIds((old) => old?.filter((x) => x !== id) ?? null);
  };

  if (!ids) return null;
  return (
    <div class="stack-sm">
      <Row icon="picture" title={t('panel.photos_title')} sub={ids.length ? t('panel.photos_count', { count: ids.length }) : t('panel.photos_none')} onClick={() => setOpen(!open)} />
      {open && (
        <div class="stack-sm panel-known">
          <p class="small muted">{t('panel.photos_intro')}</p>
          {ids.length > 0 && (
            <ul class="photo-grid">
              {ids.map((id, i) => (
                <li class="photo-small" key={id}>
                  <img src={photoUrl(id)} alt={t('panel.photo_n', { n: i + 1 })} loading="lazy" decoding="async" />
                  <IconButton size="sm" icon="trash" label={t('panel.photo_remove', { n: i + 1 })} onClick={() => void remove(id)} />
                </li>
              ))}
            </ul>
          )}
          {ids.length < MAX || adding ? (
            <div>
              <label class={cx('btn', 'btn-secondary', 'btn-sm', 'file-btn', adding && 'is-busy')} aria-busy={!!adding || undefined}>
                {adding ? <span class="spinner" aria-hidden="true" /> : <Icon name="plus" size={16} />}
                <span class="btn-label" aria-live="polite">
                  {adding ? t('panel.photos_adding', { n: adding.n, count: adding.of }) : t('panel.photos_add')}
                </span>
                <input
                  type="file"
                  accept="image/*"
                  multiple
                  class="visually-hidden"
                  disabled={!!adding}
                  onChange={(e) => {
                    const input = e.currentTarget as HTMLInputElement;
                    const files = [...(input.files ?? [])];
                    // The same files can be chosen again.
                    input.value = '';
                    if (files.length) void add(files);
                  }}
                />
              </label>
            </div>
          ) : (
            <p class="small muted">{t('panel.photos_full')}</p>
          )}
        </div>
      )}
    </div>
  );
}
