// Signing in with a user name and password, and the second step's code when
// the person has one (or a recovery code in its place). The browser gets a
// session cookie; this device then appears in the person's list of signed-in
// devices under a readable name. When the person may not use the home now
// (outside their hours, away from its network), the page says why.
import { signal } from '@preact/signals';
import { useState } from 'preact/hooks';
import { api, ApiError } from '../api/client';
import { Button, PasswordField, TextField } from '../kit/kit';
import { Logo } from '../kit/logo';
import { errorText } from '../state/errors';
import { session, system } from '../state/system';
import { t } from '../text/t';
import { LanguagePicker } from './LanguagePicker';

/** Why the person was signed out of the home, said above the form. */
export const signInNotice = signal<string | null>(null);

/** "Firefox on Windows": the name this browser gets in the list of signed-in devices. */
function deviceName(): string {
  const ua = navigator.userAgent;
  const browser = /Edg\//.test(ua) ? 'Edge' : /Firefox\//.test(ua) ? 'Firefox' : /Chrome\//.test(ua) ? 'Chrome' : /Safari\//.test(ua) ? 'Safari' : t('signin.browser');
  const os = /Android/.test(ua) ? 'Android' : /iPhone|iPad/.test(ua) ? 'iOS' : /Windows/.test(ua) ? 'Windows' : /Mac OS/.test(ua) ? 'macOS' : /Linux/.test(ua) ? 'Linux' : '';
  return os ? t('signin.device_name', { browser, os }) : browser;
}

/** The sign-in page; `bare`, the form alone, for a dialog (leaving a wall panel). */
export function SignIn({ onDone, bare = false }: { onDone: () => void; bare?: boolean }) {
  const [user, setUser] = useState('');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [needCode, setNeedCode] = useState(false);
  const [recovery, setRecovery] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      session.value = await api.signIn({ user: user.trim().toLowerCase(), password, device_name: deviceName(), ...(needCode && code ? { code } : {}) });
      signInNotice.value = null;
      onDone();
    } catch (e) {
      if (e instanceof ApiError && e.field === '/code' && !needCode) {
        setNeedCode(true);
      } else if (e instanceof ApiError && e.status === 401) setError(needCode ? t('signin.wrong_code') : t('signin.wrong'));
      else setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const form = (
      <form
        class={bare ? 'form' : 'card signin form'}
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        {!bare && (
          <header class="setup-head">
            <Logo />
            <div>
              <h1 class="setup-title">{system.value?.name || t('app.name')}</h1>
              <p class="muted">{t('signin.intro')}</p>
            </div>
          </header>
        )}
        <TextField label={t('people.user')} value={user} onValue={setUser} autoComplete="username" autoCapitalize="none" spellcheck={false} required autoFocus maxLength={64} />
        <PasswordField label={t('people.password')} value={password} onValue={setPassword} autoComplete="current-password" required maxLength={256} />
        {signInNotice.value && (
          <p class="banner tone-warn" role="status">
            {signInNotice.value}
          </p>
        )}
        {needCode &&
          (recovery ? (
            <TextField label={t('signin.recovery_code')} hint={t('signin.recovery_hint')} value={code} onValue={setCode} autoComplete="off" autoCapitalize="none" spellcheck={false} maxLength={16} autoFocus />
          ) : (
            <TextField label={t('signin.code')} hint={t('signin.code_hint')} value={code} onValue={setCode} inputMode="numeric" autoComplete="one-time-code" maxLength={16} autoFocus />
          ))}
        {needCode && (
          <button
            type="button"
            class="link-btn small"
            onClick={() => {
              setRecovery(!recovery);
              setCode('');
            }}
          >
            {recovery ? t('signin.use_app_code') : t('signin.use_recovery')}
          </button>
        )}
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <Button type="submit" variant="primary" size="lg" block busy={busy} disabled={!user || !password}>
          {t('signin.submit')}
        </Button>
        {!bare && <LanguagePicker />}
      </form>
  );
  return bare ? form : <div class="center-page">{form}</div>;
}
