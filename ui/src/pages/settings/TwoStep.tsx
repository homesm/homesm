// Settings → Signing in: the person's own second step. Turning it on asks
// for the password, shows the QR code of the secret's otpauth:// address for
// an authenticator app (and the secret, to type instead), takes the first
// code the app shows, then shows the recovery codes once. Turning it off asks
// for the password again. Loaded when the section is opened.
import { useState } from 'preact/hooks';
import { api, ApiError } from '../../api/client';
import type { SecondStepNew } from '../../api/types';
import { copyAndSay } from '../../kit/copy';
import { Button, Card, PasswordField, Pill, TextField } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { session } from '../../state/system';
import { toast } from '../../state/toasts';
import { when } from '../../text/format';
import { t } from '../../text/t';
import { StepQr } from '../StepParts';

type Stage = { at: 'idle' } | { at: 'password'; off: boolean } | { at: 'scan'; secret: SecondStepNew } | { at: 'codes'; codes: string[] };

/** The secret in groups of four, as an app's "enter a key" asks for it. */
const grouped = (s: string) => s.replace(/(.{4})(?=.)/g, '$1 ');

function RecoveryCodes({ codes, onDone }: { codes: string[]; onDone: () => void }) {
  const text = codes.join('\n');
  const download = () => {
    const url = URL.createObjectURL(new Blob([`${t('twostep.file_title')}\n\n${text}\n`], { type: 'text/plain' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = 'homesm-recovery-codes.txt';
    a.click();
    URL.revokeObjectURL(url);
  };
  return (
    <div class="stack-sm">
      <p>{t('twostep.codes_intro')}</p>
      <ol class="recovery-codes mono">
        {codes.map((c) => (
          <li key={c}>{c}</li>
        ))}
      </ol>
      <div class="cluster">
        <Button size="sm" icon="copy" onClick={() => void copyAndSay(text)}>
          {t('common.copy')}
        </Button>
        <Button size="sm" onClick={download}>
          {t('twostep.download')}
        </Button>
        <Button size="sm" variant="primary" onClick={onDone}>
          {t('twostep.codes_kept')}
        </Button>
      </div>
    </div>
  );
}

export function TwoStepSection() {
  const me = session.value?.person;
  const [stage, setStage] = useState<Stage>({ at: 'idle' });
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!me) return null;
  const on = !!me.second_step_set;
  const go = (s: Stage) => {
    setError(null);
    setPassword('');
    setCode('');
    setStage(s);
  };
  const reread = async () => {
    try {
      session.value = await api.session();
    } catch {
      /* the next page load reads it */
    }
  };
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(e instanceof ApiError && e.field === '/code' ? t('twostep.code_wrong') : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const withPassword = (off: boolean) =>
    run(async () => {
      if (off) {
        await api.secondStepOff(me.id, password);
        await reread();
        go({ at: 'idle' });
        toast({ tone: 'ok', text: t('twostep.turned_off') });
      } else go({ at: 'scan', secret: await api.secondStepStart(me.id, password) });
    });
  const confirmCode = () =>
    run(async () => {
      const r = await api.secondStepConfirm(me.id, code.replace(/\s/g, ''));
      await reread();
      go({ at: 'codes', codes: r.recovery_codes });
    });
  return (
    <Card title={t('settings.signin')} actions={<Pill tone={on ? 'ok' : 'neutral'}>{on ? t('twostep.on') : t('twostep.off')}</Pill>}>
      {stage.at === 'idle' && (
        <>
          <p>{on ? t('twostep.on_text') : t('twostep.intro')}</p>
          <div>
            <Button variant={on ? 'secondary' : 'primary'} icon={on ? 'unlock' : 'lock'} onClick={() => go({ at: 'password', off: on })}>
              {on ? t('twostep.turn_off') : t('twostep.turn_on')}
            </Button>
          </div>
        </>
      )}
      {stage.at === 'password' && (
        <form
          class="form"
          onSubmit={(e) => {
            e.preventDefault();
            if (password) void withPassword(stage.off);
          }}
        >
          <p>{stage.off ? t('twostep.off_text') : t('twostep.password_text')}</p>
          <PasswordField label={t('twostep.password')} value={password} onValue={setPassword} autoComplete="current-password" autoFocus required />
          {error && (
            <p class="field-error" role="alert">
              {error}
            </p>
          )}
          <div class="form-actions">
            <Button onClick={() => go({ at: 'idle' })}>{t('common.cancel')}</Button>
            <Button type="submit" variant={stage.off ? 'danger' : 'primary'} busy={busy} disabled={!password}>
              {stage.off ? t('twostep.turn_off') : t('twostep.next')}
            </Button>
          </div>
        </form>
      )}
      {stage.at === 'scan' && (
        <form
          class="form"
          onSubmit={(e) => {
            e.preventDefault();
            if (code.trim()) void confirmCode();
          }}
        >
          <p>{t('twostep.scan_text')}</p>
          <StepQr qr={{ text: stage.secret.address, caption: t('twostep.scan') }} />
          <p class="muted small">{t('twostep.key_text')}</p>
          <div class="secret">
            <code>{grouped(stage.secret.secret)}</code>
          </div>
          <TextField
            label={t('twostep.first_code')}
            hint={t('twostep.first_code_hint', { when: when(stage.secret.expires) })}
            value={code}
            onValue={setCode}
            inputMode="numeric"
            autoComplete="one-time-code"
            maxLength={8}
            required
          />
          {error && (
            <p class="field-error" role="alert">
              {error}
            </p>
          )}
          <div class="form-actions">
            <Button onClick={() => go({ at: 'idle' })}>{t('common.cancel')}</Button>
            <Button type="submit" variant="primary" busy={busy} disabled={!code.trim()}>
              {t('twostep.confirm')}
            </Button>
          </div>
        </form>
      )}
      {stage.at === 'codes' && <RecoveryCodes codes={stage.codes} onDone={() => go({ at: 'idle' })} />}
    </Card>
  );
}
