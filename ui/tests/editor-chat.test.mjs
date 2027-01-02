// Chat in the rule editor (docs/contracts/rules.md, "Chat", "Words stay where
// they were written", "The text view", "Rule health"): the trigger
// `message` and the step `send_message` read as sentences and as the text
// view's lines, both ways for every form; notify's `to` takes groups; only
// conversations the reader and the home are both in are offered, and one the
// reader is not in is kept by its id; what someone wrote is offered only where
// it may go; the check's chat problems and Rule health's chat codes in a
// person's words; while chat is off a document that uses chat can only be
// turned on or off; the try-out's answer, who gave it and a reply in words;
// a trace's placeholder for words; the three ready-made rules, built as the
// contract's examples are and offered only while chat is on.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

const example = (name) => JSON.parse(readFileSync(new URL(`../../contracts/examples/rules/${name}.rule.json`, import.meta.url), 'utf8'));
const EXAMPLES = ['chat-washing-who-hangs-it-up', 'chat-good-night-to-home', 'chat-doorbell-picture'];

let system, live, format, groups, chat, steps, state, parse, say, kinds, cards, tryWith, blocks, toasts;

const FAMILY = { id: 'cv_fam1', ref: 'home', name: 'Family', home: true, hears: 'mentions', passOn: false };
const TRIP = { id: 'cv_trip', ref: 'cv_trip', name: 'Trip', home: true, hears: 'everything', passOn: true };
const GARDEN = { id: 'cv_garden', ref: 'cv_garden', name: 'Garden', home: true, hears: 'mentions', passOn: false };
const CHESS = { id: 'cv_chess', ref: 'cv_chess', name: 'Chess', home: false, hears: undefined, passOn: false };

/** The home as the examples name it, with chat on and Amy, who has chat, signed in. */
function setHome({ on = true } = {}) {
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', ...(on ? { chat: true } : {}) });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, chat: true };
  system.people.value = [
    { id: 'u_amy', name: 'Amy' },
    { id: 'u_bob', name: 'Bob' },
  ];
  groups.groups.value = [{ id: 'g_kids', name: 'Kids' }];
  chat.convs.value = [FAMILY, TRIP, GARDEN, CHESS];
  chat.convsFailed.value = false;
  // Who runs them, as their headers say, read when a problem of words names them.
  chat.admins.value = new Map([['cv_fam1', ['Amy']], ['cv_trip', ['Bob']], ['cv_garden', []], ['cv_chess', ['Amy']]]);
  format.unitTable.value = { watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 } };
  live.places.value = [{ id: 'p_home', name: 'Home', type: 'home' }];
  live.devices.value = [
    { id: 'd_washing_machine', name: 'Washing machine', parts: [{ id: 'main', capabilities: [] }] },
    { id: 'd_to_do', name: 'To-do', parts: [{ id: 'main', capabilities: [] }] },
    { id: 'd_front_door', name: 'Front door', parts: [{ id: 'doorbell', name: 'Doorbell', capabilities: [] }, { id: 'main', name: 'Camera', capabilities: [] }] },
  ];
  state.routines.value = [
    { id: 'good_night', name: 'Good night' },
    { id: 'porch_light_10_min', name: 'Porch light 10 min' },
  ];
}

before(async () => {
  system = await load('/src/state/system.ts');
  live = await load('/src/state/live.ts');
  format = await load('/src/text/format.ts');
  groups = await load('/src/people/groups.ts');
  chat = await load('/src/editor/chat.ts');
  steps = await load('/src/editor/chat-steps.ts');
  state = await load('/src/editor/state.ts');
  parse = await load('/src/editor/parse.ts');
  say = await load('/src/editor/say.tsx');
  kinds = await load('/src/editor/kinds.ts');
  cards = await load('/src/editor/cards.tsx');
  tryWith = await load('/src/editor/try-with.tsx');
  blocks = await load('/src/editor/blocks.ts');
  toasts = (await load('/src/state/toasts.ts')).toasts;
});
after(done);
beforeEach(() => setHome());

/** The document read back from its text, against itself. */
function roundTrip(d) {
  const text = parse.printDoc(d);
  const back = parse.parseDoc(text, d);
  assert.ok('doc' in back, `${back.error}\n${text}`);
  return { text, back: back.doc };
}

const rule = (when, then) => ({ format: 1, type: 'rule', id: 'r', name: 'R', enabled: true, when, then });

test('the three examples of the contract read back from the text view as they are', () => {
  for (const name of EXAMPLES) {
    const d = example(name);
    const { text, back } = roundTrip(d);
    assert.deepEqual(back, d, `${name}:\n${text}`);
  }
  // The lines as rules.md writes them.
  const night = roundTrip(example('chat-good-night-to-home')).text;
  assert.match(night, /^when {2}someone writes has the word "good night" to Home in \[Family\] {2}#said$/m);
  assert.match(night, /^ {6}reply "Good night\. \{count\(every light in \[Home\] and inner places, onoff\.on\)\} lights are still on\." reply to trigger quiet$/m);
  const wash = roundTrip(example('chat-washing-who-hangs-it-up')).text;
  assert.match(wash, /write in \[Family\] "The washing is done\. Who hangs it up\?" buttons \("I will" -> mine, "In an hour" -> later\) wait 30 min into \$answer by into \$who$/m);
  assert.match(wash, /write in \[Family\] "Thank you, \{\$who\}\." reply to #ask quiet$/m);
  const door = roundTrip(example('chat-doorbell-picture')).text;
  assert.match(door, /write in \[Family\] "Someone rang at the front door\." picture \[Front door\/Camera\] buttons \("Porch light" -> routine \[Porch light 10 min\]\)$/m);
});

test('every form of the message trigger reads back from the text view', () => {
  const forms = [
    { id: 'a', kind: 'message', in: 'home' },
    { id: 'b', kind: 'message', in: 'any', from: ['u_bob', 'g_kids'], words: { starts_with: ['buy', 'get'] }, with_picture: true },
    { id: 'c', kind: 'message', in: 'cv_trip', from: ['u_amy'], words: { equals: ['good night'] }, with_picture: false },
    { id: 'd', kind: 'message', in: 'cv_garden', words: { contains: ['late'] } },
    // A conversation the reader is not in: written by its id and kept as it is.
    { id: 'e', kind: 'message', in: 'cv_secret' },
  ];
  const d = rule(forms, [{ id: 'stop', do: 'stop' }]);
  const { text, back } = roundTrip(d);
  assert.deepEqual(back.when, forms, text);
  const lines = text.split('\n');
  assert.ok(lines.includes('when  someone writes to Home in [Family]  #a'), text);
  assert.ok(lines.includes('      [Bob], [Kids] writes starts with "buy", "get" to Home in any with a picture  #b'), text);
  // Trip's home hears everything: "to Home" is left out, and changes nothing when written.
  assert.ok(lines.includes('      [Amy] writes is exactly "good night" in [Trip] without a picture  #c'), text);
  assert.ok(lines.includes('      someone writes to Home in cv_secret  #e'), text);
  const said = parse.parseDoc(text.replace('in [Trip]', 'to Home in [Trip]'), d);
  assert.deepEqual(said.doc.when[2], forms[2]);
  // A wait for a message reads back too.
  const w = rule([{ id: 't', kind: 'time', at: '07:00' }], [{ id: 'wait', do: 'wait_for', trigger: { id: 'event', kind: 'message', in: 'home', words: { contains: ['done'] } }, timeout: 'PT1H' }]);
  assert.deepEqual(roundTrip(w).back.then, w.then);
});

test('every form of send_message reads back from the text view, its failed steps with it', () => {
  const then = [
    { id: 'ask', do: 'send_message', to: 'home', text: [{ text: 'Who? ' }, { expr: { trigger: 'person' } }], mention: 'everyone', actions: [{ label: 'Me', answer: 'me' }, { label: 'Light', routine: 'good_night' }], wait: 'PT2H', answer_into: 'answer', answered_by_into: 'who', reply_into: 'words', answer_from: ['u_bob', 'g_kids'], on_failure: 'stop', failed: [{ id: 'tell', do: 'notify', to: ['u_amy', 'g_kids'], message: [{ text: 'Not written' }] }] },
    { id: 'send_message', do: 'send_message', to: 'reply', text: [{ text: 'Seen: ' }, { expr: { trigger: 'text' } }], reply_to: 'trigger', mention: ['u_amy'], quiet: true },
    { id: 'send_message_2', do: 'send_message', to: 'home', text: [{ text: 'Again' }], reply_to: { step: 'ask' }, picture: { trigger: 'part' } },
    { id: 'send_message_3', do: 'send_message', to: 'cv_secret', text: [{ text: 'Kept' }] },
    { id: 'send_message_4', do: 'send_message', to: 'cv_trip', text: [{ text: 'Trip' }], picture: { device: 'd_front_door', part: 'main' } },
  ];
  const d = rule([{ id: 'said', kind: 'message', in: 'home' }], then);
  const { text, back } = roundTrip(d);
  assert.deepEqual(back.then, then, text);
  assert.match(text, /^then {2}write in \[Family\] "Who\? \{trigger\.person\}" mention everyone buttons \("Me" -> me, "Light" -> routine \[Good night\]\) wait 2 h into \$answer by into \$who reply into \$words answer from \[Bob\], \[Kids\], stop on failure$/m);
  assert.match(text, /^ {6}failed:\n {8}notify \[Amy\], \[Kids\] "Not written"$/m);
  assert.match(text, /^ {6}reply "Seen: \{trigger\.text\}" mention \[Amy\] reply to trigger quiet$/m);
  assert.match(text, /^ {6}write in cv_secret "Kept"$/m);
  // A name the reader has for no conversation, or for two, is refused.
  assert.match(parse.parseDoc(text.replace('[Trip]', '[Holiday]'), d).error, /conversation.*Holiday/i);
  chat.convs.value = [FAMILY, TRIP, { ...GARDEN, name: 'Trip' }];
  assert.ok('error' in parse.parseDoc(text, d));
});

test('Family reads back from the text view also before the conversations are read, or while chat is off', () => {
  const d = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'answer', do: 'send_message', to: 'home', text: [{ text: 'ok' }] }]);
  for (const cs of [null, []]) {
    chat.convs.value = cs;
    const { text, back } = roundTrip(d);
    assert.match(text, /someone writes to Home in \[Family\]/);
    assert.match(text, /write in \[Family\] "ok"/);
    assert.deepEqual(back.when, d.when, text);
    assert.deepEqual(back.then, d.then, text);
  }
});

test('a message of up to 4,000 characters is kept as text parts of at most 500 each, in the pickers and in the text view', () => {
  const long = 'x'.repeat(1200);
  const parts = say.toTextParts(`${long}{trigger.person}`, parse.parseExprText);
  assert.deepEqual(parts.map((x) => (x.text ?? '').length), [500, 500, 200, 0]);
  assert.ok(parts.every((x) => x.text === undefined || [...x.text].length <= 500));
  assert.equal(steps.messageCheck('x'.repeat(steps.MESSAGE_CHARS), parse.parseExprText), null);
  const d = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'answer', do: 'send_message', to: 'reply', text: [{ text: long }] }]);
  const { back } = roundTrip(d);
  assert.deepEqual(back.then[0].text, [{ text: 'x'.repeat(500) }, { text: 'x'.repeat(500) }, { text: 'x'.repeat(200) }]);
});

test('the trigger and the step read as sentences, with "to Home" left out where the home hears everything', () => {
  const s = (tr) => say.plain(say.triggerParts(tr, ['when', 0]));
  assert.equal(s({ kind: 'message', in: 'home', words: { contains: ['good night', 'night'] } }), 'When someone writes with the word “good night” or “night” to Home in Family');
  assert.equal(s({ kind: 'message', in: 'cv_trip', from: ['u_bob', 'g_kids'], with_picture: true }), 'When Bob or Kids writes anything in Trip with a picture');
  assert.equal(s({ kind: 'message', in: 'any', words: { equals: ['stop'] } }), 'When someone writes saying exactly “stop” to Home in any of your conversations');
  assert.equal(s({ kind: 'message', in: 'cv_secret' }), 'When someone writes anything to Home in a conversation you are not in');
  const st = (x) => say.plain(say.stepParts(x, ['then', 0]));
  assert.equal(st({ do: 'send_message', to: 'home', text: [{ text: 'Done' }], wait: 'PT30M', answer_into: 'answer', answered_by_into: 'who', actions: [{ label: 'I will', answer: 'mine' }] }), 'Write in Family “Done” with the buttons “I will” and wait 30 min for the answer (kept as “answer”) (who answered kept as “who”)');
  assert.equal(st({ do: 'send_message', to: 'reply', reply_to: 'trigger', text: [{ expr: { trigger: 'text' } }], quiet: true }), 'Reply “‹what was written›” as a reply to the message that started it quietly, alerting nobody');
  // notify's `to` takes groups of people.
  assert.equal(st({ do: 'notify', to: ['u_bob', 'g_kids'], message: [{ text: 'Hi' }] }), 'Tell Bob, Kids “Hi”');
});

test('chat is offered only while it is on and the person has it, and only conversations the reader and the home are both in', () => {
  const offered = () => [kinds.TRIGGER_KINDS, kinds.STEP_KINDS].map((l) => l.filter((k) => !k.chat || chat.chatHere()).map((k) => k.kind));
  assert.ok(offered()[0].includes('message') && offered()[1].includes('send_message'));
  system.setSystem({ ...system.system.value, chat: false });
  assert.ok(!offered()[0].includes('message') && !offered()[1].includes('send_message'));
  setHome();
  system.session.value = { ...system.session.value, chat: undefined };
  assert.ok(!chat.chatHere());
  setHome();
  // Family first; Chess, which the home is not in, is not offered; a conversation never read is not either.
  assert.deepEqual(chat.convChoices().map((c) => c.ref), ['home', 'cv_trip', 'cv_garden']);
  assert.equal(chat.convName('cv_chess'), 'Chess');
  assert.equal(chat.convName('cv_secret'), 'a conversation you are not in');
  assert.equal(chat.convName('home'), 'Family');
});

test('the reader\'s conversations are read from the overview alone: whether the home is in each, what it hears and passing on; a header only for who runs one a problem names', async () => {
  chat.convs.value = null;
  chat.admins.value = new Map();
  requests.length = 0;
  const summaries = [
    { id: 'cv_fam1', kind: 'home', epoch: 'k3m9q2rt7a4x', name: null, home: true, home_hears: 'mentions', pass_on: false },
    ...Array.from({ length: 9 }, (_, i) => ({ id: `cv_g${i}`, kind: 'group', epoch: 'k3m9q2rt7a4x', name: `G${i}`, ...(i === 1 ? {} : { home: true, home_hears: 'everything', pass_on: i === 2 }) })),
    { id: 'cv_d1', kind: 'direct', epoch: 'k3m9q2rt7a4x', name: null, faces: [{ id: 'u_bob', name: 'Bob', colour: 'teal' }] },
  ];
  let open = 0;
  let most = 0;
  answers(async (m, path) => {
    if (path === '/chat/conversations') return summaries;
    open++;
    most = Math.max(most, open);
    await settle(5);
    open--;
    const id = path.split('/').pop();
    return { ...summaries.find((x) => x.id === id), scope: 'home', seq: 0, start: 0, expired_before: 0, pins: [], mine: {}, members: [{ kind: 'home', role: 'member' }], people: [{ id: 'u_amy', name: 'Amy', colour: 'teal', admin: true }, { id: 'u_bob', name: 'Bob', colour: 'amber' }] };
  });
  await chat.loadConvs(true);
  assert.deepEqual(requests.map((r) => r.path), ['/chat/conversations'], 'no header is read to make the list');
  const refs = chat.convChoices().map((c) => c.ref);
  assert.equal(refs[0], 'home');
  assert.ok(!refs.includes('cv_g1') && !refs.includes('cv_d1') && refs.includes('cv_g0'));
  assert.equal(chat.convOf('home').name, 'Family');
  assert.equal(chat.convOf('cv_g2').passOn, true);
  assert.equal(chat.convOf('cv_g0').hears, 'everything');
  // A problem of words that names Family: its header is read once, for who runs it, and the words name her.
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], []);
  const text = () => cards.problemText({ at: '/then/0', code: 'words_stay', message: 'words_stay' });
  assert.match(text(), /whoever runs it/);
  await settle(30);
  assert.match(text(), /Amy turns on/);
  text();
  await settle(30);
  assert.deepEqual(requests.map((r) => r.path), ['/chat/conversations', '/chat/conversations/cv_fam1']);
  // Many named at once: at most a few headers at a time.
  state.doc.value = rule(Array.from({ length: 9 }, (_, i) => ({ id: `s${i}`, kind: 'message', in: `cv_g${i}` })), []);
  text();
  await settle(120);
  assert.ok(most <= chat.HEADERS_AT_ONCE, `at most ${chat.HEADERS_AT_ONCE} at once, ${most} were`);
  answers(() => ({}));
});

test('a failed reading of the conversations shows their names as unknown, offers to read them again, and offers none as if there were none', async () => {
  chat.convs.value = null;
  answers(() => ({ refusedWith: 500, error: { code: 'internal', message: 'x' } }));
  await chat.loadConvs(true);
  assert.equal(chat.convsFailed.value, true);
  assert.equal(chat.convName('cv_trip'), 'a conversation whose name was not read');
  assert.notEqual(chat.convName('cv_trip'), 'a conversation you are not in');
  assert.equal(chat.convName('home'), 'Family');
  // A sentence does not ask again by itself; the editor's note does.
  requests.length = 0;
  chat.convName('cv_trip');
  await settle(20);
  assert.equal(requests.length, 0);
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'cv_trip' }], []);
  // Choosing a conversation says the reading failed, rather than that there is none.
  toasts.value = [];
  assert.equal(await steps.askConv(['when', 0], 'in'), false);
  assert.match(toasts.value.at(-1).text, /could not be read/);
  // The editor says so above the document, with a way to read them again.
  const note = await draw(h(cards.ChatUnread, {}));
  assert.match(note.textContent, /Your conversations could not be read/);
  answers((m, path) => (path === '/chat/conversations' ? [{ id: 'cv_trip', kind: 'group', epoch: 'k3m9q2rt7a4x', name: 'Trip', home: true, home_hears: 'everything', pass_on: true }] : {}));
  note.all((n) => n.localName === 'button')[0].click();
  await settle();
  assert.equal(chat.convsFailed.value, false);
  assert.equal(chat.convName('cv_trip'), 'Trip');
  answers(() => ({}));
});

test('what someone wrote is offered only where it may go: into its own conversation, or where it may be passed on', () => {
  const labels = (to) => say.insertables(to).map((x) => x.label);
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'ask', do: 'send_message', to: 'home', text: [{ text: '?' }], wait: 'PT1H', reply_into: 'words', actions: [] }]);
  // A notification, a command's argument, a saying: not what was written, nor a variable that holds a reply.
  assert.ok(labels().includes('who wrote') && labels().includes('the conversation'));
  assert.ok(!labels().includes('what was written') && !labels().includes('“words”'), labels().join(' | '));
  // Back into Family, where the only trigger hears, and as a reply: they may.
  assert.ok(labels('home').includes('what was written') && labels('home').includes('“words”'));
  assert.ok(labels('reply').includes('what was written'));
  assert.ok(!labels('cv_garden').includes('what was written'));
  // Heard in any conversation: only as a reply.
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'any' }], []);
  assert.ok(!labels('home').includes('what was written') && labels('reply').includes('what was written'));
  // Trip lets automations pass on what is written there: anywhere.
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'cv_trip' }], [{ id: 'set', do: 'set', variable: 'copy', value: { op: 'upper', args: [{ trigger: 'text' }] } }]);
  assert.ok(labels().includes('what was written') && labels().includes('“copy”'));
  // A comparison carries no words: a variable set from one is offered everywhere.
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'set', do: 'set', variable: 'has', value: { op: 'contains', args: [{ trigger: 'text' }, { text: 'milk' }] } }, { id: 'set2', do: 'set', variable: 'copy', value: { var: 'later' } }, { id: 'set3', do: 'set', variable: 'later', value: { trigger: 'text' } }]);
  assert.ok(labels().includes('“has”'));
  // Carried through a chain of variables set in any order.
  assert.ok(!labels().includes('“copy”') && !labels().includes('“later”'));
});

test('the check\'s chat problems and Rule health\'s chat codes are said in a person\'s words, with what to do', async () => {
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], []);
  const text = (code) => cards.problemText({ at: '/then/0', code, message: code });
  assert.match(text('chat_off'), /Chat is off in this home.*Settings › Chat/);
  assert.match(text('not_member'), /saves it again/);
  // words_stay names the setting and who runs the conversation.
  assert.match(text('words_stay'), /stays in Family.*Amy turns on “Automations may pass on what is written here”/);
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'cv_garden' }], []);
  assert.match(text('words_stay'), /stays in Garden.*whoever runs it/);
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'any' }], []);
  assert.match(text('words_stay'), /any of your conversations/);
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'cv_secret' }], []);
  assert.match(text('words_stay'), /unless that conversation lets automations pass on/);
  // The codes the check shares with other steps, said for a send_message in chat's own words.
  state.doc.value = rule([{ id: 't', kind: 'time', at: '07:00' }], [{ id: 'm', do: 'send_message', to: 'reply', reply_to: 'trigger', text: [{ text: 'x' }], wait: 'PT1H' }, { id: 'c', do: 'command', target: { device: 'd_to_do', part: 'main' }, capability: 'list', command: 'add' }]);
  const at = (code, where) => cards.problemText({ at: where, code, message: code });
  assert.match(at('wrong_type', '/then/0/reply_to'), /A reply goes into the conversation of the message it answers/);
  assert.match(at('unknown_id', '/then/0/to'), /no message to reply to/);
  assert.match(at('missing_argument', '/then/0/wait'), /Nothing can end this wait/);
  // A button that answers with no wait.
  state.doc.value = rule([{ id: 't', kind: 'time', at: '07:00' }], [{ id: 'm', do: 'send_message', to: 'home', text: [{ text: 'x' }], actions: [{ label: 'Me', answer: 'me' }] }]);
  assert.match(at('missing_argument', '/then/0/wait'), /An answer needs a wait/);
  state.doc.value = rule([{ id: 't', kind: 'time', at: '07:00' }], [{ id: 'm', do: 'send_message', to: 'reply', reply_to: 'trigger', text: [{ text: 'x' }], wait: 'PT1H' }, { id: 'c', do: 'command', target: { device: 'd_to_do', part: 'main' }, capability: 'list', command: 'add' }]);
  // Elsewhere they keep their own words.
  assert.equal(at('wrong_type', '/then/1/args/text'), 'These cannot be compared.');
  // Rule health: the home's automations by name are read for its links.
  answers((m, path) => (path.startsWith('/automation') ? [] : {}));
  const { HealthList } = await load('/src/pages/health.tsx');
  const page = await draw(
    h(HealthList, {
      health: {
        checked: '2026-11-24T08:00:00Z',
        fights: [],
        documents: [{ type: 'rule', id: 'r', name: 'Good night', enabled: true, issues: [{ code: 'chat_off' }, { code: 'not_member' }, { code: 'limit_reached', at: '2026-11-24T08:00:00Z' }] }],
      },
    }),
  );
  assert.match(page.textContent, /It uses chat, which is off in this home/);
  assert.match(page.textContent, /no longer in a conversation it uses/);
  // The latest time only, with no count: the contract gives none (RuleHealth, limit_reached).
  assert.match(page.textContent, /It went beyond what automations may send in chat \(latest: /);
  assert.ok(!/chat_off|not_member|limit_reached/.test(page.textContent), page.textContent);
});

test('a send_message\'s card shows its sentence, its steps for when nothing was written, and the check\'s problem on it', async () => {
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'tell', do: 'send_message', to: 'cv_garden', text: [{ text: 'Hi ' }, { expr: { trigger: 'text' } }], failed: [{ id: 'note', do: 'notify', to: 'everyone', message: [{ text: 'Could not' }] }] }]);
  state.cardPointers.clear();
  for (const x of say.cardPlaces(state.doc.value)) state.cardPointers.add(x);
  state.problems.value = [{ at: '/then/0/text/1', code: 'words_stay', message: 'words_stay' }];
  const page = await draw(h(cards.Steps, { p: ['then'] }));
  assert.match(page.textContent, /Write in Garden “Hi ‹what was written›”/);
  assert.match(page.textContent, /When nothing was written/);
  assert.match(page.textContent, /Tell everyone “Could not”/);
  assert.match(page.textContent, /What someone wrote stays in Family/);
  state.problems.value = [];
});

test('while chat is off, a document that uses chat can only be turned on or off', () => {
  const saved = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'a', do: 'send_message', to: 'reply', text: [{ text: 'ok' }] }]);
  system.setSystem({ ...system.system.value, chat: false });
  assert.equal(chat.chatHeld({ ...saved, enabled: false }, saved), false, 'turning it off is saved');
  assert.equal(chat.chatHeld({ ...saved, name: 'Other' }, saved), true, 'any other change is held');
  assert.equal(chat.chatHeld(rule([{ id: 't', kind: 'time', at: '07:00' }], []), undefined), false, 'a document without chat is not held');
  setHome();
  assert.equal(chat.chatHeld({ ...saved, name: 'Other' }, saved), false, 'with chat on it is saved as any');
});

test('a try-out tells a send_message its answer and who gave it, or a reply in words, or that it failed', () => {
  const d = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'ask', do: 'send_message', to: 'home', text: [{ text: 'Who?' }], actions: [{ label: 'I will', answer: 'mine' }, { label: 'Light', routine: 'good_night' }], wait: 'PT1H', answer_into: 'a', answered_by_into: 'who', reply_into: 'words' }]);
  const [c] = tryWith.choicesOf(d);
  assert.deepEqual(c.outcomes.map((o) => o.key), ['failed', 'a:mine', 'replied']);
  assert.deepEqual(tryWith.outcomeOf(c, 'a:mine', 'u_bob'), { step: 'ask', outcome: 'answered', answer: 'mine', by: 'u_bob' });
  assert.deepEqual(tryWith.outcomeOf(c, 'a:mine'), { step: 'ask', outcome: 'answered', answer: 'mine' });
  assert.deepEqual(tryWith.outcomeOf(c, 'replied', undefined, ' On my way '), { step: 'ask', outcome: 'replied', reply: 'On my way' });
  // A reply needs its words, at most 1,000 characters of them.
  assert.equal(tryWith.outcomeOf(c, 'replied', undefined, '  '), null);
  assert.equal(tryWith.outcomeOf(c, 'replied', undefined, 'x'.repeat(1200)).reply.length, tryWith.REPLY_CHARS);
  assert.deepEqual(tryWith.outcomeOf(c, 'failed'), { step: 'ask', outcome: 'failed' });
  // Without a wait there is no answer to pretend.
  const [n] = tryWith.choicesOf(rule([], [{ id: 'tell', do: 'send_message', to: 'home', text: [{ text: 'x' }] }]));
  assert.deepEqual(n.outcomes.map((o) => o.key), ['failed']);
});

test('a trace shows the placeholder for words, the writer and the conversation', async () => {
  const { Story } = await load('/src/editor/Runs.tsx');
  const d = { ...rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'answer', do: 'send_message', to: 'reply', text: [{ text: 'ok' }] }]), if: { op: 'contains', args: [{ trigger: 'text' }, { text: 'milk' }] } };
  const trace = {
    run: 'op_run_1',
    started: '2026-11-24T08:00:00Z',
    ended: '2026-11-24T08:00:01Z',
    result: 'finished',
    trigger: { id: 'said', facts: { person: 'u_bob', conversation: 'home', text: '‹message, 10 characters›', matched: 'contains' } },
    condition: { result: true, values: { '/args/0': { words: '‹message, 10 characters›' } } },
    steps: [{ id: 'answer', started: '2026-11-24T08:00:00Z', result: 'replied' }],
  };
  const page = await draw(h(Story, { trace, doc: d }));
  assert.match(page.textContent, /Bob in Family: ‹message, 10 characters›/);
  assert.match(page.textContent, /trigger\.text: ‹message, 10 characters›/);
  assert.ok(!page.textContent.includes('[object Object]'));
  assert.match(page.textContent, /Replied/);
});

test('a trace of a message in a conversation the reader is not in reads as one, its facts, its condition\'s values and its steps\' notes hidden', async () => {
  const { Story, hiddenNote } = await load('/src/editor/Runs.tsx');
  const d = { ...rule([{ id: 'said', kind: 'message', in: 'cv_other' }], [{ id: 'tell', do: 'send_message', to: 'cv_other', text: [{ text: 'ok' }] }, { id: 'more', do: 'send_message', to: 'home', text: [{ text: 'and' }] }]), if: { op: 'contains', args: [{ trigger: 'text' }, { text: 'milk' }] } };
  const trace = {
    run: 'op_run_2',
    started: '2026-11-24T08:00:00Z',
    ended: '2026-11-24T08:00:01Z',
    result: 'finished',
    // The core keeps only when it fired, the condition only whether it held (rules.md, "Traces").
    trigger: { id: 'said', facts: { hidden: true, at: '2026-11-24T08:00:00Z' } },
    condition: { result: true },
    steps: [
      { id: 'tell', started: '2026-11-24T08:00:00Z', result: 'sent', note: '{"hidden":true}' },
      { id: 'more', started: '2026-11-24T08:00:01Z', result: 'sent', conversation: 'home', note: 'a note of its own' },
    ],
  };
  const page = await draw(h(Story, { trace, doc: d }));
  const said = page.textContent.match(/a message in a conversation you are not in/g) ?? [];
  // Once for the trigger's facts, once for the step's note; no writer, no count of characters, no word of the note.
  assert.equal(said.length, 2);
  assert.doesNotMatch(page.textContent, /characters|hidden|\{/);
  assert.match(page.textContent, /The condition held/);
  // A note of the reader's own conversation is shown as before: only to the technical view.
  assert.doesNotMatch(page.textContent, /a note of its own/);
  // The run's line in the lists says what started it so too.
  const { startedBy } = await load('/src/pages/runsBrief.tsx');
  assert.equal(startedBy(trace, d.when), 'By a message in a conversation you are not in');
  assert.equal(hiddenNote('{"hidden":true}'), true);
  assert.equal(hiddenNote('{"hidden": true}'), true);
  assert.equal(hiddenNote('{"hidden":false}'), false);
  assert.equal(hiddenNote('hidden'), false);
  assert.equal(hiddenNote('{not json'), false);
  assert.equal(hiddenNote(undefined), false);
});

test("the Flow view's past runs say a hidden step's note as a message in a conversation you are not in, a note of the reader's own as it is", async () => {
  const flow = await load('/src/editor/flow.tsx');
  state.start(rule([{ id: 'said', kind: 'message', in: 'cv_other' }], [{ id: 'tell', do: 'send_message', to: 'cv_other', text: [{ text: 'ok' }] }, { id: 'more', do: 'send_message', to: 'home', text: [{ text: 'and' }] }]));
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  try {
    // A past run laid on the flow, as the core keeps it for a reader who is not in cv_other.
    flow.flowStill.value = true;
    flow.flowTrace.value = {
      run: 'op_run_3',
      started: '2026-11-24T08:00:00Z',
      ended: '2026-11-24T08:00:01Z',
      result: 'finished',
      trigger: { id: 'said', facts: { hidden: true, at: '2026-11-24T08:00:00Z' } },
      steps: [
        { id: 'tell', started: '2026-11-24T08:00:00Z', ended: '2026-11-24T08:00:00Z', result: 'sent', note: '{"hidden":true}' },
        { id: 'more', started: '2026-11-24T08:00:01Z', ended: '2026-11-24T08:00:01Z', result: 'sent', conversation: 'home', note: 'a note of its own' },
      ],
    };
    const page = await draw(h(flow.FlowView, {}));
    const status = page.all((n) => n.is('fl-status')).map((n) => n.textContent);
    assert.deepEqual(status, ['a message in a conversation you are not in', 'a note of its own']);
    assert.doesNotMatch(page.textContent, /"hidden"/);
  } finally {
    flow.flowTrace.value = null;
    flow.flowStill.value = false;
    delete globalThis.ResizeObserver;
  }
});

test('the limits the editor keeps: words, names, buttons, a message, an answer\'s id', async () => {
  // Words: 1 to 10 lines of 1 to 40 characters.
  assert.deepEqual(steps.wordLines(' good night \n\n night '), ['good night', 'night']);
  assert.equal(steps.wordLines(''), null);
  assert.equal(steps.wordLines(Array.from({ length: chat.WORDS_MAX + 1 }, (_, i) => `w${i}`).join('\n')), null);
  assert.deepEqual(steps.wordLines('x'.repeat(chat.WORD_CHARS)), ['x'.repeat(chat.WORD_CHARS)]);
  assert.equal(steps.wordLines('x'.repeat(chat.WORD_CHARS + 1)), null);
  // Names: added, taken off again, none past the limit.
  assert.deepEqual(steps.toggled(['u_amy'], 'g_kids', 2), ['u_amy', 'g_kids']);
  assert.deepEqual(steps.toggled(['u_amy', 'g_kids'], 'u_amy', 2), ['g_kids']);
  assert.equal(steps.toggled(['u_amy', 'g_kids'], 'u_bob', 2), null);
  assert.equal(chat.FROM_MAX, 20);
  assert.equal(chat.MENTION_MAX, 10);
  // A message: not empty, at most 4,000 characters and 20 parts.
  const { parseExprText } = parse;
  assert.equal(steps.messageCheck('Hello {trigger.person}', parseExprText), null);
  assert.match(steps.messageCheck('x'.repeat(steps.MESSAGE_CHARS + 1), parseExprText), /4000|4,000/);
  assert.match(steps.messageCheck(Array.from({ length: 11 }, () => 'a{trigger.person}').join(''), parseExprText), /20/);
  assert.ok(steps.messageCheck('  ', parseExprText));
  // An answer's id from its button's words, from their Latin letters, as the schema takes it, each once; words without one give answer, answer_2.
  for (const [label, used, want] of [['I will', [], 'i_will'], ['In an hour', ['in_an_hour'], 'in_an_hour_2'], ['30 min', [], 'min'], ['In 2 h', [], 'in_2_h'], ['Ja, gern!', [], 'ja_gern'], ['Später', [], 'spater'], ['!!!', [], 'answer'], ['Я візьму', [], 'answer'], ['Пізніше', ['answer'], 'answer_2'], ['OK, я', [], 'ok']]) {
    const id = steps.answerId(label, used);
    assert.equal(id, want);
    assert.match(id, /^[a-z][a-z0-9_]{0,31}$/);
  }
  assert.equal(steps.answerId('x'.repeat(80), []).length <= 32, true);
  // A button's words: at most 30 characters; a wait: at most 7 days.
  assert.equal(steps.labelProblem('x'.repeat(chat.LABEL_CHARS)), null);
  assert.match(steps.labelProblem('x'.repeat(chat.LABEL_CHARS + 1)), /30/);
  assert.ok(steps.labelProblem('   '));
  assert.equal(steps.waitOk('P7D'), true);
  assert.equal(steps.waitOk('P7DT1S'), false);
  assert.equal(steps.waitOk('PT0S'), false);
  assert.equal(chat.BUTTONS_MAX, 3);
});

test('the editor reads at most the overview\'s 200 conversations', async () => {
  chat.convs.value = null;
  answers((m, path) => (path === '/chat/conversations' ? Array.from({ length: chat.CONVERSATIONS_MAX + 5 }, (_, i) => ({ id: `cv_d${i}`, kind: 'direct', epoch: 'k3m9q2rt7a4x', name: `D${i}` })) : {}));
  await chat.loadConvs(true);
  assert.equal(chat.convs.value.length, chat.CONVERSATIONS_MAX);
  // A hub that does not answer leaves what was read as it was, and says that it failed.
  answers(() => ({ refusedWith: 500, error: { code: 'internal', message: 'x' } }));
  await chat.loadConvs(true);
  assert.equal(chat.convs.value.length, chat.CONVERSATIONS_MAX);
  assert.equal(chat.convsFailed.value, true);
  answers(() => ({}));
});

test('the three ready-made rules are built as the contract\'s examples, with Family and the reader, and offered only while chat is on', () => {
  const chatBlocks = blocks.BLOCKS.filter((b) => b.chat);
  assert.deepEqual(chatBlocks.map((b) => b.id), ['chat_ask', 'chat_word', 'chat_door']);
  const shape = (d) => JSON.stringify(d, (k, v) => (['text', 'label', 'name', 'description', 'device', 'part', 'routine', 'target', 'value', 'picture', 'from', 'words', 'id', 'enabled', 'place', 'args'].includes(k) ? undefined : v));
  const [ask, word, door] = chatBlocks.map((b) => b.make());
  // Asks and waits: the example's steps, as it has them.
  assert.equal(shape(ask.then), shape(example('chat-washing-who-hangs-it-up').then));
  assert.equal(ask.then[0].to, 'home');
  assert.deepEqual(ask.then[1].branches[0].then[0].text, [{ text: 'Thank you, ' }, { expr: { var: 'who' } }, { text: '.' }]);
  // The examples' answer ids, whatever the buttons' words are in the reader's language.
  assert.deepEqual(ask.then[0].actions.map((a) => a.answer), example('chat-washing-who-hangs-it-up').then[0].actions.map((a) => a.answer));
  // Started by a message: the example's steps, its lock with the device left to choose; Family, the reader as who writes, the example's words, a reply to it.
  assert.equal(shape(word.then), shape(example('chat-good-night-to-home').then));
  assert.deepEqual(word.then[1], { id: 'lock', do: 'command', target: { blank: 'fill_in' }, capability: 'lock', command: 'lock' });
  assert.deepEqual(word.when[0], { id: 'said', kind: 'message', in: 'home', from: ['u_amy'], words: { contains: ['good night'] } });
  const reply = word.then.find((s) => s.do === 'send_message');
  assert.deepEqual({ to: reply.to, reply_to: reply.reply_to, quiet: reply.quiet }, { to: 'reply', reply_to: 'trigger', quiet: true });
  // A camera's picture: the doorbell and its camera left to choose, the button runs a routine.
  assert.equal(shape(door.then), shape(example('chat-doorbell-picture').then));
  assert.equal(door.then[0].picture.blank, 'fill_in');
  // Each one says, as it is, only what the check takes: no conversation's id, no group.
  for (const d of [ask, word, door]) assert.ok(!/"(cv|g)_/.test(JSON.stringify(d)), JSON.stringify(d));
  // Offered by the gallery only while chat is on and the person has it.
  const shown = () => blocks.BLOCKS.filter((b) => !b.chat || chat.chatHere()).map((b) => b.id);
  assert.ok(shown().includes('chat_word'));
  system.setSystem({ ...system.system.value, chat: false });
  assert.ok(!shown().some((x) => x.startsWith('chat_')));
});

test('wrong_type is said by its place: a reply into another conversation, a step that writes no message here, and in a recipe that it names no conversation and no group', () => {
  const at = (where) => cards.problemText({ at: where, code: 'wrong_type', message: 'wrong_type' });
  state.doc.value = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'm', do: 'send_message', to: 'cv_trip', reply_to: 'trigger', text: [{ text: 'x' }] }, { id: 'n', do: 'send_message', to: 'home', reply_to: { step: 'm' }, text: [{ text: 'y' }], mention: ['g_kids'] }]);
  assert.match(at('/then/0/reply_to'), /A reply goes into the conversation of the message it answers/);
  assert.match(at('/then/1/reply_to/step'), /replies to a step that writes no message, or writes it in another conversation/);
  // A value of the wrong type inside the message keeps the editor's usual words.
  assert.equal(at('/then/1/text/0/expr'), 'These cannot be compared.');
  // In a recipe: a conversation, a group of people mentioned, who writes, whose answer counts, whom a notification tells.
  const recipe = (r) => ({ format: 1, type: 'recipe', id: 'r', name: 'R', blanks: [{ id: 'a', title: 'A', type: 'part' }], rule: r });
  state.doc.value = recipe({ ...rule([{ id: 'said', kind: 'message', in: 'cv_trip', from: ['g_kids'] }], [{ id: 'm', do: 'send_message', to: 'cv_trip', text: [{ text: 'x' }], mention: ['g_kids'], wait: 'PT1H', answer_from: ['g_kids'], reply_into: 'w' }, { id: 't', do: 'notify', to: ['g_kids'], message: [{ text: 'z' }] }]) });
  for (const where of ['/rule/when/0/in', '/rule/when/0/from/0', '/rule/then/0/to', '/rule/then/0/mention/0', '/rule/then/0/answer_from/0', '/rule/then/1/to/0']) assert.match(at(where), /A recipe names only Family or the conversation a message was written in, and no group of people/, where);
  // Elsewhere in a recipe, the usual words.
  assert.equal(at('/rule/then/0/text/0/expr'), 'These cannot be compared.');
});

test('a send_message line in the text view takes no option but "stop on failure"', () => {
  const d = rule([{ id: 'said', kind: 'message', in: 'home' }], [{ id: 'a', do: 'send_message', to: 'reply', text: [{ text: 'ok' }], on_failure: 'stop' }]);
  const { text, back } = roundTrip(d);
  assert.match(text, /reply "ok", stop on failure/);
  assert.equal(back.then[0].on_failure, 'stop');
  for (const opt of [', without waiting', ', at most 10 s', ', retry 2 times every 30 s', ', then stop']) {
    const r = parse.parseDoc(text.replace(', stop on failure', opt), d);
    assert.ok('error' in r, `${opt} is refused`);
  }
  // A command keeps its options.
  const c = rule([{ id: 't', kind: 'time', at: '07:00' }], [{ id: 'c', do: 'command', target: { device: 'd_to_do', part: 'main' }, capability: 'list', command: 'clear_done', wait_for_outcome: false, timeout: 'PT10S' }]);
  assert.equal(roundTrip(c).back.then[0].timeout, 'PT10S');
});

test('a wait for a message is made in the list editor and the Flow view as well, only while chat is on and the person has it', async () => {
  const offered = () => kinds.STEP_KINDS.filter((k) => !k.chat || chat.chatHere()).map((k) => k.kind);
  assert.ok(offered().includes('wait_message'));
  const [w] = kinds.newSteps('wait_message');
  assert.equal(w.do, 'wait_for');
  assert.deepEqual({ kind: w.trigger.kind, in: w.trigger.in }, { kind: 'message', in: 'home' });
  assert.equal(w.timeout, 'PT1H');
  // It reads back from the text view as the wait it is.
  const { back } = roundTrip(rule([{ id: 't', kind: 'time', at: '07:00' }], [w]));
  assert.equal(back.then[0].trigger.kind, 'message');
  // The Flow view's palette has it among the waits.
  const flow = await load('/src/editor/flow.tsx');
  const waits = flow.paletteGroups().find((g) => g.key === 'flow.group_wait');
  assert.ok(waits.kinds.some((k) => k.kind === 'wait_message'));
  system.setSystem({ ...system.system.value, chat: false });
  assert.ok(!offered().includes('wait_message'));
  assert.ok(!flow.paletteGroups().some((g) => g.kinds.some((k) => k.kind === 'wait_message')));
});

test("the reader's conversations are the reader's own: another person signing in reads them anew, nothing of the one before named", async () => {
  setHome();
  chat.admins.value = new Map([['cv_trip', ['Amy']]]);
  assert.equal(chat.convName('cv_trip'), 'Trip');
  system.session.value = null;
  system.session.value = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'administer' }, chat: true };
  assert.equal(chat.convs.value, null, "Amy's conversations are let go");
  assert.equal(chat.admins.value.size, 0);
  answers((m, path) => (path === '/chat/conversations' ? [{ id: 'cv_chess', kind: 'group', epoch: 'k3m9q2rt7a4x', name: 'Chess', home: true, home_hears: 'everything', pass_on: false }] : {}));
  requests.length = 0;
  await chat.loadConvs();
  assert.deepEqual(requests.map((r) => r.path), ['/chat/conversations'], "Bob's are read, not Amy's reading kept");
  assert.equal(chat.convName('cv_trip'), 'a conversation you are not in');
  answers(() => ({}));
  setHome();
});

test("a reading of the conversations still under way when another person signs in is let go: its answer was the one before's", async () => {
  setHome();
  const anas = [{ id: 'cv_amy_bob', kind: 'direct', epoch: 'k3m9q2rt7a4x', name: "Amy's secret", home: true, home_hears: 'everything', pass_on: false }];
  for (const fails of [false, true]) {
    let arrive;
    const late = new Promise((r) => (arrive = r));
    // Amy's reading is answered late; one made for Bob (a sentence on the page names a conversation) is his, and holds none of hers.
    answers(async (m, path) => {
      if (path !== '/chat/conversations') return {};
      if (system.session.peek()?.person.id !== 'u_amy') return [];
      await late;
      return fails ? { refusedWith: 503, error: { code: 'internal', message: 'internal' } } : anas;
    });
    const reading = chat.loadConvs(true);
    system.session.value = null;
    system.session.value = { person: { id: 'u_bob', name: 'Bob' }, rights: { home: 'administer' }, chat: true };
    arrive();
    await reading;
    await settle(20);
    assert.ok(!(chat.convs.value ?? []).some((c) => c.id === 'cv_amy_bob'), "Amy's conversations are not taken for Bob's");
    assert.equal(chat.convsFailed.value, false, "Amy's failed reading says nothing to Bob");
    answers(() => ({}));
    setHome();
  }
});
