// The first run: the home's name and time zone, the first person (who becomes
// its administrator) and, if they want, where the home is (for sunrise and
// sunset). Three short steps on one page; nothing is sent until the last.
// Loaded when a home without a person is opened.
import { useState } from 'preact/hooks';
import { api, ApiError } from '../api/client';
import { Icon } from '../kit/icons';
import { Button, Field, PasswordField, SelectField, SwitchRow, TextField } from '../kit/kit';
import { PlaceChooser, usePlace, zoneOptions } from '../pages/settings/Where';
import { session } from '../state/system';
import { errorText } from '../state/errors';
import { browserTimeZone } from '../text/format';
import { lang, t } from '../text/t';
import { Logo } from '../kit/logo';
import { userFromName } from '../people/user-name';
import { LanguagePicker } from './LanguagePicker';

export function FirstRun({ onDone }: { onDone: () => void }) {
  const [step, setStep] = useState(0);
  const [home, setHome] = useState('');
  // A building with several flats, chosen on purpose: its common areas are the first home.
  const [building, setBuilding] = useState(false);
  const [zone, setZone] = useState(browserTimeZone());
  const [name, setName] = useState('');
  const [user, setUser] = useState('');
  const [userTouched, setUserTouched] = useState(false);
  const [password, setPassword] = useState('');
  const place = usePlace();
  // The weather for the home's place, on its first screen (docs/maps.md).
  const [weather, setWeather] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ field?: string; text: string } | null>(null);

  const shownUser = userTouched ? user : userFromName(name);
  const userOk = /^[a-z0-9._-]{2,32}$/.test(shownUser);
  const locOk = place.ok;

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const s = await api.setup({
        home_name: home.trim(),
        time_zone: zone,
        language: lang.value,
        person: { name: name.trim(), user: shownUser, password },
        ...(place.value ? { location: place.value } : {}),
        ...(place.value && weather ? { weather: { name: t('setup.weather_name') } } : {}),
        ...(building ? { building: true } : {}),
      });
      session.value = s;
      onDone();
    } catch (e) {
      const field = e instanceof ApiError ? e.field : undefined;
      setError({ field, text: errorText(e) });
      if (field?.startsWith('/person')) setStep(1);
      else if (field === '/home_name' || field === '/time_zone') setStep(0);
    } finally {
      setBusy(false);
    }
  };

  const fieldError = (f: string) => (error?.field === f ? error.text : null);
  const steps = [t('setup.step_home'), t('setup.step_you'), t('setup.step_place')];

  return (
    <div class="center-page setup">
      <div class="setup-card card">
        <header class="setup-head">
          <Logo />
          <div>
            <h1 class="setup-title">{t('setup.title')}</h1>
            <p class="muted">{t('setup.intro')}</p>
          </div>
        </header>
        <ol class="steps" aria-label={t('setup.progress')}>
          {steps.map((s, i) => (
            <li class={i === step ? 'is-on' : i < step ? 'is-done' : ''} aria-current={i === step ? 'step' : undefined} key={s}>
              <span class="step-dot">{i < step ? <Icon name="check" size={14} /> : i + 1}</span>
              <span class="step-label">{s}</span>
            </li>
          ))}
        </ol>
        {step === 0 && (
          <form
            class="form"
            onSubmit={(e) => {
              e.preventDefault();
              if (home.trim()) setStep(1);
            }}
          >
            <LanguagePicker />
            <TextField label={t(building ? 'setup.building_name' : 'setup.home_name')} hint={t(building ? 'setup.building_hint' : 'setup.home_name_hint')} value={home} onValue={setHome} maxLength={60} required autoFocus autoComplete="off" error={fieldError('/home_name')} />
            <button type="button" class="link-btn small" onClick={() => setBuilding(!building)}>
              {t(building ? 'setup.home_link' : 'setup.building_link')}
            </button>
            <SelectField label={t('setup.time_zone')} value={zone} onValue={setZone} options={zoneOptions(zone)} error={fieldError('/time_zone')} />
            <div class="form-actions">
              <Button type="submit" variant="primary" disabled={!home.trim()} icon="right">
                {t('common.next')}
              </Button>
            </div>
          </form>
        )}
        {step === 1 && (
          <form
            class="form"
            onSubmit={(e) => {
              e.preventDefault();
              if (name.trim() && userOk && password.length >= 10) setStep(2);
            }}
          >
            <p class="muted">{t('setup.you_intro')}</p>
            <TextField label={t('people.name')} value={name} onValue={setName} maxLength={60} required autoFocus autoComplete="name" error={fieldError('/person/name')} />
            <TextField
              label={t('people.user')}
              hint={t('people.user_hint')}
              value={shownUser}
              onValue={(v) => {
                setUserTouched(true);
                setUser(v.toLowerCase());
              }}
              autoComplete="username"
              autoCapitalize="none"
              spellcheck={false}
              maxLength={32}
              error={fieldError('/person/user') ?? (shownUser && !userOk ? t('people.user_invalid') : null)}
            />
            <PasswordField
              label={t('people.password')}
              hint={t('people.password_hint')}
              value={password}
              onValue={setPassword}
              autoComplete="new-password"
              minLength={10}
              maxLength={256}
              error={fieldError('/person/password') ?? (password && password.length < 10 ? t('people.password_short', { count: 10 - password.length }) : null)}
            />
            <div class="form-actions">
              <Button onClick={() => setStep(0)} icon="left">
                {t('common.back')}
              </Button>
              <Button type="submit" variant="primary" disabled={!name.trim() || !userOk || password.length < 10} icon="right">
                {t('common.next')}
              </Button>
            </div>
          </form>
        )}
        {step === 2 && (
          <form
            class="form"
            onSubmit={(e) => {
              e.preventDefault();
              if (locOk) void submit();
            }}
          >
            <p class="muted">{t('setup.place_intro')}</p>
            <PlaceChooser place={place} zone={zone} />
            {place.value && <SwitchRow label={t('setup.weather')} hint={t('setup.weather_hint')} checked={weather} onChange={setWeather} />}
            {error && !error.field && (
              <p class="field-error" role="alert">
                {error.text}
              </p>
            )}
            <Field label={t('setup.summary')}>
              {() => (
                <p class="setup-summary">
                  {t('setup.summary_text', { home: home.trim(), name: name.trim(), user: shownUser })}
                </p>
              )}
            </Field>
            <div class="form-actions">
              <Button onClick={() => setStep(1)} icon="left">
                {t('common.back')}
              </Button>
              <Button type="submit" variant="primary" busy={busy} disabled={!locOk} icon="check">
                {place.lat || place.lon ? t('setup.finish') : t('setup.finish_without')}
              </Button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
}
