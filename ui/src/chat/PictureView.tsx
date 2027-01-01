// A message's picture whole, in a view of the page itself (docs/development/
// ui.md, "Chat"), loaded when a picture is first opened: the
// writer and the time, saving the picture to the device, and closing by
// Escape, a tap outside it and Back; the picture it was opened from gets the
// focus back (Picture.tsx).
import { useEffect } from 'preact/hooks';
import { Dialog } from '../kit/dialog';
import { time } from '../text/format';
import { t } from '../text/t';
import { chatUrl } from './api';
import { refusal, useFetched, type Got } from './Picture';

export function PictureView({ id, small, width, height, from, at, pn, inline, close }: { id: string; small: boolean; width?: number; height?: number; from: string; at: string; pn?: string; inline: Got | undefined; close: () => void }) {
  // The whole picture, while the view is open: a camera's still, which has no small form, is already whole.
  const fetched = useFetched(small ? chatUrl.picture(id, pn) : undefined);
  const whole = small ? fetched : inline;
  const alt = t('chat.pic.alt', { name: from, time: time(at) });

  // Back closes the view: it stands on a step of the page's history of its own, taken back when it closes otherwise.
  useEffect(() => {
    history.pushState({ chatPicture: id }, '');
    addEventListener('popstate', close);
    return () => {
      removeEventListener('popstate', close);
      if ((history.state as { chatPicture?: string } | null)?.chatPicture === id) history.back?.();
    };
  }, []);

  const ext = whole && 'type' in whole ? (whole.type === 'image/png' ? 'png' : whole.type === 'image/webp' ? 'webp' : 'jpg') : 'jpg';
  return (
    <Dialog
      open
      size="lg"
      onClose={close}
      title={t('chat.pic.whole', { name: from, time: time(at) })}
      footer={
        // A wall panel is shared by the home: nothing is saved there.
        !pn &&
        whole &&
        'url' in whole && (
          <a class="btn btn-secondary" href={whole.url} download={`picture-${id}.${ext}`}>
            <span class="btn-label">{t('chat.pic.save')}</span>
          </a>
        )
      }
    >
      {!whole ? (
        <p class="chat-quiet" role="status">
          {t('chat.pic.loading')}
        </p>
      ) : 'status' in whole ? (
        refusal(whole.status)
      ) : (
        <img class="chat-pic-whole" src={whole.url} alt={alt} width={width} height={height} />
      )}
    </Dialog>
  );
}
