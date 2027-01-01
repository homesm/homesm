// The channels outside HomeSM (Telegram, Slack, email…) a person's
// notifications also go to, each a switch: on the notifications page for
// oneself, and on a person's page for them or an administrator.
import { useEffect, useState } from 'preact/hooks';
import { api } from '../api/client';
import type { BotCommands, Channels } from '../api/types';
import { Button, Card, IconButton, SelectField, SwitchRow, TextField } from '../kit/kit';
import { Unread, useRead } from '../kit/unread';
import { devices, useTopics } from '../state/live';
import { errorText } from '../state/errors';
import { may, session } from '../state/system';
import { toast } from '../state/toasts';
import { partName } from '../text/names';
import { t } from '../text/t';

/** The channels outside HomeSM that may get a person's notifications (one's own when none is named), each a switch. */
export function ChannelsCard({ person }: { person?: string }) {
  const me = person ?? session.value?.person.id;
  const { data: chosen, why, again, set: setChosen } = useRead<Channels['channels']>(me ? () => api.channels(me).then((c) => c.channels) : undefined, [me]);
  useTopics('devices');
  if (!me) return null;
  if (!chosen)
    return why ? (
      <Card title={t('notifications.channels')}>
        <Unread text={t('common.unread', { why })} again={again} />
      </Card>
    ) : null;
  const list = (devices.value ?? []).flatMap((d) =>
    d.parts.filter((p) => p.capabilities.some((c) => c.capability === 'messaging') && may('control', { device: d.id })).map((p) => ({ d, p })),
  );
  const toggle = async (device: string, part: string, on: boolean) => {
    const before = chosen;
    const next = on ? [...chosen, { device, part }] : chosen.filter((c) => c.device !== device || c.part !== part);
    setChosen(next);
    try {
      setChosen((await api.putChannels(me, { channels: next })).channels);
    } catch (e) {
      setChosen(before);
      toast({ tone: 'warn', text: t('notifications.channels_failed'), detail: errorText(e) });
    }
  };
  return (
    <Card title={t('notifications.channels')}>
      <p class="muted small">{t(list.length ? 'notifications.channels_hint' : 'notifications.channels_none')}</p>
      {list.map(({ d, p }) => (
        <SwitchRow
          key={`${d.id}/${p.id}`}
          label={partName(d, p)}
          hint={d.maker}
          checked={chosen.some((c) => c.device === d.id && c.part === p.id)}
          onChange={(v) => void toggle(d.id, p.id, v)}
        />
      ))}
    </Card>
  );
}

type Cmd = BotCommands['commands'][number];

/** Words of one's own in a chat that takes commands (Telegram): each runs a routine, as the person would. */
export function BotCommandsCard({ person }: { person?: string }) {
  const me = person ?? session.value?.person.id;
  const { data: list, why, again, set: setList } = useRead<Cmd[]>(me ? () => api.botCommands(me).then((c) => c.commands) : undefined, [me]);
  const [chats, setChats] = useState<Channels['channels']>([]);
  const [word, setWord] = useState('');
  const [chat, setChat] = useState('');
  const [routine, setRoutine] = useState('');
  const [routines, setRoutines] = useState<{ id: string; name: string }[]>([]);
  useEffect(() => {
    if (!me) return;
    api.automation('routines').then((l) => setRoutines(l.map((e) => ({ id: e.document.id as string, name: e.document.name as string }))), () => setRoutines([]));
    api.channels(me).then((c) => setChats(c.channels), () => setChats([]));
  }, [me]);
  const taking = chats
    .map((c) => (devices.value ?? []).find((d) => d.id === c.device))
    .filter((d): d is NonNullable<typeof d> => !!d && d.parts.some((p) => p.capabilities.some((x) => x.capability === 'messaging' && x.features?.includes('commands'))));
  if (!me || !taking.length) return null;
  if (!list)
    return why ? (
      <Card title={t('notifications.commands')}>
        <Unread text={t('common.unread', { why })} again={again} />
      </Card>
    ) : null;
  const save = async (next: Cmd[]) => {
    try {
      setList((await api.putBotCommands(me, { commands: next })).commands);
      return true;
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
      return false;
    }
  };
  const name = (d: string) => taking.find((x) => x.id === d)?.name ?? d;
  const rname = (r: string) => routines.find((x) => x.id === r)?.name ?? r;
  const ok = /^\/?[a-z][a-z0-9_]{0,31}$/.test(word.trim().toLowerCase()) && !!(chat || taking[0]) && !!routine;
  return (
    <Card title={t('notifications.commands')}>
      <p class="muted small">{t('notifications.commands_hint')}</p>
      {list.map((c, i) => (
        <div class="cluster" key={`${c.device}/${c.command}`}>
          <span class="grow">
            <code>/{c.command}</code> · {rname(c.routine)} <span class="muted small">· {name(c.device)}</span>
          </span>
          <IconButton icon="x" size="sm" label={t('common.remove')} onClick={() => void save(list.filter((_, j) => j !== i))} />
        </div>
      ))}
      <div class="form-row">
        <TextField label={t('notifications.command_word')} value={word} onValue={setWord} placeholder="/lights_off" maxLength={33} />
        <SelectField label={t('notifications.command_routine')} value={routine} onValue={setRoutine} placeholder={t('ed.choose')} options={routines.map((r) => ({ value: r.id, label: r.name }))} />
        {taking.length > 1 && <SelectField label={t('notifications.command_chat')} value={chat || taking[0]!.id} onValue={setChat} options={taking.map((d) => ({ value: d.id, label: d.name }))} />}
      </div>
      <div>
        <Button
          size="sm"
          icon="plus"
          disabled={!ok}
          onClick={async () => {
            if (await save([...list, { device: chat || taking[0]!.id, command: word.trim(), routine }])) setWord('');
          }}
        >
          {t('common.add')}
        </Button>
      </div>
    </Card>
  );
}
