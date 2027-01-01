// Right after the first run: name the rooms the home has (one tap each), then
// add devices. Both can be skipped and done later.
import { useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { api } from '../api/client';
import { Icon } from '../kit/icons';
import { Button } from '../kit/kit';
import { Logo } from '../kit/logo';
import { errorText } from '../state/errors';
import { places } from '../state/live';
import { toast } from '../state/toasts';
import { t, type Key } from '../text/t';
import { DeveloperMark } from './DeveloperMark';

const ROOMS: Key[] = ['room.living', 'room.kitchen', 'room.bedroom', 'room.kids', 'room.bathroom', 'room.hall', 'room.office', 'room.dining', 'room.garage', 'room.garden'];

export function WhatNext({ onDone }: { onDone: () => void }) {
  const [, go] = useLocation();
  const [picked, setPicked] = useState<Set<Key>>(new Set(['room.living', 'room.kitchen', 'room.bedroom', 'room.bathroom', 'room.hall']));
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState(false);
  const flip = (k: Key) => {
    const n = new Set(picked);
    if (n.has(k)) n.delete(k);
    else n.add(k);
    setPicked(n);
  };
  const addRooms = async () => {
    setBusy(true);
    try {
      const all = places.peek() ?? (await api.places());
      const home = all.find((p) => p.type === 'home');
      if (!home) throw new Error('no home');
      const added = [];
      for (const k of ROOMS.filter((r) => picked.has(r))) added.push(await api.addPlace({ name: t(k), type: 'room', parent: home.id }));
      places.value = [...(places.peek() ?? all), ...added];
      setDone(true);
    } catch (e) {
      toast({ tone: 'warn', text: t('rooms.add_failed'), detail: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  const finish = (to: string) => {
    onDone();
    go(to);
  };
  return (
    <div class="center-page setup">
      <div class="setup-card card">
        <header class="setup-head">
          <Logo />
          <div>
            <h1 class="setup-title">{t('next.title')}</h1>
            <p class="muted">{t('next.intro')}</p>
          </div>
        </header>
        {/* A home can be named a program of its administrator's own before its first run. */}
        <DeveloperMark link={false} />
        {!done ? (
          <section class="stack">
            <h2 class="card-title">{t('next.rooms')}</h2>
            <p class="muted">{t('next.rooms_text')}</p>
            <div class="chips">
              {ROOMS.map((k) => (
                <button type="button" class="chip" aria-pressed={picked.has(k)} onClick={() => flip(k)} key={k}>
                  {picked.has(k) && <Icon name="check" size={14} />}
                  {t(k)}
                </button>
              ))}
            </div>
            <div class="form-actions">
              <Button variant="quiet" onClick={() => setDone(true)}>
                {t('common.skip')}
              </Button>
              <Button variant="primary" busy={busy} disabled={!picked.size} onClick={addRooms} icon="check">
                {t('next.add_rooms', { count: picked.size })}
              </Button>
            </div>
          </section>
        ) : (
          <section class="stack">
            <h2 class="card-title">{t('next.devices')}</h2>
            <p class="muted">{t('next.devices_text')}</p>
            <div class="form-actions">
              <Button variant="quiet" onClick={() => finish('/')}>
                {t('next.later')}
              </Button>
              <Button variant="primary" size="lg" icon="plus" onClick={() => finish('/add')}>
                {t('home.add_devices')}
              </Button>
            </div>
          </section>
        )}
      </div>
    </div>
  );
}
