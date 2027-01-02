// The photos a wall panel shows while nobody touches it (docs/development/ui.md,
// "A wall panel"): the home's own (`GET /panels/photos`), one after another in
// a shuffled order, each loaded and decoded before it fades in over the last.
// One that fits the screen's shape fills it; any other shows whole, over
// itself out of focus. One that cannot be loaded is passed over. Shell/Panel.tsx
// lays the clock over them; by night none shows.
import { useEffect, useRef, useState } from 'preact/hooks';
import { apiUrl } from '../api/client';
import { panels } from '../api/panels';
import { cx } from '../kit/kit';
import { onTopic } from '../state/live';

/** How long a photo shows. */
export const PHOTO_MS = 30_000;
/** How long it takes to fade in (panel.css, `photo-in`), and a little more: then the one under it goes. */
const FADED_MS = 2000;
/** A photo is cut to fill the screen when at least this much of it still shows. */
const FILLS = 0.75;

export const photoUrl = (id: string) => apiUrl(`/panels/photos/${encodeURIComponent(id)}`);

/** Deals the ids in a shuffled order, each once before any comes again, and never one twice in a row. */
export function deck(ids: readonly string[], random: () => number = Math.random): () => string | undefined {
  let left: string[] = [];
  let last: string | undefined;
  return () => {
    if (!left.length) {
      left = [...ids];
      for (let i = left.length - 1; i > 0; i--) {
        const j = Math.floor(random() * (i + 1));
        [left[i], left[j]] = [left[j]!, left[i]!];
      }
      if (left.length > 1 && left.at(-1) === last) left.unshift(left.pop()!);
    }
    return (last = left.pop());
  };
}

/** Whether a photo of this shape fills the screen without losing much of itself. */
export const fills = (photo: { width: number; height: number }, screen: { width: number; height: number }) => {
  const r = photo.width / photo.height / (screen.width / screen.height);
  return Math.min(r, 1 / r) >= FILLS;
};

/** The home's photos, read each time `on` turns true and whenever they change while it is. */
export function usePhotos(on: boolean): string[] {
  const [ids, setIds] = useState<string[]>([]);
  useEffect(() => {
    if (!on) return;
    let here = true;
    const read = () =>
      panels.photos().then(
        (r) => here && setIds((old) => (old.join() === r.photos.map((p) => p.id).join() ? old : r.photos.map((p) => p.id))),
        // Not read now: those it had.
        () => undefined,
      );
    void read();
    const ends = onTopic('screens', (m) => {
      if ((m.data as { owner?: string } | null)?.owner === 'photos') void read();
    });
    return () => {
      here = false;
      ends();
    };
  }, [on]);
  return ids;
}

interface Shown {
  id: string;
  /** Counts the photos shown: a layer of its own for each. */
  n: number;
  fills: boolean;
}

/** The photos behind the clock; `onShown` says whether one is on the screen. */
export function Photos({ ids, onShown }: { ids: string[]; onShown: (on: boolean) => void }) {
  // The photo shown and, while it fades in, the one under it.
  const [layers, setLayers] = useState<Shown[]>([]);
  const n = useRef(0);
  const key = ids.join();
  useEffect(() => {
    const next = deck(ids);
    let timer: ReturnType<typeof setTimeout>;
    let under: ReturnType<typeof setTimeout>;
    let here = true;
    /** Shows the next photo; after as many failures as there are photos it waits for its next turn. */
    const show = async (tries: number) => {
      const id = next();
      if (!id) return;
      const img = new Image();
      img.src = photoUrl(id);
      try {
        await img.decode();
      } catch {
        if (!here) return;
        if (tries > 1) return void show(tries - 1);
        setLayers([]);
        onShown(false);
        timer = setTimeout(() => void show(ids.length), PHOTO_MS);
        return;
      }
      if (!here) return;
      const layer = { id, n: ++n.current, fills: fills({ width: img.naturalWidth, height: img.naturalHeight }, { width: innerWidth, height: innerHeight }) };
      setLayers((old) => [...old.slice(-1), layer]);
      onShown(true);
      clearTimeout(under);
      under = setTimeout(() => setLayers((old) => old.slice(-1)), FADED_MS);
      // One photo alone just stays.
      if (ids.length > 1) timer = setTimeout(() => void show(ids.length), PHOTO_MS);
    };
    void show(ids.length);
    return () => {
      here = false;
      clearTimeout(timer);
      clearTimeout(under);
    };
  }, [key]);
  useEffect(() => () => onShown(false), []);
  return (
    <span class="panel-photos" aria-hidden="true">
      {layers.map((p) => (
        <span class="panel-photo" key={p.n}>
          {!p.fills && <img class="panel-photo-behind" src={photoUrl(p.id)} alt="" />}
          <img class={cx('panel-photo-img', p.fills && 'is-filling')} src={photoUrl(p.id)} alt="" />
        </span>
      ))}
    </span>
  );
}
