// Chat's pages, one part loaded when Chat, a Chat card or Settings › Chat is first used (docs/development/
// ui.md, "Chat"): `/chat`, the list of conversations, and
// `/chat/<cv>`, a conversation with "Who reads this" as a sheet over it, and
// `/chat/notifications`, the row Home (HomeRow.tsx).
// With chat off, or for a person without chat, they say so and show nothing
// of it.
import { useLocation } from 'wouter-preact';
import { Empty } from '../kit/kit';
import { chatShown } from '../state/chat';
import { system } from '../state/system';
import { t } from '../text/t';
import { ConversationPage } from './Conversation';
import { HomePage } from './HomeRow';
import { ListPage } from './List';
import './chat.css';

// The Chat card and what the gallery offers for it are in the same one part: one
// part loaded once, with its texts once, whichever of them is used first.
export { ChatCard, ChatPick } from './Card';

export function ChatPage({ params }: { params: { cv?: string } }) {
  const [path] = useLocation();
  if (!chatShown.value)
    return (
      <div class="page">
        <Empty icon="chat" title={system.value?.chat ? t('chat.yours_off') : t('chat.why.chat_off')} />
      </div>
    );
  // Another conversation is another page: what was being replied to or edited is not carried over.
  if (path === '/chat/notifications') return <HomePage />;
  return params.cv ? <ConversationPage key={params.cv} cv={params.cv} /> : <ListPage />;
}
