// A person's own picture, made in the browser (a chunk of its own, loaded
// when the dialog opens): a photo chosen or taken, moved and zoomed inside
// the round frame (dragging, the wheel, two fingers, a slider), turned a
// quarter at a time, and its brightness, contrast and saturation set. The
// canvas does it all: canvas 2D draws the photo with its transform and the
// CSS filters (`ctx.filter`), or, where a browser has no canvas filters, the
// same three by arithmetic on the pixels. What is sent is a square of
// 256 × 256 pixels, WebP (JPEG where a browser cannot write WebP), at most
// 64 KiB: the hub keeps and serves that, and does no image work itself.
// A list item's photo (lists/more/) is made the same way, in a square frame,
// with its own save and remove.
import { useEffect, useRef, useState } from 'preact/hooks';
import { api } from '../api/client';
import { Dialog } from '../kit/dialog';
import { encodeUnder } from '../kit/encode';
import { Button } from '../kit/kit';
import { errorText } from '../state/errors';
import { loadPeople } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';

/** The picture's side, in pixels. */
const OUT = 256;
/** The editing frame's side, in CSS pixels. */
const VIEW = 288;
const MAX_BYTES = 64 * 1024;

interface Look {
  zoom: number;
  x: number;
  y: number;
  turn: number;
  brightness: number;
  contrast: number;
  saturation: number;
}

const PLAIN: Look = { zoom: 1, x: 0, y: 0, turn: 0, brightness: 100, contrast: 100, saturation: 100 };

/** Whether this browser's canvas draws with CSS filters. */
function canvasFilters(): boolean {
  const c = document.createElement('canvas').getContext('2d');
  if (!c || !('filter' in c)) return false;
  c.filter = 'brightness(50%)';
  return c.filter === 'brightness(50%)';
}

/** Brightness, contrast and saturation by arithmetic, as the CSS filters do them. */
function filterPixels(d: ImageData, l: Look) {
  const b = l.brightness / 100;
  const c = l.contrast / 100;
  const s = l.saturation / 100;
  const p = d.data;
  for (let i = 0; i < p.length; i += 4) {
    let r = p[i]! * b;
    let g = p[i + 1]! * b;
    let bl = p[i + 2]! * b;
    r = (r - 127.5) * c + 127.5;
    g = (g - 127.5) * c + 127.5;
    bl = (bl - 127.5) * c + 127.5;
    const grey = 0.2126 * r + 0.7152 * g + 0.0722 * bl;
    p[i] = grey + (r - grey) * s;
    p[i + 1] = grey + (g - grey) * s;
    p[i + 2] = grey + (bl - grey) * s;
  }
}

/** Draws the photo into a square of `side` pixels as the look says. */
function draw(ctx: CanvasRenderingContext2D, img: ImageBitmap, l: Look, side: number, filters: boolean) {
  ctx.save();
  ctx.clearRect(0, 0, side, side);
  ctx.fillStyle = '#fff';
  ctx.fillRect(0, 0, side, side);
  if (filters) ctx.filter = `brightness(${l.brightness}%) contrast(${l.contrast}%) saturate(${l.saturation}%)`;
  const quarter = l.turn % 2 === 1;
  const w = quarter ? img.height : img.width;
  const h = quarter ? img.width : img.height;
  // Zoom 1 covers the frame with the photo's shorter side.
  const scale = (side / Math.min(w, h)) * l.zoom;
  const k = side / VIEW;
  ctx.translate(side / 2 + l.x * k, side / 2 + l.y * k);
  ctx.rotate((l.turn * Math.PI) / 2);
  ctx.scale(scale, scale);
  ctx.drawImage(img, -img.width / 2, -img.height / 2);
  ctx.restore();
  if (!filters && (l.brightness !== 100 || l.contrast !== 100 || l.saturation !== 100)) {
    const d = ctx.getImageData(0, 0, side, side);
    filterPixels(d, l);
    ctx.putImageData(d, 0, 0);
  }
}

/** The picture to send: WebP, or JPEG where WebP cannot be written, under the size limit. */
async function encode(img: ImageBitmap, l: Look, filters: boolean): Promise<Blob> {
  const c = document.createElement('canvas');
  c.width = OUT;
  c.height = OUT;
  draw(c.getContext('2d')!, img, l, OUT, filters);
  const b = await encodeUnder(c, MAX_BYTES, [0.86, 0.75, 0.6, 0.45]);
  if (b) return b;
  throw new Error(t('picture.too_big'));
}

export function PictureEditor({
  person,
  name,
  has,
  onClose,
  title,
  save: saveTo,
  remove: removeFrom,
  square,
  words,
}: {
  person: string;
  name: string;
  has: boolean;
  onClose: () => void;
  /** Another picture than a person's: its title, how it is kept and removed, and a square frame. */
  title?: string;
  save?: (picture: Blob) => Promise<void>;
  remove?: () => Promise<void>;
  square?: boolean;
  /** What the dialog says first, and what it says once the picture is saved or removed. */
  words?: { intro: string; saved: string; removed: string; remove: string };
}) {
  const [img, setImg] = useState<ImageBitmap | null>(null);
  const [look, setLook] = useState<Look>(PLAIN);
  const [busy, setBusy] = useState(false);
  const canvas = useRef<HTMLCanvasElement>(null);
  const file = useRef<HTMLInputElement>(null);
  const camera = useRef<HTMLInputElement>(null);
  const [filters] = useState(canvasFilters);
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const pinch = useRef<number | null>(null);
  const set = (p: Partial<Look>) => setLook((l) => ({ ...l, ...p }));

  // Draw the frame again whenever the photo or the look changes.
  useEffect(() => {
    const c = canvas.current;
    if (!c || !img) return;
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const side = Math.round(VIEW * dpr);
    if (c.width !== side) {
      c.width = side;
      c.height = side;
    }
    draw(c.getContext('2d')!, img, look, side, filters);
  }, [img, look]);

  const open = async (f: File | undefined) => {
    if (!f) return;
    try {
      // The photo as it was taken: turned as its camera says.
      const b = await createImageBitmap(f, { imageOrientation: 'from-image' });
      img?.close();
      setImg(b);
      setLook(PLAIN);
    } catch {
      toast({ tone: 'warn', text: t('picture.unreadable') });
    }
  };

  const down = (e: PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    pinch.current = null;
  };
  const move = (e: PointerEvent) => {
    const before = pointers.current.get(e.pointerId);
    if (!before) return;
    const now = { x: e.clientX, y: e.clientY };
    pointers.current.set(e.pointerId, now);
    const all = [...pointers.current.values()];
    if (all.length === 2) {
      const d = Math.hypot(all[0]!.x - all[1]!.x, all[0]!.y - all[1]!.y);
      if (pinch.current) setLook((l) => ({ ...l, zoom: Math.min(4, Math.max(1, (l.zoom * d) / pinch.current!)) }));
      pinch.current = d;
      return;
    }
    setLook((l) => ({ ...l, x: l.x + now.x - before.x, y: l.y + now.y - before.y }));
  };
  const up = (e: PointerEvent) => {
    pointers.current.delete(e.pointerId);
    pinch.current = null;
  };
  const wheel = (e: WheelEvent) => {
    e.preventDefault();
    setLook((l) => ({ ...l, zoom: Math.min(4, Math.max(1, l.zoom * (e.deltaY < 0 ? 1.08 : 1 / 1.08))) }));
  };

  const save = async () => {
    if (!img) return;
    setBusy(true);
    try {
      const picture = await encode(img, look, filters);
      if (saveTo) await saveTo(picture);
      else {
        await api.setPicture(person, picture);
        await loadPeople(true);
      }
      toast({ tone: 'ok', text: words?.saved ?? t('picture.saved') });
      onClose();
    } catch (e) {
      toast({ tone: 'warn', text: e instanceof Error && !('code' in e) ? e.message : errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    setBusy(true);
    try {
      if (removeFrom) await removeFrom();
      else {
        await api.removePicture(person);
        await loadPeople(true);
      }
      toast({ tone: 'ok', text: words?.removed ?? t('picture.removed') });
      onClose();
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  const range = (key: 'zoom' | 'brightness' | 'contrast' | 'saturation', label: string, min: number, max: number, step: number, shown: string) => (
    <label class="pic-range">
      <span class="pic-range-label">
        {label}
        <span class="num muted">{shown}</span>
      </span>
      <input type="range" min={min} max={max} step={step} value={look[key]} onInput={(e) => set({ [key]: Number((e.target as HTMLInputElement).value) })} />
    </label>
  );

  return (
    <Dialog
      open
      onClose={onClose}
      title={title ?? t('picture.title', { name })}
      footer={
        <>
          {has && (
            <Button variant="quiet" icon="trash" disabled={busy} onClick={() => void remove()}>
              {words?.remove ?? t('picture.remove')}
            </Button>
          )}
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" busy={busy} disabled={!img} onClick={() => void save()}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <input ref={file} type="file" accept="image/*" hidden onChange={(e) => void open((e.target as HTMLInputElement).files?.[0])} />
      <input ref={camera} type="file" accept="image/*" capture={square ? 'environment' : 'user'} hidden onChange={(e) => void open((e.target as HTMLInputElement).files?.[0])} />
      {!img ? (
        <div class="pic-start">
          <p class="muted small">{words?.intro ?? t('picture.intro')}</p>
          <div class="cluster">
            <Button icon="plus" variant="primary" onClick={() => file.current?.click()}>
              {t('picture.choose')}
            </Button>
            <Button icon="eye" onClick={() => camera.current?.click()}>
              {t('picture.take')}
            </Button>
          </div>
        </div>
      ) : (
        <div class="pic-edit">
          <div class="pic-frame" style={{ inlineSize: `${VIEW}px`, blockSize: `${VIEW}px` }}>
            <canvas
              ref={canvas}
              class="pic-canvas"
              style={{ inlineSize: `${VIEW}px`, blockSize: `${VIEW}px` }}
              onPointerDown={down}
              onPointerMove={move}
              onPointerUp={up}
              onPointerCancel={up}
              onWheel={wheel}
              aria-label={t('picture.frame')}
            />
            {!square && <span class="pic-ring" aria-hidden="true" />}
          </div>
          <p class="muted small">{t('picture.drag')}</p>
          <div class="pic-controls">
            {range('zoom', t('picture.zoom'), 1, 4, 0.01, `${Math.round(look.zoom * 100)} %`)}
            {range('brightness', t('picture.brightness'), 50, 150, 1, `${look.brightness} %`)}
            {range('contrast', t('picture.contrast'), 50, 150, 1, `${look.contrast} %`)}
            {range('saturation', t('picture.saturation'), 0, 200, 1, `${look.saturation} %`)}
          </div>
          <div class="cluster">
            <Button size="sm" icon="refresh" onClick={() => set({ turn: (look.turn + 1) % 4 })}>
              {t('picture.turn')}
            </Button>
            <Button size="sm" variant="quiet" onClick={() => setLook(PLAIN)}>
              {t('picture.reset')}
            </Button>
            <Button size="sm" variant="quiet" onClick={() => file.current?.click()}>
              {t('picture.other')}
            </Button>
          </div>
        </div>
      )}
    </Dialog>
  );
}
