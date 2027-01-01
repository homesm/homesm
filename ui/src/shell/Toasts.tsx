import { render } from 'preact';
import { useLayoutEffect, useMemo } from 'preact/hooks';
import { openDialogs } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { closeToast, toasts } from '../state/toasts';
import '../state/undo';
import { t } from '../text/t';

const ICON = { ok: 'check', warn: 'warn', danger: 'warn', info: 'info' } as const;

/**
 * The toasts. While a modal dialog is open they stand in the topmost one, since the dialog keeps
 * the page outside it inert: there they are read out and can be pressed. Else they stand in the
 * page. One live region, moved, never shown again: a toast is announced once.
 */
export function Toasts() {
  const host = useMemo(() => {
    const div = document.createElement('div');
    div.className = 'toasts';
    div.setAttribute('aria-live', 'polite');
    return div;
  }, []);
  const top = openDialogs.value.at(-1);
  useLayoutEffect(() => {
    const parent = top ?? document.body;
    if (host.parentNode !== parent) parent.appendChild(host);
  }, [top]);
  useLayoutEffect(() => {
    render(<List />, host);
    return () => {
      render(null, host);
      host.remove();
    };
  }, []);
  return null;
}

function List() {
  return (
    <>
      {toasts.value.map((x) => (
        <div class={`toast toast-${x.tone ?? 'info'}`} key={x.id} role={x.tone === 'danger' ? 'alert' : 'status'}>
          <Icon name={ICON[x.tone ?? 'info']} size={18} />
          <div class="toast-body">
            <span class="toast-text">{x.text}</span>
            {x.detail && <span class="toast-detail">{x.detail}</span>}
            {x.actions && x.actions.length > 0 && (
              <div class="toast-actions">
                {x.actions.map((a) => (
                  <button
                    type="button"
                    key={a.label}
                    onClick={() => {
                      closeToast(x.id);
                      void a.run();
                    }}
                  >
                    {a.label}
                  </button>
                ))}
              </div>
            )}
          </div>
          <button type="button" class="icon-btn" aria-label={t('common.close')} onClick={() => closeToast(x.id)}>
            <Icon name="x" size={16} />
          </button>
        </div>
      ))}
    </>
  );
}
