// The page that asks, at /oauth/authorize: an AI assistant that connects
// from away (Claude on the web, in its apps, on the phone) sends the browser
// here. The person signs in as at home, sees who asks and where the browser
// goes afterwards, and chooses "View only" or "View and control"; nothing is
// chosen in advance, and Cancel tells the assistant no. An assistant that
// registered itself is shown with its host in the heading and the line that
// its name is its own word. The core checks the
// request and makes the code (POST /assistants/authorize); this page only
// passes the parameters it was opened with and sends the browser on.
import { useEffect, useState } from 'preact/hooks';
import { ApiError, request } from '../api/client';
import type { AssistantAuthorization, AssistantAuthorize } from '../api/types';
import { Button, Spinner } from '../kit/kit';
import { Logo } from '../kit/logo';
import { DeveloperMark } from '../shell/DeveloperMark';
import { SignIn } from '../shell/SignIn';
import { errorText } from '../state/errors';
import { readSystem, session, system } from '../state/system';
import { t } from '../text/t';

type Client = NonNullable<AssistantAuthorization['client']>;
type Level = 'see' | 'control';
type Decision = NonNullable<AssistantAuthorize['decision']>;

/** The parameters the page was opened with, as the assistant sent them. */
function asked(): AssistantAuthorize['request'] {
  const out: Record<string, string> = {};
  for (const [k, v] of new URLSearchParams(location.search)) if (!(k in out)) out[k] = v;
  return out as AssistantAuthorize['request'];
}

/** What the page says when the core does not take the request. */
function refusal(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.code === 'client_unknown') return t('consent.unknown_client');
    if (e.code === 'client_unreadable') return t('consent.unreadable_client');
    if (e.code === 'redirect_refused') return t('consent.redirect_refused');
    // What is wrong with the request of a client that registered itself:
    // the core does not send the browser on to it, and the page says so.
    if (e.code === 'invalid') return t('consent.request_refused');
    if (e.code === 'limit_reached') return e.retryAfter ? t('consent.wait') : t('consent.limit');
    if (e.code === 'not_found') return t('consent.not_here');
  }
  return errorText(e);
}

function ask(decision?: Decision) {
  const body: AssistantAuthorize = { request: asked(), ...(decision ? { decision } : {}) };
  return request<AssistantAuthorization>('POST', '/assistants/authorize', body, true, false, true, true);
}

export function AssistantConsent() {
  const person = session.value?.person;
  const [client, setClient] = useState<Client | null>(null);
  const [levels, setLevels] = useState<Level[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<Decision | null>(null);
  const [leaving, setLeaving] = useState(false);

  const answered = (a: AssistantAuthorization) => {
    if (a.redirect) {
      // The assistant's own address, with the code or with what was wrong.
      setLeaving(true);
      location.assign(a.redirect);
      return;
    }
    setClient(a.client ?? null);
    setLevels(a.levels ?? []);
  };
  const failed = (e: unknown) => {
    // The session ended meanwhile: sign in again, then the question again.
    if (e instanceof ApiError && e.status === 401) session.value = null;
    else setError(refusal(e));
  };

  useEffect(() => {
    if (!person) return;
    setError(null);
    ask().then(answered, failed);
  }, [person?.id]);

  const decide = async (decision: Decision) => {
    setBusy(decision);
    setError(null);
    try {
      answered(await ask(decision));
    } catch (e) {
      failed(e);
    } finally {
      setBusy(null);
    }
  };

  const home = system.value?.name || t('app.name');
  const head = (text: string) => (
    <header class="setup-head">
      <Logo />
      <div>
        <h1 class="setup-title">{home}</h1>
        <p class="muted">{text}</p>
      </div>
    </header>
  );

  if (!person)
    return (
      <div class="center-page">
        <div class="card signin form">
          {head(t('consent.signin'))}
          {/* Signed in here, the person is told what a stranger was not: the mark below follows it. */}
          <SignIn bare onDone={() => void readSystem()} />
        </div>
      </div>
    );

  return (
    <div class="center-page">
      <div class="card signin form">
        {head(t('consent.intro', { person: person.name }))}
        <DeveloperMark link={false} />
        {error && (
          <p class="banner tone-warn" role="alert">
            <span>{error}</span>
          </p>
        )}
        {!client && !error && <Spinner label={t('common.loading')} />}
        {leaving && client && <p class="muted">{t('consent.going', { host: client.redirect_host })}</p>}
        {client && !leaving && (
          <>
            {client.known_by === 'registration' ? (
              // A client that registered itself chose its own name: the host
              // stands in the heading beside it, and the page says that the
              // home cannot check the name.
              <>
                <h2 class="card-title">{t('consent.title_host', { name: client.name, host: client.host })}</h2>
                <p class="banner tone-warn" role="note">
                  <span>{t('consent.self_named', { name: client.name, host: client.host })}</span>
                </p>
                <p>{t('consent.as_you')}</p>
              </>
            ) : (
              <>
                <h2 class="card-title">{t('consent.title', { name: client.name })}</h2>
                <p>{t('consent.from', { name: client.name, host: client.host })}</p>
              </>
            )}
            {client.own_computer ? (
              <p class="banner tone-warn" role="note">
                <span>{t('consent.own_computer', { host: client.redirect_host })}</span>
              </p>
            ) : (
              <p class="muted small">{t('consent.back_to', { host: client.redirect_host })}</p>
            )}
            <ul class="stack-sm muted small">
              <li>{t('consent.protected')}</li>
              <li>{t('consent.provider')}</li>
              <li>{t('consent.withdraw')}</li>
            </ul>
            <div class="stack-sm">
              <Button size="lg" block busy={busy === 'see'} disabled={!!busy} onClick={() => void decide('see')}>
                {t('assistants.see')}
              </Button>
              <p class="muted small">{t('assistants.see_hint')}</p>
            </div>
            {levels.includes('control') && (
              <div class="stack-sm">
                <Button size="lg" block busy={busy === 'control'} disabled={!!busy} onClick={() => void decide('control')}>
                  {t('assistants.control')}
                </Button>
                <p class="muted small">{t('assistants.control_hint')}</p>
              </div>
            )}
            <Button variant="quiet" block busy={busy === 'deny'} disabled={!!busy} onClick={() => void decide('deny')}>
              {t('common.cancel')}
            </Button>
          </>
        )}
        {error && !client && (
          <a class="btn btn-secondary btn-block" href="/">
            <span class="btn-label">{t('consent.open_home')}</span>
          </a>
        )}
      </div>
    </div>
  );
}
