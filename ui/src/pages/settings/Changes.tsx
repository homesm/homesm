// Settings → History: every change to the home's set-up, newest first, with
// who made it and when. "Undo" puts back what was there before, with the
// rights and checks of making that change (the core's record of changes);
// undoing something added removes it, so that is asked first.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../../api/client';
import type { Change } from '../../api/types';
import { confirm } from '../../kit/dialog';
import type { IconName } from '../../kit/icons';
import { Button, Card, Empty, Pill, Row } from '../../kit/kit';
import { errorText } from '../../state/errors';
import { onTopic, useTopics } from '../../state/live';
import { undo } from '../../state/undo';
import { dateTime, relative } from '../../text/format';
import { t, tx } from '../../text/t';

const ICON: Record<string, IconName> = {
  place: 'room',
  device: 'chip',
  person: 'user',
  group: 'users',
  panel: 'monitor',
  menu_everyone: 'list',
  menu_person: 'list',
  quiet_hours: 'moon',
  adaptive_lighting: 'sun',
  room_lighting: 'light',
  system: 'home',
  energy: 'meter',
  module: 'chip',
  network: 'layers',
  screen: 'grid',
  rule: 'bolt',
  routine: 'list',
  scene: 'palette',
  recipe: 'book',
  setup: 'sparkles',
};

const nameOf = (c: Change) => c.subject.name ?? tx(`changes.kind.${c.subject.kind}`, c.subject.id);

/** What a change did, in words. */
function said(c: Change): string {
  const action = c.what.split('.')[1] ?? 'changed';
  const name = nameOf(c);
  return tx(`changes.what.${c.what}`, tx(`changes.action.${action}`, t('changes.action.changed', { name }), { name }), { name });
}

function ChangeRow({ c, onUndone }: { c: Change; onUndone: () => void }) {
  const [busy, setBusy] = useState(false);
  const adds = c.what.endsWith('.added');
  const go = async () => {
    const name = nameOf(c);
    const ok = await confirm({
      title: t('changes.confirm_title'),
      text: adds ? t('changes.confirm_remove', { name }) : t('changes.confirm_text', { name }),
      yes: t('common.undo'),
      danger: adds,
    });
    if (!ok) return;
    setBusy(true);
    if (await undo(c.id)) onUndone();
    setBusy(false);
  };
  const who = c.by_name ?? c.by ?? t('changes.by_system');
  return (
    <Row
      icon={ICON[c.subject.kind] ?? 'history'}
      title={said(c)}
      sub={
        <span title={dateTime(c.at)}>
          {t('changes.by', { who, when: relative(c.at) })}
          {c.undoes && ` · ${t('changes.undid')}`}
        </span>
      }
      end={
        c.undo === 'possible' ? (
          <Button size="sm" icon="history" busy={busy} onClick={go}>
            {t('common.undo')}
          </Button>
        ) : (
          <Pill tone="neutral">{c.undone_by ? t('changes.was_undone') : t(`changes.state_${c.undo}`)}</Pill>
        )
      }
    />
  );
}

export function ChangesSection() {
  const [list, setList] = useState<Change[] | null>(null);
  const [next, setNext] = useState<string | undefined>();
  const [error, setError] = useState<string | null>(null);
  useTopics('places', 'devices', 'rules');
  const load = async (before?: string) => {
    try {
      const page = await api.changes({ before, limit: 50 });
      setList((l) => (before ? [...(l ?? []), ...page.entries] : page.entries));
      setNext(page.next);
      setError(null);
    } catch (e) {
      setList((l) => l ?? []);
      setError(errorText(e));
    }
  };
  useEffect(() => {
    void load();
    // A change made elsewhere shows when its topic moves.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const again = () => {
      clearTimeout(timer);
      timer = setTimeout(() => void load(), 600);
    };
    const offs = ['places', 'devices', 'rules', 'system'].map((topic) => onTopic(topic, again));
    return () => {
      clearTimeout(timer);
      for (const off of offs) off();
    };
  }, []);
  return (
    <Card title={t('settings.changes')}>
      <p class="muted">{t('changes.intro')}</p>
      {error && <p class="field-error">{error}</p>}
      {list === null ? (
        <div aria-busy="true" />
      ) : !list.length ? (
        <Empty icon="history" title={t('changes.none')}>
          {t('changes.none_text')}
        </Empty>
      ) : (
        <div class="list changes">
          {list.map((c) => (
            <ChangeRow c={c} key={c.id} onUndone={() => void load()} />
          ))}
        </div>
      )}
      {next && (
        <div>
          <Button size="sm" onClick={() => void load(next)}>
            {t('changes.more')}
          </Button>
        </div>
      )}
    </Card>
  );
}
