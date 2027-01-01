// Settings › Adaptive lighting, for those who may configure the home
// (docs/contracts/api.md, "Adaptive Lighting"): the rooms and the single
// lights whose white follows the sun's colour through the day, the lights
// left out, how warm and how cool, and whether the light dims through the
// evening; the colour of this moment, and each light that follows with its
// pause. Loaded when the section is shown.
import { useEffect, useState } from 'preact/hooks';
import type { AdaptiveLighting, AdaptiveLightingSettings, PartRef } from '../../api/types';
import { api } from '../../api/client';
import { Button, Card, SelectField, Slider, Spinner, SwitchRow } from '../../kit/kit';
import { Link } from 'wouter-preact';
import { adaptive, canFollow, pausedText, placeHolds, resumeLight, settingsOf, useAdaptive } from '../../state/adaptive';
import { devices, places, useTopics } from '../../state/live';
import { errorText } from '../../state/errors';
import { toast } from '../../state/toasts';
import { compare, percent, quantity, time } from '../../text/format';
import { deviceName, partName } from '../../text/names';
import { t } from '../../text/t';

/** Places and lights the core takes at most. */
const MAX_PLACES = 50;
const MAX_LIGHTS = 200;

type Edit = Required<AdaptiveLightingSettings>;

const key = (r: PartRef) => `${r.device}/${r.part}`;

/** A light's name, as its device and part are called. */
function lightName(r: PartRef): string {
  const d = (devices.value ?? []).find((x) => x.id === r.device);
  const p = d?.parts.find((x) => x.id === r.part);
  return d && p ? partName(d, p) : r.device;
}

/** What the moment gives, and when it next changes. */
function nowText(a: AdaptiveLighting): string {
  if (!a.now) return t('adaptive.needs_location');
  const what = a.brightness ? `${quantity(a.now.kelvin, 'kelvin', 0)} · ${percent(a.now.level)}` : quantity(a.now.kelvin, 'kelvin', 0);
  return a.now.next_step ? t('adaptive.now_next', { now: what, time: time(a.now.next_step) }) : t('adaptive.now', { now: what });
}

export function AdaptiveLightingSection() {
  useTopics('places', 'devices');
  useAdaptive();
  const [e, setE] = useState<Edit | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const saved = adaptive.value;
  useEffect(() => {
    api.adaptiveLighting().then(
      (a) => {
        adaptive.value = a;
        setE(settingsOf(a));
      },
      (x) => setError(errorText(x)),
    );
  }, []);
  if (!e || !saved)
    return <Card title={t('settings.adaptive')}>{error ? <p class="field-error">{error}</p> : <Spinner />}</Card>;
  const set = (x: Partial<Edit>) => setE({ ...e, ...x });
  const rooms = (places.value ?? []).filter((p) => p.type !== 'home').sort((a, b) => compare(a.name, b.name));
  const flipPlace = (id: string) => set({ places: e.places.includes(id) ? e.places.filter((x) => x !== id) : [...e.places, id].slice(0, MAX_PLACES) });
  const inPlaces = (place?: string | null) => !!place && e.places.some((p) => placeHolds(p, place));
  // Lights that can be chosen alone: those that can follow, not already in a chosen room.
  const choosable = (devices.value ?? []).flatMap((d) =>
    d.parts
      .filter((p) => canFollow(d, p, e.brightness) && !inPlaces(d.place) && !e.lights.some((r) => r.device === d.id && r.part === p.id))
      .map((p) => ({ value: `${d.id}/${p.id}`, label: partName(d, p), group: deviceName(d) })),
  );
  const add = (v: string) => {
    const [device, part] = v.split('/');
    if (device && part) set({ lights: [...e.lights, { device, part }].slice(0, MAX_LIGHTS) });
  };
  const changed = JSON.stringify(e) !== JSON.stringify(settingsOf(saved));
  const tooClose = e.coolest - e.warmest < 100;
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const a = await api.setAdaptiveLighting(e);
      adaptive.value = a;
      setE(settingsOf(a));
      toast({ tone: 'ok', text: t('common.saved') });
    } catch (x) {
      setError(errorText(x));
    } finally {
      setBusy(false);
    }
  };
  const resume = async (r: PartRef) => {
    try {
      await resumeLight(r.device, r.part);
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    }
  };
  return (
    <Card title={t('settings.adaptive')}>
      <p class="muted small">{t('adaptive.intro')}</p>
      {saved.needs_location ? (
        <p class="field-error">
          {t('adaptive.needs_location')} <Link href="/settings/home">{t('adaptive.set_location')}</Link>
        </p>
      ) : (
        <p class="small">{nowText(saved)}</p>
      )}
      <form
        class="form"
        onSubmit={(x) => {
          x.preventDefault();
          if (!tooClose) void save();
        }}
      >
        <fieldset class="stack-sm">
          <legend>{t('adaptive.rooms')}</legend>
          <div class="chips" role="group" aria-label={t('adaptive.rooms')}>
            {rooms.map((p) => (
              <button type="button" class="chip" aria-pressed={e.places.includes(p.id)} key={p.id} onClick={() => flipPlace(p.id)}>
                {p.name}
              </button>
            ))}
          </div>
          <p class="muted small">{t('adaptive.rooms_hint')}</p>
        </fieldset>
        <fieldset class="stack-sm">
          <legend>{t('adaptive.lights')}</legend>
          {e.lights.length > 0 && (
            <div class="list">
              {e.lights.map((r) => (
                <div class="row" key={key(r)}>
                  <span class="row-text">
                    <span class="row-title">{lightName(r)}</span>
                  </span>
                  <span class="row-end">
                    <Button size="sm" variant="quiet" icon="x" onClick={() => set({ lights: e.lights.filter((x) => key(x) !== key(r)) })}>
                      {t('common.remove')}
                    </Button>
                  </span>
                </div>
              ))}
            </div>
          )}
          {choosable.length > 0 && <SelectField label={t('adaptive.add_light')} value="" placeholder={t('adaptive.add_light_pick')} options={choosable} onValue={add} />}
          {e.except.length > 0 && (
            <>
              <p class="small">{t('adaptive.except')}</p>
              <div class="list">
                {e.except.map((r) => (
                  <div class="row" key={key(r)}>
                    <span class="row-text">
                      <span class="row-title">{lightName(r)}</span>
                    </span>
                    <span class="row-end">
                      <Button size="sm" variant="quiet" onClick={() => set({ except: e.except.filter((x) => key(x) !== key(r)) })}>
                        {t('adaptive.include')}
                      </Button>
                    </span>
                  </div>
                ))}
              </div>
            </>
          )}
        </fieldset>
        <fieldset class="stack-sm">
          <legend>{t('adaptive.colour')}</legend>
          <Slider label={t('adaptive.warmest')} value={e.warmest} min={1500} max={6500} step={100} track="track-kelvin" format={(v) => quantity(v, 'kelvin', 0)} onCommit={(warmest) => set({ warmest })} />
          <Slider label={t('adaptive.coolest')} value={e.coolest} min={2000} max={10000} step={100} track="track-kelvin" format={(v) => quantity(v, 'kelvin', 0)} onCommit={(coolest) => set({ coolest })} />
          {tooClose && <p class="field-error">{t('adaptive.too_close')}</p>}
          <p class="muted small">{t('adaptive.colour_hint')}</p>
        </fieldset>
        <fieldset class="stack-sm">
          <legend>{t('adaptive.brightness')}</legend>
          <SwitchRow label={t('adaptive.dim_evening')} hint={t('adaptive.dim_evening_hint')} checked={e.brightness} onChange={(brightness) => set({ brightness })} />
          <Slider label={t('adaptive.lowest')} value={e.lowest_level} min={1} max={100} format={(v) => percent(v)} onCommit={(lowest_level) => set({ lowest_level })} disabled={!e.brightness} />
        </fieldset>
        {error && (
          <p class="field-error" role="alert">
            {error}
          </p>
        )}
        <div class="form-actions">
          <Button type="submit" variant="primary" busy={busy} disabled={!changed || tooClose}>
            {t('common.save')}
          </Button>
        </div>
      </form>
      {saved.following.length > 0 && (
        <div class="stack-sm">
          <h3 class="control-title">{t('adaptive.following', { count: saved.following.length })}</h3>
          <div class="list">
            {saved.following.map((l) => (
              <div class="row" key={key(l)}>
                <span class="row-text">
                  <span class="row-title">{lightName(l)}</span>
                  <span class="row-sub">
                    {l.paused.length
                      ? pausedText(l.paused, false)
                      : [l.kelvin !== undefined ? quantity(l.kelvin, 'kelvin', 0) : '', l.level !== undefined ? percent(l.level) : ''].filter(Boolean).join(' · ')}
                  </span>
                </span>
                {l.paused.length > 0 && (
                  <span class="row-end">
                    <Button size="sm" variant="quiet" icon="refresh" onClick={() => void resume(l)}>
                      {t('adaptive.resume')}
                    </Button>
                  </span>
                )}
              </div>
            ))}
          </div>
        </div>
      )}
      <p class="muted small">{t('adaptive.quiet_note')}</p>
    </Card>
  );
}
