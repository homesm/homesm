// While editing: the picture behind the home screen or behind one page, how
// strongly the page's colour covers it and whether it is out of focus, shown
// as it will look; and the look of the edited layer (home/Look.tsx). Each
// change shows on the screen behind at once and is a step of Undo.
import { signal } from '@preact/signals';
import { api } from '../../api/client';
import { Dialog } from '../../kit/dialog';
import { Button, Segmented, Slider, SwitchRow, cx } from '../../kit/kit';
import { look } from '../../state/look';
import { percent } from '../../text/format';
import { t } from '../../text/t';
import { DIM } from '../Backdrop';
import { LookFields } from '../Look';
import { PictureButton } from '../PictureButton';
import { background, mine, pageOf } from '../screen';
import { setBackground, setLook } from './ops';

/** Whose picture is being chosen: the home screen's, or a page's. */
export const backgroundAsk = signal<{ page?: string } | null>(null);
/** Whether the look of the edited layer is being chosen. */
export const lookAsk = signal(false);

export function BackgroundDialog() {
  const a = backgroundAsk.value;
  if (!a) return null;
  const page = a.page ? pageOf(a.page) : undefined;
  if (a.page && !page) return null;
  const close = () => (backgroundAsk.value = null);
  const own = a.page ? page!.background : background.value;
  const b = own ?? null;
  // A page: the home screen's, one of its own, or none.
  const kind = !a.page ? null : own === undefined ? 'home' : own ? 'own' : 'none';
  const set = (x: typeof own) => setBackground(a.page, x);
  const shown = b ?? (kind === 'home' ? background.value : null);
  return (
    <Dialog open size="sm" title={t('look.background')} onClose={close} footer={<Button variant="primary" onClick={close}>{t('common.done')}</Button>}>
      {kind && (kind !== 'own' || background.value) && (
        <Segmented
          label={t('look.background')}
          value={kind === 'own' ? null : kind}
          onChange={(k) => set(k === 'home' ? undefined : null)}
          options={[
            { value: 'home', label: t('look.background_as_home') },
            { value: 'none', label: t('look.background_none') },
          ]}
        />
      )}
      {shown && (
        <div class="look-picture" aria-hidden="true">
          <div class={cx('backdrop', shown.blur && 'is-blur')}>
            <img src={api.screenPictureUrl(shown.picture)} alt="" />
            <span style={{ opacity: String((shown.dim ?? DIM) / 100) }} />
          </div>
          <span class="look-picture-words">{page?.name || t('nav.home')}</span>
        </div>
      )}
      <div class="cluster">
        <PictureButton label={t(b ? 'look.other_picture' : 'look.choose_picture')} primary={!b} onPicked={(picture) => set({ ...b, picture })} />
        {b && (
          <Button size="sm" variant="quiet" icon="trash" onClick={() => set(null)}>
            {t('common.remove')}
          </Button>
        )}
      </div>
      {b ? (
        <>
          <Slider
            label={t('look.dim')}
            value={b.dim ?? DIM}
            max={90}
            step={5}
            format={(v) => percent(v)}
            onCommit={(dim) => {
              const { dim: _d, ...rest } = b;
              void _d;
              set(dim === DIM ? rest : { ...rest, dim });
            }}
          />
          <SwitchRow
            label={t('look.blur')}
            hint={t('look.blur_hint')}
            checked={!!b.blur}
            onChange={(on) => {
              const { blur: _b, ...rest } = b;
              void _b;
              set(on ? { ...rest, blur: true } : rest);
            }}
          />
        </>
      ) : (
        <p class="small muted">{t(a.page ? 'look.background_page_hint' : 'look.background_home_hint')}</p>
      )}
    </Dialog>
  );
}

export function LookDialog() {
  if (!lookAsk.value) return null;
  const close = () => (lookAsk.value = false);
  return (
    <Dialog open size="sm" title={t('settings.look')} onClose={close} footer={<Button variant="primary" onClick={close}>{t('common.done')}</Button>}>
      <LookFields value={look.value} own={mine.value.look ?? {}} onChange={setLook} />
    </Dialog>
  );
}
