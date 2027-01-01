// Saving one conversation or all of the person's own as one ZIP file
// (docs/development/ui.md, "Chat"; docs/contracts/api.md, "Saving"):
// a part of chat loaded when a saving is first asked for, from
// "Who reads this" or Settings › Chat, and never at a wall panel.
// - The file is read with the session and handed to the browser as a
//   download once it is whole, so the page knows what the hub answered. While
//   it comes, a toast says how much has come, and its pieces join the file in
//   the browser's store as they come (LOOSE_MAX), not in the page's memory.
// - The hub makes one saving at a time in the installation: another one
//   running is answered `429 limit_reached` (`chat_export`) with
//   `retry_after_s`. The page says so and asks again after that long, at most
//   SAVE_TRIES times, then leaves it to the person with Try again.
// - A saving that ends before its file is whole (the hub ends the download as
//   failed when a read fails or the page took nothing for a minute) is said as
//   failed and nothing is handed over.
// - A sign-in that ended (401) leads to signing in, as every request does.
// - Inside the phone app the page does not come here: it navigates to the
//   file (api.ts saveZip), and the app takes it and streams it to disk.
import { ApiError, unauthorized, type ErrorShape } from '../api/client';
import { errorText } from '../state/errors';
import { panel } from '../state/panel';
import { toast } from '../state/toasts';
import { bytes } from '../text/format';
import { t } from '../text/t';

/** Times a saving is asked for when another one runs: the hub's one at a time ends within a minute or so, and the person can try again. */
export const SAVE_TRIES = 6;
/** How often at most the toast says how much has come: a file of many pieces does not redraw on each. */
export const SAID_EVERY_MS = 500;
/** Bytes held as loose pieces before they join the file being made: the browser keeps a file's bytes in its own store (Chromium on its disk when they are many), so the page's own memory holds at most these. */
export const LOOSE_MAX = 8 * 1024 * 1024;
/** How long the file's address is kept after it is handed over: a browser that takes it a moment later still finds it. */
const KEEP_ADDRESS_MS = 60_000;
/** The name the file gets when the hub names none. */
const FALLBACK_NAME = 'homesm-chat.zip';
const KEY = 'chat-save';

/** One saving at a time from this page, as the hub makes one at a time. */
let running = false;

/** The file's name from the hub's `Content-Disposition: attachment; filename="…"`. */
export function fileName(disposition: string | null): string {
  const m = /filename="?([^";]+)"?/i.exec(disposition ?? '');
  return m?.[1]?.trim() || FALLBACK_NAME;
}

/**
 * Saves the ZIP at `url` (a conversation's saving or all of the person's).
 * `wait` is how the page waits, before a retry and before it lets go of the
 * file's address (the tests give their own); `now` the clock the toast's pace
 * reads. Answers whether a file was handed over.
 */
export async function save(url: string, wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms)), now = () => Date.now()): Promise<boolean> {
  if (panel.peek() || running) return false;
  running = true;
  const again = { label: t('common.try_again'), run: () => void save(url, wait, now) };
  toast({ key: KEY, tone: 'info', text: t('chat.save.running'), ttl: 0 });
  try {
    for (let n = 1; ; n++) {
      let r: Response;
      try {
        r = await fetch(url, { credentials: 'same-origin', headers: { 'X-Requested-With': 'homesm' } });
      } catch {
        throw new ApiError(0, 'network');
      }
      if (!r.ok) {
        // A sign-in that ended leads to signing in, as every request does.
        if (r.status === 401) unauthorized();
        const e = ((await r.json().catch(() => null)) as ErrorShape | null)?.error;
        const err = new ApiError(r.status, e?.code ?? 'internal', e?.field, e?.message, e?.retry_after_s, undefined, undefined, e?.limit);
        if (err.code !== 'limit_reached' || err.limit !== 'chat_export') throw err;
        if (n >= SAVE_TRIES) {
          toast({ key: KEY, tone: 'warn', text: t('chat.save.still_busy'), ttl: 0, actions: [again] });
          return false;
        }
        const s = Math.max(1, err.retryAfter ?? 5);
        toast({ key: KEY, tone: 'info', text: t('chat.save.busy', { count: s }), ttl: 0 });
        await wait(s * 1000);
        continue;
      }
      const zip = { type: 'application/zip' };
      let file = new Blob([], zip);
      const pieces: BlobPart[] = [];
      let got = 0;
      let loose = 0;
      let said = now();
      const reader = r.body?.getReader();
      if (reader)
        for (;;) {
          let piece: ReadableStreamReadResult<Uint8Array>;
          try {
            piece = await reader.read();
          } catch {
            // The hub ended the download as failed: nothing that seems whole is handed over.
            toast({ key: KEY, tone: 'warn', text: t('chat.save.broke'), ttl: 0, actions: [again] });
            return false;
          }
          if (piece.done) break;
          pieces.push(piece.value as Uint8Array<ArrayBuffer>);
          got += piece.value.length;
          loose += piece.value.length;
          if (loose >= LOOSE_MAX) {
            file = new Blob([file, ...pieces.splice(0)], zip);
            loose = 0;
          }
          if (now() - said >= SAID_EVERY_MS) {
            said = now();
            toast({ key: KEY, tone: 'info', text: t('chat.save.came', { size: bytes(got) }), ttl: 0 });
          }
        }
      file = new Blob([file, ...pieces], zip);
      const a = document.createElement('a');
      a.href = URL.createObjectURL(file);
      a.download = fileName(r.headers.get('Content-Disposition'));
      a.click();
      toast({ key: KEY, tone: 'ok', text: t('chat.save.done', { size: bytes(file.size) }) });
      // Let go once the browser has surely taken it.
      void wait(KEEP_ADDRESS_MS).then(() => URL.revokeObjectURL(a.href));
      return true;
    }
  } catch (e) {
    toast({ key: KEY, tone: 'warn', text: t('chat.save.failed', { why: errorText(e) }), ttl: 0, actions: [again] });
    return false;
  } finally {
    running = false;
  }
}
