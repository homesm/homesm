// Chat's texts in every language (docs/development/ui.md, "Chat", Texts):
// every text of chat, its settings, its rights, the card, the row
// Home and its part of the rule editor is translated, and each language says
// one word for each thing (conversation, Family, Home, mention, mute, pin,
// Seen, is writing) in every one of them.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { done, everyLanguage, load } from './harness.mjs';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const LANGS = everyLanguage();
const said = (v) => (typeof v === 'string' ? v : Object.values(v).join(' '));
let en;

before(async () => {
  en = (await load('/src/text/en.ts')).default;
});
after(done);

/** The keys of chat: its pages, settings, rights, card and row Home, and its part of the rule editor. */
const CHAT = /^(nav\.chat|settings\.chat|chat\.|rights\.chat\.|groups\.why_chat|people\.remove_chat|edit\.(type|about)_chat|ed\.(msg_|chat_|menu_msg_|add_trigger_message|add_step_(send|wait)_message|text_who|text_conversation|try_(replied|by|reply_words))|problem\.(chat_|not_member|words_stay)|run\.(message_facts|step_(no_answer|replied|nobody|no_message|chat_off|not_member|limit_reached))|health\.(chat_off|not_member|limit_reached)|flow\.(words|help)_(send|wait)_message|block\.chat_)/;
/** Texts that are the same in every language: names, values and signs only. */
const SAME = new Set(['chat.last_by', 'chat.reply_line', 'chat.answered', 'chat.unread_many', 'chat.pic.whole', 'chat.handled.done_by']);
/** English words that are another language's too: Chat, Name, Standard. */
const ENGLISH_TOO = new Set(['Chat', 'Name', 'in', 'Standard', 'Chat: {level}', '{author} in {name}', '{who} in {conversation}: {words}']);

test('every text of chat is translated into every language', () => {
  const keys = Object.keys(en).filter((k) => CHAT.test(k));
  assert.ok(keys.length > 400, `${keys.length} keys`);
  for (const [l, d] of Object.entries(LANGS)) {
    // Some languages say Chat as English does, and a word or two (Start, Stop, Send) may be theirs too.
    const short = (k) => said(en[k]).split(' ').length < 4 && !['de', 'it', 'pl'].includes(l);
    const left = keys.filter((k) => !SAME.has(k) && !short(k) && !ENGLISH_TOO.has(said(en[k])) && said(d[k]) === said(en[k]));
    assert.deepEqual(left, [], `${l}: still English: ${left.join(', ')}`);
  }
});

test('each language has one word for each thing of chat', () => {
  const keys = Object.keys(en).filter((k) => CHAT.test(k));
  const texts = (l) => keys.map((k) => said(LANGS[l][k])).join('\n');
  // Words for a conversation, the chat and pinning that are not the ones chosen.
  const not = {
    de: /\b(Gespräch|Konversation|Unterhaltungs?verlauf|Stummgeschaltet|Fixier|gepinnt)\w*/,
    pl: /\b(konwersacj|pogawęd)\w*/i,
    it: /\b(chiacchierat|dialog[oh])\w*/i,
  };
  for (const l of Object.keys(not)) assert.doesNotMatch(texts(l), not[l], l);
  // Family, Home as the home's name in a conversation, and @Home written with it.
  assert.deepEqual([LANGS.de['chat.family'], LANGS.pl['chat.family'], LANGS.it['chat.family']], ['Familie', 'Rodzina', 'Famiglia']);
  assert.deepEqual([LANGS.de['chat.home'], LANGS.pl['chat.home'], LANGS.it['chat.home']], ['Zuhause', 'Dom', 'Casa']);
  for (const [l, d] of Object.entries(LANGS)) {
    for (const k of ['chat.line.welcome', 'chat.hears.mentions', 'chat.line.hears_mentions']) assert.ok(d[k].includes(`@${d['chat.home']}`), `${l}: ${k}`);
    assert.doesNotMatch(texts(l), /@Home/, l);
  }
  // Seen, is writing, mute and pin, the same in the list and in a message.
  assert.deepEqual([LANGS.de['chat.seen'], LANGS.pl['chat.seen'], LANGS.it['chat.seen']], ['Gesehen', 'Odczytano', 'Visto']);
  assert.match(LANGS.de['chat.typing'], /schreibt…$/);
  assert.match(LANGS.pl['chat.typing'], /pisze…$/);
  assert.match(LANGS.it['chat.typing'], /sta scrivendo…$/);
  for (const k of ['chat.muted', 'chat.mute.until', 'chat.mute.on']) {
    assert.match(LANGS.de[k], /^Stumm/, k);
    assert.match(LANGS.pl[k], /^Wyciszona/, k);
    assert.match(LANGS.it[k], /^Senza notifiche/, k);
  }
  for (const k of ['chat.pin', 'chat.pin_no_end', 'chat.pin_tonight']) {
    assert.match(LANGS.de[k], /[Aa]nheften$/, k);
    assert.match(LANGS.pl[k], /^Przypnij/, k);
    assert.match(LANGS.it[k], /^Fissa/, k);
  }
  // The first message keeps its meaning in each language: the hub at home, who can read, administrators.
  assert.match(LANGS.de['chat.line.welcome'], /auf dem Hub zu Hause.*Sicherungen.*Administratoren können keine Unterhaltungen öffnen, in denen sie nicht sind\./);
  assert.match(LANGS.pl['chat.line.welcome'], /na centralce w domu.*kopie zapasowe.*administratorzy nie mogą otwierać rozmów, w których nie uczestniczą\./);
  assert.match(LANGS.it['chat.line.welcome'], /sull'hub di casa.*backup.*gli amministratori non possono aprire le conversazioni di cui non fanno parte\./);
});

test('Everyone stands among the faces as a name is written in each language, and the two views have names of their own', () => {
  assert.deepEqual([en['chat.everyone'], LANGS.de['chat.everyone'], LANGS.pl['chat.everyone'], LANGS.it['chat.everyone']], ['Everyone', 'Alle', 'Wszyscy', 'Tutti']);
  assert.deepEqual([LANGS.de['chat.set.view_bubbles'], LANGS.pl['chat.set.view_bubbles'], LANGS.it['chat.set.view_bubbles']], ['Sprechblasen', 'Dymki', 'Fumetti']);
  // "Start" until someone is chosen, in each language's own register.
  assert.deepEqual([LANGS.de['chat.start'], LANGS.pl['chat.start'], LANGS.it['chat.start']], ['Beginnen', 'Rozpocznij', 'Inizia']);
});

test('the typed word that erases the home’s chat is the language’s own', () => {
  assert.deepEqual([LANGS.de['chat.set.erase_word'], LANGS.pl['chat.set.erase_word'], LANGS.it['chat.set.erase_word']], ['löschen', 'wymaż', 'cancella']);
});

test('a calendar’s text and a list’s items are refused for one plain reason in each language: they would reach someone who may not see them', () => {
  // A send_message, a notification to a group of people and a channel are each refused so,
  // a home calendar's as well as someone else's: no text names whose calendar it is or who sees or hears it.
  const said = {
    en: ['This would send what a calendar holds to someone who may not see it.', 'This would send what is on a list to someone who may not see that list.'],
    de: ['Damit ginge, was in einem Kalender steht, an jemanden, der es nicht sehen darf.', 'Damit ginge, was auf einer Liste steht, an jemanden, der diese Liste nicht sehen darf.'],
    pl: ['W ten sposób treść kalendarza trafiłaby do osoby, która nie może jej widzieć.', 'W ten sposób treść listy trafiłaby do osoby, która nie może tej listy widzieć.'],
    it: ['Così il contenuto di un calendario arriverebbe a qualcuno che non può vederlo.', 'Così il contenuto di una lista arriverebbe a qualcuno che non può vedere quella lista.'],
  };
  for (const [l, texts] of Object.entries(said)) {
    const d = { en, ...LANGS }[l];
    assert.deepEqual([d['problem.calendar_text'], d['problem.list_text']], texts, l);
  }
});
