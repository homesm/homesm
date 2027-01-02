// The home's media libraries on a player that plays addresses (feature
// play_url), loaded when first opened (docs/contracts/api.md, "A media
// library"). It lists the parts with media_library the person may see,
// browses one folder a page at a time (GET /devices/{id}/library), and
// plays what is chosen with play_url on this player, through the one
// command path with the person's rights. Nothing of a library is kept, and
// its pictures are not shown: the UI loads nothing from other addresses.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, LibraryPage, Part } from '../api/types';
import { Button, IconButton, SelectField } from '../kit/kit';
import { command } from '../state/commands';
import { devices, useTopics } from '../state/live';
import { may } from '../state/system';
import { errorText } from '../state/errors';
import { duration } from '../text/format';
import { deviceName, partName } from '../text/names';
import { t } from '../text/t';

interface P {
  device: Device;
  part: Part;
}
type Item = LibraryPage['items'][number];

const PAGE = 50;
const isLibrary = (x: Part) => x.capabilities.some((c) => c.capability === 'media_library');

/** A folder on the way down: its id and title. */
interface Crumb {
  id?: string;
  title: string;
}

export function LibraryPicker(p: P) {
  useTopics('devices');
  const libraries = (devices.value ?? []).flatMap((d) => d.parts.filter(isLibrary).map((part) => ({ d, part })));
  const [chosen, setChosen] = useState(0);
  const [path, setPath] = useState<Crumb[]>([]);
  const [page, setPage] = useState<{ items: Item[]; total: number } | null>(null);
  const [busy, setBusy] = useState('');
  const [note, setNote] = useState('');
  const lib = libraries[Math.min(chosen, Math.max(libraries.length - 1, 0))];
  const here = path[path.length - 1];
  const canPlay = may('control', { device: p.device.id });

  async function load(container: string | undefined, start: number) {
    if (!lib) return;
    setBusy('load');
    setNote('');
    try {
      const r = await api.library(lib.d.id, { part: lib.part.id, container, start, count: PAGE });
      setPage((old) => ({ total: r.total, items: start > 0 && old ? [...old.items, ...r.items] : r.items }));
    } catch (e) {
      setNote(errorText(e));
      if (start === 0) setPage(null);
    }
    setBusy('');
  }

  useEffect(() => {
    setPath([]);
    void load(undefined, 0);
  }, [lib?.d.id, lib?.part.id]);

  const open = (i: Item) => {
    setPath([...path, { id: i.id, title: i.title }]);
    void load(i.id, 0);
  };
  const up = () => {
    const rest = path.slice(0, -1);
    setPath(rest);
    void load(rest[rest.length - 1]?.id, 0);
  };
  const play = (i: Item) => {
    if (i.url) void command(p.device, p.part.id, 'media_playback', 'play_url', { url: i.url }, [{ part: p.part.id, capability: 'media_playback', value: 'state', data: 'playing' }]);
  };

  if (!libraries.length) return <p class="muted">{t('library.none')}</p>;
  return (
    <div class="stack-sm">
      {libraries.length > 1 && (
        <SelectField
          label={t('library.which')}
          value={String(chosen)}
          onValue={(v) => setChosen(Number(v))}
          options={libraries.map((l, i) => ({ value: String(i), label: l.d.parts.length > 1 ? `${deviceName(l.d)} · ${partName(l.d, l.part)}` : deviceName(l.d) }))}
        />
      )}
      <div class="row">
        <span class="row-text">
          <span class="row-title">{here ? here.title : t('library.top')}</span>
          {page && <span class="row-sub">{t('library.entries', { count: page.total })}</span>}
        </span>
        <span class="row-end">{path.length > 0 && <IconButton icon="back" size="sm" label={t('library.up')} disabled={!!busy} onClick={up} />}</span>
      </div>
      {page && !page.items.length && !busy && <p class="muted">{t('library.empty')}</p>}
      {page && (
        <div class="list">
          {page.items.map((i) => {
            const sub = i.folder
              ? i.count !== undefined && i.count !== null
                ? t('library.entries', { count: i.count })
                : ''
              : [i.artist, i.album, typeof i.duration_s === 'number' && duration(i.duration_s)].filter(Boolean).join(' · ');
            return (
              <div class="row" key={i.id}>
                <span class="row-text">
                  <span class="row-title">{i.title || t('library.untitled')}</span>
                  {sub && <span class="row-sub">{sub}</span>}
                </span>
                <span class="row-end">
                  {i.folder ? (
                    <IconButton icon="right" size="sm" label={t('library.open')} disabled={!!busy} onClick={() => open(i)} />
                  ) : (
                    <IconButton icon="play" size="sm" label={t('command.media_playback.play')} disabled={!canPlay || !i.url} onClick={() => play(i)} />
                  )}
                </span>
              </div>
            );
          })}
        </div>
      )}
      {page && page.items.length < page.total && (
        <div>
          <Button size="sm" busy={busy === 'load'} disabled={!!busy} onClick={() => void load(here?.id, page.items.length)}>
            {t('library.more')}
          </Button>
        </div>
      )}
      {note && <p class="muted">{note}</p>}
    </div>
  );
}
