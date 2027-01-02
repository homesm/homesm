// Moving into a flat with an invitation (`/move-in?code=…`, the address its
// QR code holds; docs/contracts/api.md, "Moving in and moving out"). Signed
// out: the code, a user name and a password make a new sign-in. Signed in
// already (someone who lives in another flat here): the code alone. Either
// way the person runs the flat from then on. Loaded when the page is opened.
import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import { moves } from '../api/building';
import { Button, PasswordField, TextField } from '../kit/kit';
import { Logo } from '../kit/logo';
import { errorText } from '../state/errors';
import { session, system } from '../state/system';
import { t } from '../text/t';

/** `onDone` after a new sign-in; signed in already, the page starts again in the flat. */
export function MoveIn({ onDone }: { onDone?: () => void }) {
  const [code, setCode] = useState(() => new URLSearchParams(location.search).get('code') ?? '');
  const [user, setUser] = useState('');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const signedIn = !!session.value;
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const s = await moves.accept(signedIn ? { code: code.trim() } : { code: code.trim(), user: user.trim().toLowerCase(), password });
      history.replaceState(null, '', '/');
      if (signedIn || !onDone) {
        location.assign('/');
        return;
      }
      session.value = s;
      onDone();
    } catch (e) {
      setError(e instanceof ApiError && e.field === '/code' ? t('movein.wrong_code') : errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="center-page">
      <form
        class="card signin form"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <header class="setup-head">
          <Logo />
          <div>
            <h1 class="setup-title">{system.value?.name || t('app.name')}</h1>
            <p class="muted">{signedIn ? t('movein.signed_in', { name: session.value?.person.name ?? '' }) : t('movein.text')}</p>
          </div>
        </header>
        <TextField label={t('movein.code')} value={code} onValue={setCode} autoComplete="off" autoCapitalize="none" spellcheck={false} required maxLength={40} autoFocus={!code} />
        {!signedIn && (
          <>
            <TextField label={t('people.user')} value={user} onValue={setUser} autoComplete="username" autoCapitalize="none" spellcheck={false} required maxLength={64} autoFocus={!!code} />
            <PasswordField label={t('people.password')} value={password} onValue={setPassword} autoComplete="new-password" required maxLength={256} />
          </>
        )}
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <Button type="submit" variant="primary" size="lg" block busy={busy} disabled={!code.trim() || (!signedIn && (!user || !password))}>
          {signedIn ? t('movein.join') : t('movein.submit')}
        </Button>
      </form>
    </div>
  );
}
