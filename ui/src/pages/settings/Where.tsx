// A time zone and a location, as Settings › Home asks for the installation's,
// Settings › Homes for a home's own and the first run for the first: the zone
// from the browser's list, the place on a map (docs/maps.md), found by its
// address, taken from this device or typed.
import { useState } from 'preact/hooks';
import { api, ApiError } from '../../api/client';
import { Button, SelectField, TextField } from '../../kit/kit';
import { LazyMap, sourceOf, type Pin } from '../../map/lazy';
import '../../map/search.css';
import { system } from '../../state/system';
import { browserTimeZone, num, timeZones } from '../../text/format';
import { lang, t } from '../../text/t';
import { offered, sameZone, zoneText } from '../../text/zone-names';

export interface Place {
  latitude: number;
  longitude: number;
}

/** The time zones to choose from, by today's names; the one chosen stands in the list as it was saved, by an old name or today's, and also when it is not offered. */
export function zoneOptions(value: string): { value: string; label: string }[] {
  const zones = offered(timeZones()).map((z) => (sameZone(z, value) ? value : z));
  return (zones.includes(value) ? zones : [value, ...zones]).map((z) => ({ value: z, label: zoneText(z) }));
}

/** A time zone, with a word when it is not this browser's. */
export function ZoneField({ value, onValue }: { value: string; onValue: (z: string) => void }) {
  return (
    <SelectField
      label={t('setup.time_zone')}
      value={value}
      onValue={onValue}
      options={zoneOptions(value)}
      hint={sameZone(value, browserTimeZone()) ? undefined : t('settings.zone_differs', { zone: zoneText(browserTimeZone()) })}
    />
  );
}

/** Latitude and longitude as typed: whether they make a place, and which. */
export function usePlace(start?: { latitude?: number; longitude?: number } | null) {
  const [lat, setLat] = useState(start?.latitude !== undefined ? String(start.latitude) : '');
  const [lon, setLon] = useState(start?.longitude !== undefined ? String(start.longitude) : '');
  const latN = Number(lat.replace(',', '.'));
  const lonN = Number(lon.replace(',', '.'));
  const ok = (!lat && !lon) || (!Number.isNaN(latN) && !Number.isNaN(lonN) && lat !== '' && lon !== '' && Math.abs(latN) <= 90 && Math.abs(lonN) <= 180);
  const value: Place | null = lat && lon && ok ? { latitude: latN, longitude: lonN } : null;
  return { lat, lon, setLat, setLon, ok, value };
}

/** The location's fields, as Settings asks for them: the place chooser
 * under a legend. */
export function PlaceFields({ place, zone }: { place: ReturnType<typeof usePlace>; zone?: string }) {
  return (
    <fieldset class="stack-sm">
      <legend>{t('settings.location')}</legend>
      <p class="muted small">{t('setup.place_intro')}</p>
      <PlaceChooser place={place} zone={zone} />
    </fieldset>
  );
}

/** The home's place, chosen rather than typed: an address search, the map
 * with its pin, this device's location where the browser gives it, and the
 * coordinates behind a link for whoever has them. */
export function PlaceChooser({ place, zone }: { place: ReturnType<typeof usePlace>; zone?: string }) {
  const [typing, setTyping] = useState(false);
  const [locating, setLocating] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  // Browsers give a location only on a secure page: over the hub's plain
  // address the button would only ever say no.
  const canLocate = 'geolocation' in navigator && window.isSecureContext;
  const maps = system.value?.maps;
  const service = maps?.source === 'openstreetmap' ? 'OpenStreetMap' : 'OpenFreeMap';
  // Four decimals, about ten metres, however the place was found.
  const pin = (p: Pin) => {
    place.setLat(String(Math.round(p.latitude * 1e4) / 1e4));
    place.setLon(String(Math.round(p.longitude * 1e4) / 1e4));
    setNote(null);
  };
  const locate = () => {
    setLocating(true);
    setNote(null);
    navigator.geolocation.getCurrentPosition(
      (p) => {
        setLocating(false);
        pin({ latitude: p.coords.latitude, longitude: p.coords.longitude });
      },
      () => {
        setLocating(false);
        setNote(t('setup.location_denied'));
      },
      { enableHighAccuracy: false, timeout: 15000, maximumAge: 600000 },
    );
  };
  // A place typed wrong keeps its fields open, with the reason.
  const open = typing || !place.ok;
  const v = place.value;
  return (
    <div class="stack-sm">
      {maps?.search !== false && <AddressSearch onPick={pin} />}
      <LazyMap pin={v} onPin={pin} source={sourceOf(maps?.source)} zone={zone} label={t('map.label')} />
      <p class="small" aria-live="polite">
        {v ? t('map.pinned', { place: `${num(v.latitude, 4)}, ${num(v.longitude, 4)}` }) : t('map.pick')}
      </p>
      <div class="place-actions">
        {canLocate && (
          <Button size="sm" icon="pin" busy={locating} onClick={locate}>
            {t('setup.use_location')}
          </Button>
        )}
        {v && (
          <button
            type="button"
            class="link-btn small"
            onClick={() => {
              place.setLat('');
              place.setLon('');
            }}
          >
            {t('map.remove_pin')}
          </button>
        )}
        <button type="button" class="link-btn small" aria-expanded={open} onClick={() => setTyping(!open)}>
          {open ? t('map.coordinates_hide') : t('map.coordinates_type')}
        </button>
      </div>
      {note && <p class="field-hint">{note}</p>}
      {open && (
        <div class="form-row">
          <TextField label={t('setup.latitude')} value={place.lat} onValue={place.setLat} inputMode="decimal" placeholder={num(51.516, 3)} />
          <TextField label={t('setup.longitude')} value={place.lon} onValue={place.setLon} inputMode="decimal" placeholder={num(-0.132, 3)} />
        </div>
      )}
      {!place.ok && <p class="field-error">{t('setup.location_invalid')}</p>}
      <p class="muted small">{t('map.hint', { service })}</p>
    </div>
  );
}

/** Places an address search found. */
interface Found {
  title: string;
  latitude: number;
  longitude: number;
}

/** A typed address, looked up through the home's machine (docs/maps.md). */
export function AddressSearch({ onPick }: { onPick: (p: Pin) => void }) {
  const [q, setQ] = useState('');
  const [busy, setBusy] = useState(false);
  const [found, setFound] = useState<Found[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const find = async () => {
    const text = q.trim();
    if (!text || busy) return;
    setBusy(true);
    setNote(null);
    setFound([]);
    try {
      const r = await api.mapSearch(text, lang.value);
      setFound(r);
      if (r.length === 0) setNote(t('map.search_none'));
    } catch (e) {
      setNote(e instanceof ApiError && e.code === 'too_many_attempts' ? t('map.search_wait') : t('map.search_failed'));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="stack-sm">
      <div class="map-search">
        <TextField
          label={t('map.search')}
          value={q}
          onValue={setQ}
          enterKeyHint="search"
          onKeyDown={(e) => {
            // Inside a settings form: Enter searches instead of saving.
            if (e.key === 'Enter') {
              e.preventDefault();
              void find();
            }
          }}
        />
        <Button icon="search" busy={busy} onClick={() => void find()}>
          {t('map.search_button')}
        </Button>
      </div>
      {found.length > 0 && (
        <ul class="map-results">
          {found.map((p) => (
            <li key={`${p.latitude},${p.longitude}`}>
              <button
                type="button"
                class="map-result"
                onClick={() => {
                  onPick({ latitude: p.latitude, longitude: p.longitude });
                  setFound([]);
                }}
              >
                {p.title}
              </button>
            </li>
          ))}
        </ul>
      )}
      {note && <p class="field-hint">{note}</p>}
    </div>
  );
}
