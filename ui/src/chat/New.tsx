// "New conversation" (docs/development/ui.md, "Chat"): a part of its own,
// loaded when it is first opened.
import { useEffect, useState } from 'preact/hooks';
import { useLocation } from 'wouter-preact';
import { Dialog } from '../kit/dialog';
import { Button } from '../kit/kit';
import { errorText } from '../state/errors';
import { session } from '../state/system';
import { toast } from '../state/toasts';
import { t } from '../text/t';
import { chat, type Contact } from './api';
import { contactName, Faces } from './Faces';
import { newKey } from './queue';

/**
 * "New conversation": only "With whom?", with the people and groups
 * the person may talk with as faces. One person opens the direct
 * conversation with them, new or found again; two or more, or a group, make
 * a group named after them until someone names it. The home is not offered
 * here. Someone whose chat is `invited` is offered only the home's
 * administrators, one at a time.
 */
export function NewConversation({ close }: { close: () => void }) {
  const [, go] = useLocation();
  const [contacts, setContacts] = useState<Contact[] | undefined>();
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  // One key for this start: tried again, it answers the conversation it made.
  const [key] = useState(newKey);
  const invited = session.value?.rights.chat?.level === 'invited';
  useEffect(() => {
    chat.people().then(setContacts, (e) => {
      toast({ tone: 'warn', text: errorText(e) });
      close();
    });
  }, []);
  const offered = (contacts ?? []).filter((c) => !invited || (c.kind === 'person' && c.administrator));
  const chosen = offered.filter((c) => picked.includes(c.id));
  const direct = chosen.length === 1 && chosen[0]!.kind === 'person';
  const start = async () => {
    if (!chosen.length) return;
    setBusy(true);
    try {
      const c = await chat.start({ kind: direct ? 'direct' : 'group', client_id: key, members: chosen.map((x) => ({ kind: x.kind, id: x.id })) });
      close();
      go(`/chat/${c.id}`);
    } catch (e) {
      toast({ tone: 'warn', text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={close}
      title={t('chat.with_whom')}
      size="md"
      footer={
        <>
          <Button onClick={close}>{t('common.cancel')}</Button>
          <Button variant="primary" busy={busy} disabled={!chosen.length} onClick={() => void start()}>
            {!chosen.length ? t('chat.start') : direct ? t('chat.start_direct', { name: contactName(chosen[0]!) }) : t('chat.start_group', { count: chosen.length })}
          </Button>
        </>
      }
    >
      {invited && <p class="chat-quiet">{t('chat.invited_only')}</p>}
      <Faces contacts={offered} picked={picked} setPicked={(p) => setPicked(invited ? p.slice(-1) : p)} loading={!contacts} />
    </Dialog>
  );
}
