// The writing field's picture (docs/development/ui.md, "Chat"):
// one file field that chooses a file or takes a photo (the device's
// own chooser offers both), opened from the sheet of "+" (AddLink.tsx),
// offered only while the home answers and never
// queued; one picture a message, which may have no words. The picture is made
// anew on the device first (remake.ts) and shown from there; while it goes,
// "Sending the picture…" with Stop; a refusal is said in words and the
// picture stays to send again. Its object address is let go as soon as the
// picture is sent, taken away, replaced, or the field goes.
import type { RefObject } from 'preact';
import { useEffect } from 'preact/hooks';
import { ApiError } from '../api/client';
import { Button, IconButton } from '../kit/kit';
import { errorText } from '../state/errors';
import { t } from '../text/t';
import type { Made } from './remake';

/** How long the core keeps a picture uploaded and not yet in a message (10 minutes): after that it is uploaded again. */
export const UNUSED_MS = 10 * 60_000;

/** A picture in the writing field: being made, not made (why), or made and ready, being uploaded (`stop` ends it) or being written. */
export type Pick =
  | { state: 'making' }
  | { state: 'failed'; why: string }
  | {
      state: 'ready' | 'uploading' | 'writing';
      made: Made;
      /** The object address of the picture as made, the preview. */
      url: string;
      /** The message's key: the same for every try of this message. */
      key: string;
      /** The picture the core keeps for it, and when it was uploaded. */
      kept?: { id: string; at: number };
      stop?: AbortController;
      /** Why the last try did not go, in words. */
      why?: string;
    };
export type Ready = Extract<Pick, { made: Made }>;

/** What the core's refusal of a picture or its message says to the person. */
export function pictureWords(e: unknown): string {
  if (!(e instanceof ApiError)) return t('chat.pic.unreadable');
  // `too_large` (413); the status too, for a proxy in front of the hub that answers 413 itself.
  if (e.code === 'too_large' || e.status === 413) return t('chat.pic.too_large');
  if (e.code === 'storage_low') return t('chat.why.storage_low');
  if (e.code === 'invalid') return t('chat.pic.invalid');
  if (e.code === 'limit_reached' && e.limit === 'chat_uploads') return e.retryAfter ? t('chat.pic.uploads_wait', { seconds: e.retryAfter }) : t('chat.pic.uploads_many');
  if (e.code === 'limit_reached' && e.limit === 'chat_pace' && e.retryAfter) return t('chat.pic.pace', { seconds: e.retryAfter });
  return errorText(e);
}

/** The file field that takes a picture; `input` is pressed for the person by the sheet of "+", in their own press. */
export function PictureField({ input, chosen }: { input: RefObject<HTMLInputElement>; chosen: (f: File) => void }) {
  return (
    <input
      ref={input}
      type="file"
      accept="image/*"
      hidden
      onChange={(e) => {
        const el = e.currentTarget as HTMLInputElement;
        const f = el.files?.[0];
        // The original is read once, by the canvas: the field lets it go.
        el.value = '';
        if (f) chosen(f);
      }}
    />
  );
}

/** The picture in the writing field: its preview and state, Stop while it is uploaded, and taking it away. */
export function Attached({ p, drop }: { p: Pick; drop: () => void }) {
  const url = 'url' in p ? p.url : undefined;
  // The preview's bytes go with it.
  useEffect(() => () => void (url && URL.revokeObjectURL(url)), [url]);
  if (p.state === 'making')
    return (
      <p class="chat-attached chat-quiet" role="status">
        {t('chat.pic.making')}
      </p>
    );
  if (p.state === 'failed')
    return (
      <div class="chat-attached">
        <p class="chat-pic-why" role="alert">
          {p.why}
        </p>
        <IconButton icon="x" size="sm" label={t('common.close')} onClick={drop} />
      </div>
    );
  return (
    <div class="chat-attached">
      <img class="chat-attached-img" src={p.url} alt={t('chat.pic.preview')} width={p.made.width} height={p.made.height} />
      <div class="chat-attached-what">
        {p.state === 'uploading' ? (
          <>
            <span role="status">{t('chat.pic.uploading')}</span>
            <Button size="sm" onClick={() => p.stop?.abort()}>
              {t('chat.pic.stop')}
            </Button>
          </>
        ) : p.state === 'writing' ? (
          <span role="status">{t('chat.sending')}</span>
        ) : (
          p.why && (
            <p class="chat-pic-why" role="alert">
              {p.why}
            </p>
          )
        )}
      </div>
      {p.state === 'ready' && <IconButton icon="x" size="sm" label={t('chat.pic.take_away')} onClick={drop} />}
    </div>
  );
}
