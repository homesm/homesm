// A page loaded when first opened, so the first load carries only the shell
// and the home screen. While it loads (a few milliseconds from the core),
// a quiet placeholder keeps the layout from jumping. One that fails to load
// says so: a page with Load again, a part of a page (a card, an editor, a
// sheet) with Try again, which asks for it once more.
import type { ComponentType } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import { t } from '../text/t';
import { Button, Spinner } from './kit';

function lazy<P extends object>(load: () => Promise<ComponentType<P>>, page: boolean) {
  let Loaded: ComponentType<P> | null = null;
  let promise: Promise<void> | null = null;
  return function Lazy(props: P) {
    const [, setTick] = useState(0);
    const [failed, setFailed] = useState(false);
    const drawn = !!Loaded;
    const start = () => {
      setFailed(false);
      promise ??= load().then((c) => {
        Loaded = c;
      });
      promise.then(
        () => setTick((x) => x + 1),
        () => {
          promise = null;
          setFailed(true);
        },
      );
    };
    useEffect(() => {
      // Loaded by another one between this one's drawing and now: drawn again.
      if (!Loaded) start();
      else if (!drawn) setTick((x) => x + 1);
    }, []);
    if (Loaded) return <Loaded {...props} />;
    const wait = <Spinner label={t('common.loading')} />;
    const said = failed && (
      <p class="small" role="alert">
        {t(page ? 'app.load_failed' : 'app.part_failed')} <Button onClick={page ? () => location.reload() : start}>{t(page ? 'common.reload' : 'common.try_again')}</Button>
      </p>
    );
    return page ? (
      <div class="page center-page" aria-busy={!failed}>
        {said || wait}
      </div>
    ) : (
      said || wait
    );
  };
}

/** A module loaded once it is wanted; null until it is there, and while it is not wanted. Nothing shows while it loads, or if it cannot. */
export function useChunk<T>(want: boolean, load: () => Promise<T>): T | null {
  const [m, setM] = useState<T | null>(null);
  useEffect(() => {
    if (want && !m) void load().then(setM, () => undefined);
  }, [want]);
  return want ? m : null;
}

/** A page loaded when first opened, with a spinner meanwhile. */
export const lazyPage = <P extends object>(load: () => Promise<ComponentType<P>>) => lazy(load, true);

/** A part of a page loaded when first shown (a card, an editor, a sheet), with a small spinner meanwhile. */
export const lazyPart = <P extends object>(load: () => Promise<ComponentType<P>>) => lazy(load, false);
