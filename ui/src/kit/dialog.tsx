// Dialogs on the native <dialog>: the browser traps focus and closes on
// Escape. On a phone a dialog rises from the bottom as a sheet.
import type { ComponentChildren } from 'preact';
import { signal } from '@preact/signals';
import { useId, useLayoutEffect, useRef } from 'preact/hooks';
import { t } from '../text/t';
import { Icon } from './icons';
import { Button, cx } from './kit';

interface DialogProps {
  open: boolean;
  onClose: () => void;
  title: ComponentChildren;
  children?: ComponentChildren;
  footer?: ComponentChildren;
  size?: 'sm' | 'md' | 'lg';
  /** The body becomes a form, so Enter submits. */
  onSubmit?: () => void;
  description?: ComponentChildren;
  /** Stands above the title: whose words the title and the dialog are, when they are not HomeSM's. */
  mark?: ComponentChildren;
}

/**
 * The modal dialogs open now, the last on top. A modal dialog keeps the page outside it inert:
 * the toasts stand in the topmost one (shell/Toasts.tsx), where they are read out and pressed.
 */
export const openDialogs = signal<HTMLDialogElement[]>([]);

export function Dialog({ open, onClose, title, children, footer, size = 'md', onSubmit, description, mark }: DialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const tid = useId();
  useLayoutEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    else if (!open && d.open) d.close();
    const others = openDialogs.value.filter((x) => x !== d);
    openDialogs.value = d.open ? [...others, d] : others;
    return () => {
      openDialogs.value = openDialogs.value.filter((x) => x !== d);
    };
  }, [open]);
  // Many are drawn only while they are open. One taken out of the page is closed first, while it still stands in it:
  // only closing gives the focus back to what opened it.
  const gone = useRef(false);
  useLayoutEffect(() => {
    const d = ref.current;
    return () => {
      gone.current = true;
      if (d?.open) d.close();
    };
  }, []);

  const content = (
    <>
      <header class="dlg-head">
        <div class="dlg-titles">
          {mark}
          <h2 id={tid} class="dlg-title">
            {title}
          </h2>
          {description && <p class="dlg-desc">{description}</p>}
        </div>
        <button type="button" class="icon-btn" aria-label={t('common.close')} title={t('common.close')} onClick={onClose}>
          <Icon name="x" />
        </button>
      </header>
      <div class="dlg-body">{children}</div>
      {footer && <footer class="dlg-foot">{footer}</footer>}
    </>
  );

  return (
    <dialog
      ref={ref}
      class={cx('dlg', `dlg-${size}`)}
      aria-labelledby={tid}
      // The browser says "closed" a moment after it closed: a dialog opened again since (the next sheet of a picker) stays open.
      // One taken out of the page was closed by whoever drew it.
      onClose={(e) => open && !gone.current && !(e.currentTarget as HTMLDialogElement).open && onClose()}
      onClick={(e) => {
        // A press on the backdrop closes; one on a toast, which stands in the dialog, does not.
        if (e.target === ref.current) onClose();
      }}
    >
      {open &&
        (onSubmit ? (
          <form
            class="dlg-inner"
            onSubmit={(e) => {
              e.preventDefault();
              onSubmit();
            }}
          >
            {content}
          </form>
        ) : (
          <div class="dlg-inner">{content}</div>
        ))}
    </dialog>
  );
}

interface ConfirmRequest {
  title: string;
  text?: string;
  yes: string;
  /** The other button, "Cancel" when left out. */
  no?: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
}
const confirmState = signal<ConfirmRequest | null>(null);

/** Asks before something that cannot be undone. */
export function confirm(o: Omit<ConfirmRequest, 'resolve'>): Promise<boolean> {
  return new Promise((resolve) => {
    confirmState.value = { ...o, resolve };
  });
}

export function ConfirmHost() {
  const c = confirmState.value;
  const done = (ok: boolean) => {
    c?.resolve(ok);
    confirmState.value = null;
  };
  return (
    <Dialog
      open={!!c}
      onClose={() => done(false)}
      title={c?.title ?? ''}
      size="sm"
      footer={
        <>
          <Button onClick={() => done(false)}>{c?.no ?? t('common.cancel')}</Button>
          <Button variant={c?.danger ? 'danger' : 'primary'} onClick={() => done(true)}>
            {c?.yes}
          </Button>
        </>
      }
    >
      {c?.text && <p>{c.text}</p>}
    </Dialog>
  );
}
