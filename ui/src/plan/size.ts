// The size of a drawing on the screen, followed as it changes, so that one
// centimetre maps to the same number of pixels both ways.
import { useLayoutEffect, useState } from 'preact/hooks';

export function useSize(ref: { current: Element | null }, first: [number, number]): [number, number] {
  const [px, setPx] = useState(first);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const r = el.getBoundingClientRect();
      if (r.width && r.height) setPx([r.width, r.height]);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return px;
}
