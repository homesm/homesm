// Copying a text for the person, the one way every page does it: through the
// clipboard where the browser offers it (a page over HTTPS or on this
// machine), else through a selected field. A copy the browser did not allow
// is said in one sentence of its own, never as the home's failure.
import { toast } from '../state/toasts';
import { t } from '../text/t';

/**
 * Copies a text and answers whether it was copied. The field of the second
 * way is put inside `within`, else inside the open dialog when there is one:
 * outside a modal dialog nothing can take the focus or a selection.
 */
export async function copyText(text: string, within?: HTMLElement | null): Promise<boolean> {
  try {
    if (!navigator.clipboard) throw new Error('no clipboard');
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement('textarea');
    try {
      area.value = text;
      area.setAttribute('readonly', '');
      area.style.position = 'fixed';
      area.style.insetBlockStart = '0';
      area.style.opacity = '0';
      (within ?? document.querySelector('dialog[open]') ?? document.body).append(area);
      area.focus();
      area.select();
      area.setSelectionRange(0, text.length);
      return document.execCommand('copy');
    } catch {
      return false;
    } finally {
      area.remove();
    }
  }
}

/**
 * Copies a text that is still being made (an export the home answers): the clipboard's write
 * starts within the press, which a browser asks of a copy (Safari always), and takes the text
 * when it comes. Where the browser cannot take a text still being made, or does not allow it,
 * the text is copied the other way once it is there. `make` is called once: one press asks for
 * one export. Answers the text and whether it was copied.
 */
export async function copyMade(make: () => Promise<string>, within?: HTMLElement | null): Promise<{ text: string; copied: boolean }> {
  const made = make();
  if (navigator.clipboard?.write && typeof ClipboardItem !== 'undefined') {
    try {
      await navigator.clipboard.write([new ClipboardItem({ 'text/plain': made.then((text) => new Blob([text], { type: 'text/plain' })) })]);
      return { text: await made, copied: true };
    } catch {
      /* not allowed, or no text still being made: the other way, below */
    }
  }
  const text = await made;
  return { text, copied: await copyText(text, within) };
}

/**
 * Selects the whole text of an element shown on the page, for the person to copy by hand where
 * the browser did not allow a copy: the element takes the focus, and its text is the selection.
 */
export function selectText(el: HTMLElement): void {
  el.focus();
  window.getSelection?.()?.selectAllChildren(el);
}

/** Says that the browser did not allow a copy: once, as a later one takes its place. */
export const sayCopyRefused = () => toast({ tone: 'warn', text: t('common.copy_refused'), key: 'copy-refused' });

/** Copies a text and says what came of it: `done` when it was copied, else that the browser did not allow it. */
export async function copyAndSay(text: string, done: string = t('common.copied'), within?: HTMLElement | null): Promise<boolean> {
  const copied = await copyText(text, within);
  if (copied) toast({ tone: 'ok', text: done });
  else sayCopyRefused();
  return copied;
}
