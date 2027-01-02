// "Choose a picture": a file picker that sends the photo to the home
// (pictures.ts) and answers its id. For backgrounds and picture cards.
import { useState } from 'preact/hooks';
import { Icon } from '../kit/icons';
import { cx } from '../kit/kit';
import { ApiError } from '../api/client';
import { errorText } from '../state/errors';
import { toast } from '../state/toasts';
import { addPicture } from './pictures';

export function PictureButton({ label, primary, onPicked }: { label: string; primary?: boolean; onPicked: (picture: string) => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <label class={cx('btn', primary ? 'btn-primary' : 'btn-secondary', 'btn-sm', 'file-btn', busy && 'is-busy')} aria-busy={busy || undefined}>
      {busy ? <span class="spinner" aria-hidden="true" /> : <Icon name="picture" size={16} />}
      <span class="btn-label">{label}</span>
      <input
        type="file"
        accept="image/*"
        class="visually-hidden"
        disabled={busy}
        onChange={async (e) => {
          const input = e.currentTarget as HTMLInputElement;
          const file = input.files?.[0];
          if (!file) return;
          setBusy(true);
          try {
            onPicked(await addPicture(file));
          } catch (err) {
            toast({ tone: 'warn', text: err instanceof ApiError ? errorText(err) : err instanceof Error ? err.message : errorText(err) });
          } finally {
            setBusy(false);
            // The same file can be chosen again.
            input.value = '';
          }
        }}
      />
    </label>
  );
}
