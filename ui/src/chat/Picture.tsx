// A message's picture, in each of its states (docs/development/ui.md,
// "Chat"): a camera's still that is coming, a
// camera that did not answer, a picture the keeping time took away (also when
// the core first says so with 410), a camera the reader may not see now (403),
// and the picture itself: its small form in the conversation (a camera's
// still, which has none, scaled), and the whole one in a view of the page
// itself, never in a new tab (inside the phone app a tab would leave the app
// and its sign-in). The view (PictureView.tsx, loaded when a picture is first
// opened) shows the writer and the time, saves the picture to the device, and
// closes by Escape, a tap outside it and Back, giving the focus back to the
// picture it was opened from. Its text names who it is from
// and when ("Picture from Amy, 18:42"); a camera's still the reader may not
// see says only that, naming no camera.
//
// A picture is fetched with the person's session (the page's own cookie,
// nothing in its address) and held as an object address only while it is
// shown: when the message is removed, the picture expires or the
// conversation goes, the address is revoked and its bytes are let go.
import { useEffect, useRef, useState } from 'preact/hooks';
import { Icon } from '../kit/icons';
import { lazyPart } from '../kit/lazy';
import { panel } from '../state/panel';
import { time } from '../text/format';
import { t } from '../text/t';
import { chatUrl, type Message } from './api';

/** A picture fetched: its object address and type, or the status the core refused it with (0: no answer). */
export type Got ={ url: string; type: string } | { status: number };

/** Fetches a picture while `src` is given, as an object address revoked when it changes or the picture goes. */
export function useFetched(src: string | undefined): Got | undefined {
  const [got, setGot] = useState<Got | undefined>();
  useEffect(() => {
    setGot(undefined);
    if (!src) return;
    const stop = new AbortController();
    let made: string | undefined;
    fetch(src, { credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm' }, signal: stop.signal })
      .then(async (r) => {
        if (stop.signal.aborted) return;
        if (!r.ok) return setGot({ status: r.status });
        const b = await r.blob();
        if (stop.signal.aborted) return;
        made = URL.createObjectURL(b);
        setGot({ url: made, type: b.type });
      })
      .catch(() => void (stop.signal.aborted || setGot({ status: 0 })));
    return () => {
      stop.abort();
      if (made) URL.revokeObjectURL(made);
    };
  }, [src]);
  return got;
}

/**
 * How far beyond what is seen a picture is fetched, and kept: half a screen. A conversation holds up to 1,000 messages
 * (sync.ts MESSAGES_MAX) and a camera's still is up to 2 MiB, so only the pictures in or near the view hold bytes.
 */
const NEAR = '50% 0px';

/** Whether the element is in or near the view; where the browser cannot tell, always. */
function useNear(ref: { current: Element | null }): boolean {
  const [near, setNear] = useState(typeof IntersectionObserver !== 'function');
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver(
      (seen) => {
        const last = seen[seen.length - 1];
        if (last) setNear(last.isIntersecting);
      },
      { rootMargin: NEAR },
    );
    io.observe(el);
    return () => io.disconnect();
  }, []);
  return near;
}

const state = (icon: 'clock' | 'warn' | 'eyeoff' | 'archive', text: string, busy = false) => (
  <p class="chat-pic-state" role={busy ? 'status' : undefined}>
    <Icon name={icon} size={16} />
    {text}
  </p>
);

/** What a refusal of a picture says: taken away by the keeping time (410), a camera the reader may not see (403), or not loaded. */
export const refusal = (status: number) => (status === 410 ? state('archive', t('chat.pic.gone')) : status === 403 ? state('eyeoff', t('chat.picture_hidden')) : state('warn', t('chat.pic.failed')));

/** The view of a picture whole, loaded when a picture is first opened. */
const View = lazyPart(() => import('./PictureView').then((x) => x.PictureView));

export function Picture({ m, from }: { m: Message; from: string }) {
  const a = m.attachment;
  if (!a || a.kind !== 'picture') return a ? <p class="chat-pic-state">{t('chat.pic.unknown')}</p> : null;
  if (a.hidden) return state('eyeoff', t('chat.picture_hidden'));
  if (a.gone) return state('archive', t('chat.pic.gone'));
  if (a.state === 'coming') return state('clock', t('chat.pic.coming'), true);
  if (a.state === 'no_answer') return state('warn', t('chat.pic.no_answer'));
  if (!a.id) return state('warn', t('chat.pic.unknown'));
  return <Shown key={a.id} id={a.id} small={!!a.small} width={a.width} height={a.height} from={from} at={m.at} />;
}

function Shown({ id, small, width, height, from, at }: { id: string; small: boolean; width?: number; height?: number; from: string; at: string }) {
  // A page in panel mode names its panel: a camera's still shows only when that camera's card is on the screen the panel shows.
  const pn = panel.value?.id;
  const [open, setOpen] = useState(false);
  const opener = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const near = useNear(box);
  // What the core said stays said: a picture no longer kept, or a camera the reader may not see, is not asked again on each scroll.
  const [said, setSaid] = useState<number | undefined>();
  // Fetched while in or near the view (or open), let go when it leaves it.
  const inline = useFetched(said === undefined && (near || open) ? (small ? chatUrl.small(id, pn) : chatUrl.picture(id, pn)) : undefined);
  useEffect(() => {
    if (inline && 'status' in inline && (inline.status === 410 || inline.status === 403)) setSaid(inline.status);
  }, [inline]);
  const refused = said ?? (inline && 'status' in inline ? inline.status : undefined);
  const alt = t('chat.pic.alt', { name: from, time: time(at) });
  const close = () => {
    setOpen(false);
    opener.current?.focus();
  };
  // The box stays while the picture is drawn, so that what is seen of it is known whatever it shows.
  if (refused !== undefined) return <div ref={box}>{refusal(refused)}</div>;
  return (
    <div ref={box}>
      <button ref={opener} type="button" class="chat-pic" aria-haspopup="dialog" title={t('chat.pic.open')} onClick={() => setOpen(true)}>
        {inline && 'url' in inline ? (
          <img src={inline.url} alt={alt} width={width} height={height} decoding="async" />
        ) : (
          <span class="chat-pic-wait" role="img" aria-label={alt} style={width && height ? { aspectRatio: `${width} / ${height}` } : undefined} />
        )}
      </button>
      {open && <View id={id} small={small} width={width} height={height} from={from} at={at} pn={pn} inline={inline} close={close} />}
    </div>
  );
}
