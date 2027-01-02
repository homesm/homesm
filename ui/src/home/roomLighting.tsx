// A room's lighting on its page: whether its lights follow the sun's colour
// (Adaptive Lighting), turned on and off here by those who may configure the
// home; and its Room Lighting, what it does now, with the way to its screen
// (`/room/<id>/lighting`). Loaded when the room has lights.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { Device, Place } from '../api/types';
import { Card, LinkButton, SwitchRow } from '../kit/kit';
import { adaptive, canFollow, placeHolds, setPlaceFollows, useAdaptive } from '../state/adaptive';
import { errorText } from '../state/errors';
import { roomLighting, roomLightingOf, useRoomLighting } from '../state/roomLighting';
import { may } from '../state/system';
import { toast } from '../state/toasts';
import { quantity } from '../text/format';
import { t } from '../text/t';
import { has } from './model';
import { stateText } from './roomLightingText';

export function RoomLighting({ place, devices }: { place: Place; devices: Device[] }) {
  useAdaptive();
  useRoomLighting();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!roomLighting.peek()) api.roomLighting().then((l) => (roomLighting.value = l), () => undefined);
  }, []);
  const a = adaptive.value;
  const rl = roomLightingOf(place.id);
  const lights = devices.flatMap((d) => d.parts.filter((p) => canFollow(d, p, a?.brightness ?? false)).map((p) => ({ d, p })));
  const sensors = devices.some((d) => d.parts.some((p) => has(p, 'occupancy')));
  const configureHome = may('configure');
  const configureRoom = may('configure', { place: place.id });
  const following = a ? a.following.filter((l) => lights.some(({ d, p }) => d.id === l.device && p.id === l.part)) : [];
  const showAdaptive = !!a && lights.length > 0 && (configureHome || following.length > 0);
  const showRoom = !!rl || (configureRoom && sensors);
  if (!showAdaptive && !showRoom) return null;
  const on = (a?.places ?? []).some((p) => placeHolds(p, place.id));
  const inherited = on && !(a?.places ?? []).includes(place.id);
  const hint = a?.needs_location
    ? t('adaptive.needs_location')
    : following.length
      ? t('adaptive.room_following', { count: following.length, now: a?.now ? quantity(a.now.kelvin, 'kelvin', 0) : '' })
      : t('adaptive.room_hint');
  const flip = async (v: boolean) => {
    if (!a) return;
    setBusy(true);
    try {
      await setPlaceFollows(a, place.id, v);
    } catch (x) {
      toast({ tone: 'danger', text: errorText(x) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Card class="room-lighting">
      {showAdaptive &&
        (configureHome ? (
          <SwitchRow label={t('adaptive.room')} hint={inherited ? t('adaptive.room_inherited') : hint} checked={on} disabled={busy || inherited} onChange={(v) => void flip(v)} />
        ) : (
          <p class="small">
            {t('adaptive.room')} · {hint}
          </p>
        ))}
      {showRoom && (
        <div class="switch-row">
          <span class="switch-row-text">
            <span class="switch-row-label">{t('rl.room_title')}</span>
            <span class="switch-row-hint">{rl ? stateText(rl) : t('rl.room_none')}</span>
          </span>
          <LinkButton href={`/room/${place.id}/lighting`} size="sm" icon={rl ? 'pencil' : 'plus'}>
            {rl ? (configureRoom ? t('rl.change') : t('rl.see')) : t('rl.set_up_here')}
          </LinkButton>
        </div>
      )}
    </Card>
  );
}
