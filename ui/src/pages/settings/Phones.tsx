// Settings › Phones: phones with the HomeSM app paired to this home
// (docs/contracts/app-link.md), not the presence module's phones on the
// Wi-Fi. A person sees and removes their own. "Add a phone" is offered on
// the home network only: it shows the pairing code as a QR code (drawn by
// the core, `POST /qr`) and as text, then names the phone that used it with
// the six digits it must show too, to pair or refuse; a code another device
// tried says so, and offers to start again. The list and the pairing are the topic `phones` of the
// event connection, the whole of it each time; nothing is asked on a timer.
// Loaded when the section is first opened.
import { signal } from '@preact/signals';
import { useEffect, useState } from 'preact/hooks';
import { request } from '../../api/client';
import type { components } from '../../api/schema';
import { copyAndSay } from '../../kit/copy';
import { confirm } from '../../kit/dialog';
import { Button, Card, Row, Spinner } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { onTopic, useTopics } from '../../state/live';
import { session } from '../../state/system';
import { toast } from '../../state/toasts';
import { date, relative, when } from '../../text/format';
import { t } from '../../text/t';
import { StepQr } from '../StepParts';

type Phones = components['schemas']['Phones'];
type Phone = components['schemas']['Phone'];
type PairingStarted = components['schemas']['PairingStarted'];

/** The person's phones and their pairing, as the core last said them. */
const phones = signal<Phones | null>(null);

onTopic('phones', (m) => {
  if (m.data && typeof m.data === 'object') phones.value = m.data as Phones;
});

function PhoneRow({ phone }: { phone: Phone }) {
  const remove = async () => {
    if (!(await confirm({ title: t('phones.remove_title', { name: phone.name }), text: t('phones.remove_text'), yes: t('phones.remove'), danger: true }))) return;
    try {
      await request<void>('DELETE', `/phones/${encodeURIComponent(phone.id)}`);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    }
  };
  return (
    <Row
      icon="phone"
      title={phone.name}
      sub={[phone.model, t('phones.paired', { when: date(phone.paired) }), phone.last_seen ? t('phones.last_seen', { when: relative(phone.last_seen) }) : null].filter(Boolean).join(' · ')}
      end={
        <Button size="sm" variant="quiet" onClick={() => void remove()}>
          {t('phones.remove')}
        </Button>
      }
    />
  );
}

export function PhonesSection() {
  useTopics('phones');
  const [code, setCode] = useState<PairingStarted | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    request<Phones>('GET', '/phones').then(
      (p) => {
        if (!phones.value) phones.value = p;
      },
      (e: unknown) => setError(errorText(e)),
    );
  }, []);
  const state = phones.value;
  const pairing = state?.pairing ?? null;
  // The code is shown while its pairing waits; once it ended it is gone.
  const showing = code && pairing ? code : null;
  const atHome = session.value?.home_network === true;
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const add = () => run(async () => setCode(await request<PairingStarted>('POST', '/phones/pairing')));
  const stop = () =>
    run(async () => {
      await request<void>('DELETE', '/phones/pairing');
      setCode(null);
    });
  const pair = () =>
    run(async () => {
      const phone = await request<Phone>('POST', '/phones/pairing/confirm');
      setCode(null);
      toast({ tone: 'ok', text: t('phones.paired_toast', { name: phone.name }) });
    });
  return (
    <Card
      title={t('settings.phones')}
      actions={
        atHome && !pairing ? (
          <Button size="sm" variant="primary" icon="plus" busy={busy} onClick={() => void add()}>
            {t('phones.add')}
          </Button>
        ) : undefined
      }
    >
      <p class="muted small">{t('phones.intro')}</p>
      {!state && !error && <Spinner />}
      {state && !state.phones.length && !pairing && <p class="muted">{t('phones.none')}</p>}
      {state && state.phones.length > 0 && (
        <div class="list">
          {state.phones.map((p) => (
            <PhoneRow key={p.id} phone={p} />
          ))}
        </div>
      )}
      {!atHome && <p class="muted small">{t('phones.at_home_only')}</p>}
      {pairing && (
        <div class="stack-sm">
          <p>
            <strong>{t('phones.home_network_note')}</strong>
          </p>
          {pairing.state === 'waiting' && showing && (
            <>
              <StepQr qr={{ text: showing.code, caption: t('phones.scan') }} />
              <p class="muted small">{t('phones.code_text')}</p>
              <div class="secret">
                <code>{showing.code}</code>
              </div>
              <div class="cluster">
                <Button size="sm" icon="copy" onClick={() => void copyAndSay(showing.code)}>
                  {t('common.copy')}
                </Button>
              </div>
              <p class="muted small">{t('phones.expires', { when: when(pairing.expires) })}</p>
            </>
          )}
          {pairing.state === 'waiting' && !showing && <p class="muted">{t('phones.waiting')}</p>}
          {pairing.state === 'connected' && (
            <>
              <p role="status">{t('phones.connected', { name: pairing.name ?? '', model: pairing.model ?? '' })}</p>
              <p>
                <strong>{t('phones.compare', { digits: `${(pairing.compare ?? '').slice(0, 3)} ${(pairing.compare ?? '').slice(3)}` })}</strong>
              </p>
              <p class="muted small">{t('phones.compare_hint')}</p>
            </>
          )}
          {pairing.state === 'taken' && (
            <p class="field-error" role="alert">
              {t('phones.taken')}
            </p>
          )}
          <div class="cluster">
            {pairing.state === 'connected' && (
              <Button variant="primary" busy={busy} onClick={() => void pair()}>
                {t('phones.confirm_same')}
              </Button>
            )}
            {pairing.state === 'taken' && atHome && (
              <Button variant="primary" busy={busy} onClick={() => void add()}>
                {t('phones.start_again')}
              </Button>
            )}
            <Button busy={busy && pairing.state !== 'connected'} onClick={() => void stop()}>
              {pairing.state === 'connected' ? t('phones.refuse') : pairing.state === 'taken' ? t('phones.close') : t('phones.cancel')}
            </Button>
          </div>
        </div>
      )}
      {error && (
        <p class="field-error" role="alert">
          {error}
        </p>
      )}
    </Card>
  );
}
