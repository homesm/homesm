// The picture behind the home screen, a room's page or a page of one's own
// (docs/development/ui.md, "Looks"): the page's own background colour is laid
// over it as strongly as was chosen, and headings keep a halo of it, so that
// what stands on the page can be read on any photo. Cards keep their own
// background. A page without one of its own has the home screen's.
import { useEffect } from 'preact/hooks';
import { api } from '../api/client';
import { cx } from '../kit/kit';
import { background } from './screen';
import type { MergedPage } from './layers';

/** How strongly the page's colour covers a picture that does not say, in percent (the contract's). */
export const DIM = 35;

export function Backdrop({ page }: { page?: MergedPage }) {
  const b = page?.background !== undefined ? page.background : background.value;
  const shown = !!b;
  // A page that opens over another (a wall panel's) leaves that one's halo when it goes.
  useEffect(() => {
    if (!shown) return;
    const root = document.documentElement;
    const n = Number(root.dataset.backdrops ?? 0) + 1;
    root.dataset.backdrops = String(n);
    return () => {
      const left = Number(root.dataset.backdrops ?? 1) - 1;
      if (left > 0) root.dataset.backdrops = String(left);
      else delete root.dataset.backdrops;
    };
  }, [shown]);
  if (!b) return null;
  return (
    <div class={cx('backdrop', b.blur && 'is-blur')} aria-hidden="true">
      <img src={api.screenPictureUrl(b.picture)} alt="" draggable={false} key={b.picture} />
      <span style={{ opacity: String((b.dim ?? DIM) / 100) }} />
    </div>
  );
}
