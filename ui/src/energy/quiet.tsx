// An Overview card (energy/slots.tsx, `CARDS`) as a chunk of its own, loaded
// when first shown (docs/development/ui.md, "Energy"), in one of two ways:
// - `quietPart`, for a card that may have nothing to say (the questions
//   card): nothing while it loads and nothing if it cannot be loaded (it is
//   tried again the next time it is drawn), so that the page flashes no
//   spinner or alert where no card may stand;
// - `cardPart`, for a card that always shows ("Where the energy went", "What
//   it cost"): a block of the card's height while it loads, so that the
//   cards below do not move, and the card's own failure line with Try again
//   if it cannot be loaded.
// The texts the card's chunk names are read with it; the failure line's key,
// written in the `CARDS` line, is read with the page.
import type { ComponentType } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { Button, Card } from '../kit/kit';
import { t, type Key } from '../text/t';

/** What a card that always shows stands as while it loads and if it cannot be loaded. */
export interface CardStand {
  /** The card's usual height in px, held by a quiet block while it loads. */
  height: number;
  /** On a wall panel that starts on the page (`ctx.wall`), the share of the screen's height the card takes there in place of `height` (the flow picture's 0.6). */
  wall?: number;
  /** Its own failure line ("The budget could not be loaded."), said with Try again. */
  failed: Key;
}

function part<P extends object>(load: () => Promise<ComponentType<P>>, stand?: CardStand): ComponentType<P> {
  let Loaded: ComponentType<P> | null = null;
  let loading: Promise<void> | null = null;
  return function Part(props: P) {
    const [, drawAgain] = useState(0);
    const [failed, setFailed] = useState(false);
    const [tries, tryAgain] = useState(0);
    const waiting = !Loaded;
    useEffect(() => {
      if (Loaded) {
        // Loaded by another one between this one's drawing and now: drawn again.
        if (waiting) drawAgain((n) => n + 1);
        return;
      }
      let live = true;
      loading ??= load().then(
        (c) => void (Loaded = c),
        (e: unknown) => {
          loading = null;
          throw e;
        },
      );
      loading.then(
        () => live && drawAgain((n) => n + 1),
        () => live && setFailed(true),
      );
      return () => {
        live = false;
      };
    }, [tries]);
    if (Loaded) return <Loaded {...props} />;
    if (!stand) return null;
    if (!failed) {
      const share = (props as { ctx?: { wall?: boolean } }).ctx?.wall ? stand.wall : undefined;
      return <div class="energy-loading" aria-busy="true" style={{ minBlockSize: share === undefined ? `${stand.height}px` : `${share * 100}vh` }} />;
    }
    return (
      <Card>
        <p class="small" role="alert">
          {t(stand.failed)}{' '}
          <Button size="sm" variant="quiet" onClick={() => (setFailed(false), tryAgain((n) => n + 1))}>
            {t('common.try_again')}
          </Button>
        </p>
      </Card>
    );
  };
}

/** A card that may have nothing to say: nothing while it loads, nothing if it cannot be loaded. */
export const quietPart = <P extends object>(load: () => Promise<ComponentType<P>>) => part(load);

/** A card that always shows: a block of its height while it loads, its own failure line with Try again if it cannot be loaded. */
export const cardPart = <P extends object>(load: () => Promise<ComponentType<P>>, stand: CardStand) => part(load, stand);
