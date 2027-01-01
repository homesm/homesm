// Adding or changing a place on the map (a zone, docs/contracts/api.md,
// "Zones and the map"), for a person who may configure the home: its name,
// its icon, where its middle is (a tap on the map, a drag of the pin, an
// address, or where this device is) and its size from four, which the circle
// shows as it changes. With More options, any size in metres and the
// coordinates typed; without, a size set so is said in a sentence and kept.
// The home's own circle takes only its size. Every zone is saved at once.
import { useState } from 'preact/hooks';
import { confirm, Dialog } from '../kit/dialog';
import { Icon } from '../kit/icons';
import { Button, Segmented, TextField, cx } from '../kit/kit';
import { lazyPart } from '../kit/lazy';
import { sourceOf } from '../map/lazy';
import '../map/search.css';
import '../kit/icon-pick.css';
import './map-page.css';
import { AddressSearch } from '../pages/settings/Where';
import { errorText } from '../state/errors';
import { moreOptions, setChoice } from '../state/menu';
import { system } from '../state/system';
import { num } from '../text/format';
import { t } from '../text/t';
import { distanceText, saveZones, SIZES, ZONE_ICONS, zoneIcon, type Zone, type Zones } from './whereabouts';

const PeopleMap = lazyPart(() => import('../map/PeopleMap').then((m) => m.PeopleMap));

/** The home's circle: sizes and limits. */
const HOME_SIZES = [50, 100, 250, 500];
const HOME_MIN = 30;
const HOME_MAX = 1000;
const MIN = 50;
const MAX = 50_000;

export function ZoneSheet({ zones, which, onClose }: { zones: Zones; which: Zone | 'new' | 'home'; onClose: () => void }) {
  const home = which === 'home';
  const start = typeof which === 'object' ? which : null;
  const [name, setName] = useState(start?.name ?? '');
  const [icon, setIcon] = useState(start?.icon ?? 'pin');
  const [at, setAt] = useState<{ latitude: number; longitude: number } | null>(
    home && zones.home ? { latitude: zones.home.latitude, longitude: zones.home.longitude } : start ? { latitude: start.latitude, longitude: start.longitude } : null,
  );
  const [radius, setRadius] = useState(home ? zones.home_radius : (start?.radius ?? 250));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [locating, setLocating] = useState(false);
  const more = moreOptions.value;
  const sizes = home ? HOME_SIZES : SIZES;
  const [min, max] = home ? [HOME_MIN, HOME_MAX] : [MIN, MAX];
  const homeName = system.value?.name || t('zones.home');
  const title = home ? t('zones.edit_home', { name: homeName }) : start ? t('zones.edit', { name: start.name }) : t('zones.new');
  const canLocate = 'geolocation' in navigator && window.isSecureContext;
  const locate = () => {
    setLocating(true);
    navigator.geolocation.getCurrentPosition(
      (p) => {
        setLocating(false);
        setAt({ latitude: Math.round(p.coords.latitude * 1e5) / 1e5, longitude: Math.round(p.coords.longitude * 1e5) / 1e5 });
      },
      () => {
        setLocating(false);
        setError(t('setup.location_denied'));
      },
      { enableHighAccuracy: true, timeout: 15000, maximumAge: 60000 },
    );
  };
  const others = zones.zones.filter((z) => z.id !== start?.id);
  const save = async () => {
    if (!home && !name.trim()) return setError(t('zones.name_needed'));
    if (!home && others.some((z) => z.name.trim().toLowerCase() === name.trim().toLowerCase())) return setError(t('zones.name_taken'));
    if (!home && !at) return setError(t('zones.where_needed'));
    if (!(radius >= min && radius <= max)) return setError(t('zones.radius_range', { min: num(min), max: num(max) }));
    setBusy(true);
    try {
      if (home) await saveZones(radius, zones.zones);
      else {
        const mine = { ...(start ? { id: start.id } : {}), name: name.trim(), icon, latitude: at!.latitude, longitude: at!.longitude, radius: Math.round(radius) };
        const list = start ? zones.zones.map((z) => (z.id === start.id ? mine : z)) : [...zones.zones, mine];
        await saveZones(zones.home_radius, list);
      }
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    if (!start) return;
    if (!(await confirm({ title: t('zones.remove', { name: start.name }), text: t('zones.remove_text'), yes: t('common.remove'), danger: true }))) return;
    try {
      await saveZones(zones.home_radius, zones.zones.filter((z) => z.id !== start.id));
      onClose();
    } catch (e) {
      setError(errorText(e));
    }
  };
  // The other circles, the home's first, so that the new one finds its place among them.
  const shownZones = home
    ? []
    : [
        ...(zones.home ? [{ key: zones.home.id, name: homeName, latitude: zones.home.latitude, longitude: zones.home.longitude, radius: zones.home_radius, icon: 'home' as const, home: true }] : []),
        ...others.map((z) => ({ key: z.id, name: z.name, latitude: z.latitude, longitude: z.longitude, radius: z.radius, icon: zoneIcon(z) })),
      ];
  return (
    <Dialog
      open
      onClose={onClose}
      title={title}
      size="lg"
      onSubmit={() => void save()}
      footer={
        <>
          {start && (
            <Button variant="quiet" icon="trash" onClick={() => void remove()}>
              {t('common.remove')}
            </Button>
          )}
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button variant="primary" type="submit" busy={busy}>
            {t('common.save')}
          </Button>
        </>
      }
    >
      <div class="stack">
        {home ? (
          <p class="small muted">{t('zones.home_hint')}</p>
        ) : (
          <>
            <TextField label={t('zones.name')} value={name} onValue={setName} placeholder={t('zones.name_placeholder')} maxLength={40} />
            <div class="field">
              <span class="field-label">{t('zones.icon')}</span>
              <div class="zone-icons" role="radiogroup" aria-label={t('zones.icon')}>
                {ZONE_ICONS.map((i) => (
                  <button type="button" key={i} role="radio" aria-checked={icon === i} class={cx('icon-opt', icon === i && 'is-on')} onClick={() => setIcon(i)} title={i}>
                    <Icon name={i} size={20} />
                  </button>
                ))}
              </div>
            </div>
          </>
        )}
        <fieldset class="stack-sm">
          <legend>{home ? t('zones.size') : t('zones.where')}</legend>
          {!home && system.value?.maps?.search !== false && <AddressSearch onPick={(p) => setAt({ latitude: p.latitude, longitude: p.longitude })} />}
          <PeopleMap
            source={sourceOf(system.value?.maps?.source)}
            zone={system.value?.time_zone}
            zones={shownZones}
            marks={[]}
            editing={at ? { ...at, radius } : null}
            onPick={home ? undefined : setAt}
            label={title}
            class="zone-map"
          />
          {!home && <p class="small">{at ? t('zones.where_set') : t('zones.where_hint')}</p>}
          {!home && canLocate && (
            <div class="place-actions">
              <Button size="sm" icon="pin" busy={locating} onClick={locate}>
                {t('zones.use_location')}
              </Button>
            </div>
          )}
        </fieldset>
        <div class="field">
          <span class="field-label">{t('zones.size')}</span>
          <Segmented label={t('zones.size')} value={String(radius)} onChange={(v) => setRadius(Number(v))} options={sizes.map((m) => ({ value: String(m), label: distanceText(m) }))} />
        </div>
        {!more && !sizes.includes(radius) && <p class="small muted">{t('zones.size_more', { distance: distanceText(radius) })}</p>}
        {more ? (
          <div class="stack-sm">
            <TextField label={t('zones.radius_exact')} value={String(radius)} onValue={(v) => setRadius(Number(v.replace(',', '.')) || 0)} inputMode="numeric" hint={t('zones.radius_range', { min: num(min), max: num(max) })} />
            {!home && at && (
              <div class="form-row">
                <TextField label={t('setup.latitude')} value={String(at.latitude)} onValue={(v) => setAt({ ...at, latitude: Number(v.replace(',', '.')) })} inputMode="decimal" />
                <TextField label={t('setup.longitude')} value={String(at.longitude)} onValue={(v) => setAt({ ...at, longitude: Number(v.replace(',', '.')) })} inputMode="decimal" />
              </div>
            )}
          </div>
        ) : (
          <button type="button" class="link-btn small" onClick={() => void setChoice({ more_options: true })}>
            {t('zones.more')}
          </button>
        )}
        {error && <p class="field-error">{error}</p>}
      </div>
    </Dialog>
  );
}
