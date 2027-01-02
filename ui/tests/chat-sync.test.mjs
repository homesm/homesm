// How the page's copy of a conversation applies what arrives (chat/sync.ts;
// docs/contracts/api.md, "Order, catching up, sending once"), driven by
// scripted sequences as the core would send them: a client away through many
// changes, a hole, two parts with live changes between, reset, another
// epoch, being taken out while away and put back, the numbers an answer
// covers, expired_before, a bare number, and the limits a copy keeps.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

let Copy, HELD_MAX, MESSAGES_MAX, Typists, Pace;
before(async () => {
  ({ Copy, HELD_MAX, MESSAGES_MAX, Typists, Pace } = await load('/src/chat/sync.ts'));
});
after(done);

const E = 'k3m9q2rt7a4x';
const people = [
  { id: 'u_amy', name: 'Amy', colour: 'teal' },
  { id: 'u_bob', name: 'Bob', colour: 'amber' },
];
const header = (seq, extra = {}) => ({ id: 'cv_trip', kind: 'group', scope: 'home', name: 'Trip', members: [], people, seq, epoch: E, expired_before: 0, start: 0, pins: [], mine: { alerts: 'all' }, ...extra });
const at = (n) => new Date(Date.UTC(2026, 10, 24, 8, 0, 0) + n * 1000).toISOString();
const msg = (place, rev = place, extra = {}) => ({ id: `m_${place}`, place, rev, at: at(place), kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts: [{ kind: 'text', text: `words ${place} at ${rev}`, alt: `words ${place} at ${rev}` }], ...extra });
const mine = (place, key, extra = {}) => msg(place, place, { author: { kind: 'person', id: 'u_amy' }, client_id: key, ...extra });
const answer = (seq, messages, extra = {}) => ({ epoch: E, conversation: header(seq, extra.header), messages, more: false, expired_before: 0, ...extra });
const change = (seq, extra = {}) => ({ epoch: E, seq, ...extra });
const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
const places = (c) => c.list().map((m) => m.place);

/** A copy that has the topic's first state: messages 1 to `n`. */
function loaded(n = 10) {
  const c = new Copy('cv_trip', 'u_amy');
  assert.equal(c.subscribing(), undefined, 'the first subscription asks for the full state');
  assert.deepEqual(c.state(answer(n, range(1, n).map((p) => msg(p)))), []);
  assert.equal(c.last, n);
  return c;
}

test('live changes in order are applied; one not above the last applied is dropped and is no hole', () => {
  const c = loaded(10);
  assert.deepEqual(c.change(change(11, { message: msg(11) })), []);
  assert.deepEqual(c.change(change(12, { message: msg(5, 12) })), [], 'an edit of message 5');
  assert.equal(c.last, 12);
  assert.equal(c.messages.get('m_5').rev, 12);
  // The same number again, and one below: dropped, nothing asked.
  assert.deepEqual(c.change(change(12, { message: msg(5, 12, { parts: [] }) })), []);
  assert.deepEqual(c.change(change(3, { message: msg(3, 3) })), []);
  assert.equal(c.messages.get('m_5').parts.length, 1);
  assert.deepEqual(places(c), range(1, 11));
});

test('a message is applied only when its rev is higher, and one id is one message', () => {
  const c = loaded(10);
  c.subscribing();
  c.state(answer(14, [msg(4, 14), msg(4, 12), msg(11, 13)], { upto: 14 }));
  assert.equal(c.messages.get('m_4').rev, 14, 'the older form that came after is not applied');
  assert.equal(c.list().filter((m) => m.id === 'm_4').length, 1);
  assert.equal(c.messages.size, 11);
});

test('a hole asks again from the last number, holds what follows, and applies it after the answer', () => {
  const c = loaded(5);
  assert.deepEqual(c.change(change(6, { message: msg(6) })), []);
  // 7 is missing.
  assert.deepEqual(c.change(change(8, { message: msg(8) })), [{ kind: 'resync', since: 6 }]);
  assert.equal(c.waiting, true);
  assert.deepEqual(c.change(change(9, { message: msg(9) })), [], 'held while the answer is awaited');
  assert.equal(c.last, 6);
  // The answer covers up to 8: 7 and 8 arrive; 9 is applied after it.
  assert.deepEqual(c.state(answer(8, [msg(7), msg(8)], { upto: 8 })), []);
  assert.equal(c.last, 9);
  assert.equal(c.waiting, false);
  assert.deepEqual(places(c), range(1, 9));
  // The 7 that comes late is dropped, and asks for nothing.
  assert.deepEqual(c.change(change(7, { message: msg(7) })), []);
});

test('numbers an answer covers count as received: a change the person may not see is no hole', () => {
  const c = loaded(5);
  c.change(change(8, { message: msg(8) }));
  // 6 and 7 were changes this person may not see: the answer holds only 8 and covers up to 8.
  c.state(answer(8, [msg(8)], { upto: 8 }));
  assert.equal(c.last, 8);
  assert.deepEqual(c.change(change(9)), [], 'a bare number: received, nothing to show');
  assert.equal(c.last, 9);
  assert.deepEqual(places(c), [1, 2, 3, 4, 5, 8]);
});

test('a client away through many changes catches up in parts, holding live changes between them', () => {
  const c = loaded(10);
  // Away: 600 changes happened. Subscribing again names the last number applied.
  assert.equal(c.subscribing(), 10);
  // The first part: 300 messages, more left, covering up to 310.
  assert.deepEqual(c.state(answer(610, range(11, 310).map((p) => msg(p)), { upto: 310, more: true })), [{ kind: 'resync', since: 310 }]);
  assert.equal(c.last, 310);
  // Live changes arrive between the parts: held.
  assert.deepEqual(c.change(change(611, { message: msg(611) })), []);
  assert.deepEqual(c.change(change(612, { message: msg(3, 612) })), []);
  assert.equal(c.last, 310);
  assert.equal(c.messages.has('m_611'), false);
  // The second and last part: messages up to 610, among them an edit of message 2.
  assert.deepEqual(c.state(answer(610, [msg(2, 400), ...range(311, 610).map((p) => msg(p))], { upto: 610, more: false })), []);
  // Held changes above what the answer covers are applied after it, in order.
  assert.equal(c.last, 612);
  assert.equal(c.messages.get('m_2').rev, 400);
  assert.equal(c.messages.get('m_3').rev, 612);
  assert.ok(c.messages.has('m_611'));
  assert.deepEqual(places(c), range(1, 611));
});

test('a copy holds at most its limit of messages, the oldest gone and read again when scrolled to', () => {
  const c = loaded(10);
  c.subscribing();
  c.state(answer(1110, range(11, 1110).map((p) => msg(p)), { upto: 1110 }));
  assert.equal(c.messages.size, MESSAGES_MAX);
  assert.equal(c.list()[0].place, 1110 - MESSAGES_MAX + 1);
  assert.equal(c.older, true);
  assert.equal(c.last, 1110);
});

test('an edit of a message older than the copy holds is left for its page: the copy stays one run of places', () => {
  // The topic's first state: the newest 50 of 100, older ones left.
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(100, range(51, 100).map((p) => msg(p)), { more: true }));
  assert.equal(c.older, true);
  // Away, message 5 was edited and 101 written: what changed holds both.
  c.subscribing();
  c.state(answer(102, [msg(5, 102), msg(101)], { upto: 102 }));
  assert.equal(c.messages.has('m_5'), false, 'not taken out of its place');
  assert.equal(c.list()[0].place, 51, 'scrolling up asks before 51');
  // A live edit of an old one is the same; one the copy holds is applied.
  c.change(change(103, { message: msg(7, 103) }));
  c.change(change(104, { message: msg(60, 104) }));
  assert.equal(c.messages.has('m_7'), false);
  assert.equal(c.messages.get('m_60').rev, 104);
  // The page before 51 brings message 5 as it is now.
  c.page(answer(104, range(5, 50).map((p) => (p === 5 ? msg(5, 102) : p === 7 ? msg(7, 103) : msg(p))), { more: true }));
  assert.equal(c.messages.get('m_5').rev, 102);
  assert.deepEqual(places(c), range(5, 101));
  assert.equal(c.last, 104);
});

test('held changes that the answer covers are dropped; beyond the limit the copy asks again', () => {
  const c = loaded(5);
  c.subscribing();
  c.change(change(6, { message: msg(6) }));
  // The answer covers 6 already: the held 6 is not applied twice.
  c.state(answer(6, [msg(6)], { upto: 6 }));
  assert.equal(c.last, 6);
  // More held than the limit: they are dropped, and after the answer the copy asks from its last number.
  c.subscribing();
  for (const s of range(7, 7 + HELD_MAX)) c.change(change(s, { message: msg(s) }));
  assert.deepEqual(c.state(answer(6, [], { upto: 6 })), [{ kind: 'resync', since: 6 }]);
  assert.deepEqual(c.state(answer(7 + HELD_MAX, range(7, 7 + HELD_MAX).map((p) => msg(p)), { upto: 7 + HELD_MAX })), []);
  assert.equal(c.last, 7 + HELD_MAX);
});

test('reset: the copy is dropped and starts from the newest page', () => {
  const c = loaded(10);
  c.change(change(11, { message: mine(11, 'a'.repeat(32)) }));
  c.subscribing();
  // The client's number was below expired_before: the core answers the newest page with reset.
  const fx = c.state(answer(900, [msg(899), msg(900)], { reset: true, more: true, expired_before: 850, header: { expired_before: 850 } }));
  assert.deepEqual(fx, [{ kind: 'reset', unsent: [] }], 'the same epoch: nothing of the person’s is lost');
  assert.deepEqual(places(c), [899, 900]);
  assert.equal(c.last, 900);
  assert.equal(c.expiredBefore, 850);
  assert.equal(c.older, true);
});

test('another epoch drops the copy, loads again and hands back what the home no longer has', () => {
  const c = loaded(10);
  const kept = 'b'.repeat(32);
  const lost = 'c'.repeat(32);
  c.change(change(11, { message: mine(11, kept) }));
  c.change(change(12, { message: mine(12, lost) }));
  c.change(change(13, { message: mine(13, 'd'.repeat(32), { removed: { at: at(13) } }) }));
  const gone = 'f'.repeat(32);
  c.change(change(14, { message: mine(14, gone) }));
  // A live change of another epoch (the chat file was restored): the copy is dropped and the topic loaded again.
  assert.deepEqual(c.change({ epoch: 'zzzzzzzz', seq: 7, message: msg(7) }), [{ kind: 'reload' }]);
  assert.equal(c.messages.size, 0);
  assert.equal(c.subscribing(), undefined, 'loaded again in full');
  // The restored file has the first of the person's messages, not the second; a third it holds removed, its mark carrying its key to its writer.
  const restored = { ...answer(14, [msg(10), mine(11, kept), mine(14, gone, { parts: undefined, removed: { by: { kind: 'person', id: 'u_amy' } } })]), epoch: 'zzzzzzzz' };
  restored.conversation.epoch = 'zzzzzzzz';
  const fx = c.state(restored);
  assert.equal(fx.length, 1);
  assert.equal(fx[0].kind, 'reset');
  assert.deepEqual(
    fx[0].unsent.map((m) => m.client_id),
    [lost],
  );
  assert.equal(c.epoch, 'zzzzzzzz');
  assert.deepEqual(places(c), [10, 11, 14]);
  // A change of the old epoch now is another epoch too.
  assert.deepEqual(c.change(change(12, { message: msg(12) })), [{ kind: 'reload' }]);
});

test('a chat file made anew by an erase hands back nothing written before its first line', () => {
  const c = loaded(10);
  c.change(change(11, { message: mine(11, 'e'.repeat(32)) }));
  // The home's chat was erased with chat on: Family starts anew in another epoch, with its first line written after everything.
  const anew = { ...answer(1, [msg(1, 1, { at: at(500), kind: 'system', author: { kind: 'home' }, parts: undefined, system: { event: 'welcome' } })]), epoch: 'nnnnnnnn' };
  anew.conversation.epoch = 'nnnnnnnn';
  assert.deepEqual(c.change({ epoch: 'nnnnnnnn', seq: 1 }), [{ kind: 'reload' }]);
  c.subscribing();
  assert.deepEqual(c.state(anew), [{ kind: 'reset', unsent: [] }]);
  assert.deepEqual(places(c), [1]);
});

test('being taken out while away and put back: answered reset, and the copy starts anew', () => {
  const c = loaded(10);
  // Away: taken out (that "out" was missed) and put back with a new start of 40.
  assert.equal(c.subscribing(), 10);
  const fx = c.state(answer(45, [msg(41), msg(45)], { reset: true, header: { start: 40 } }));
  assert.deepEqual(fx, [{ kind: 'reset', unsent: [] }]);
  assert.deepEqual(places(c), [41, 45]);
  assert.equal(c.header.start, 40);
});

test('being out is the last thing on the topic: the copy is emptied, and coming back starts empty', () => {
  const c = loaded(10);
  assert.deepEqual(c.change(change(11, { out: true })), [{ kind: 'out' }]);
  assert.equal(c.out, true);
  assert.equal(c.messages.size, 0);
  assert.deepEqual(c.change(change(12, { message: msg(12) })), [], 'nothing is applied once out');
  // Put back: subscribing again starts with an empty copy and the full state.
  assert.equal(c.subscribing(), undefined);
  assert.equal(c.out, false);
  c.state(answer(20, [msg(20)]));
  assert.deepEqual(places(c), [20]);
});

test('expired_before drops what the copy holds from before it, and nothing older comes back', () => {
  const c = loaded(10);
  c.change(change(11, { expired_before: 5 }));
  assert.deepEqual(places(c), [5, 6, 7, 8, 9, 10]);
  c.subscribing();
  c.state(answer(12, [msg(3, 12)], { upto: 12 }));
  assert.equal(c.messages.has('m_3'), false);
});

test('a change too large for the bus, with its size and no message, is asked for again', () => {
  const c = loaded(10);
  assert.deepEqual(c.change(change(11, { size: 4000 })), [{ kind: 'resync', since: 10 }]);
  c.state(answer(11, [msg(11)], { upto: 11 }));
  assert.equal(c.last, 11);
  assert.ok(c.messages.has('m_11'));
});

test('an older header never replaces a newer one; read marks move forward in their epoch only', () => {
  const c = loaded(10);
  c.change(change(11, { conversation: header(11, { name: 'Trip to the sea' }) }));
  c.page(answer(10, [msg(1)], { more: false }));
  assert.equal(c.header.name, 'Trip to the sea');
  c.readMark({ conversation: 'cv_trip', epoch: E, by: 'u_bob', seq: 9 });
  c.readMark({ conversation: 'cv_trip', epoch: E, by: 'u_bob', seq: 4 });
  c.readMark({ conversation: 'cv_trip', epoch: 'other000', by: 'u_bob', seq: 11 });
  c.readMark({ conversation: 'cv_trip', epoch: E, by: 'u_amy', seq: 11 });
  assert.deepEqual(c.header.read, [
    { person: 'u_bob', seq: 9 },
    { person: 'u_amy', seq: 11 },
  ]);
  assert.equal(c.header.my_read, 11);
});

test('writing marks are shown for the time the frame says, a message clears one, and they are sent at most once in 3 s', () => {
  const w = new Typists();
  w.add('u_bob', 6000, 1000);
  w.add('u_cleo', 6000, 3000);
  assert.deepEqual(w.who(6999), ['u_bob', 'u_cleo']);
  assert.equal(w.next(), 7000);
  assert.deepEqual(w.who(7000), ['u_cleo']);
  assert.equal(w.clear('u_cleo'), true);
  assert.deepEqual(w.who(7001), []);
  assert.equal(w.next(), undefined);
  const pace = new Pace(3000);
  assert.equal(pace.may(10_000), true);
  assert.equal(pace.may(12_999), false);
  assert.equal(pace.may(13_000), true);
});

test('reading earlier pages lets go of the newest end, so the limit never stops scrolling up; back at the end, since from the newest place held', () => {
  // The topic's first state: the newest 50 of 3,000.
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(3000, range(2951, 3000).map((p) => msg(p)), { more: true }));
  // Scrolling up: page after page of 100, well beyond what a copy holds.
  for (let before = 2951; before > 351; before -= 100) {
    const first = c.list()[0].place;
    assert.equal(first, before, 'each page is asked before the oldest held');
    c.page(answer(3000, range(before - 100, before - 1).map((p) => msg(p)), { more: true }));
    assert.equal(c.list()[0].place, before - 100, 'the page read is kept');
    assert.ok(c.messages.size <= MESSAGES_MAX);
  }
  assert.equal(c.messages.size, MESSAGES_MAX);
  assert.equal(c.newer, true);
  assert.equal(c.list()[0].place, 351);
  assert.equal(c.list().at(-1).place, 351 + MESSAGES_MAX - 1, 'the newest end was let go');
  // Meanwhile a new message and an edit of one held arrive live: the edit is taken, the new one waits for the end.
  assert.deepEqual(c.change(change(3001, { message: msg(3001) })), []);
  assert.deepEqual(c.change(change(3002, { message: msg(500, 3002) })), []);
  assert.equal(c.messages.has('m_3001'), false);
  assert.equal(c.messages.get('m_500').rev, 3002);
  assert.equal(c.last, 3002);
  // Back at the end: more is missing than a copy holds, so the newest is loaded anew.
  assert.deepEqual(c.back(), [{ kind: 'reload' }]);
  assert.equal(c.newer, false);
});

test('back at the end after a few earlier pages, the copy asks since its newest place and is one run again', () => {
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(1100, range(1051, 1100).map((p) => msg(p)), { more: true }));
  for (let before = 1051; before > 51; before -= 100) c.page(answer(1100, range(before - 100, before - 1).map((p) => msg(p)), { more: true }));
  assert.equal(c.newer, true);
  const top = c.list().at(-1).place;
  assert.equal(top, 1050);
  c.change(change(1101, { message: msg(1101) }));
  assert.equal(c.back().at(0).since, top);
  assert.equal(c.waiting, true);
  // A live change while the answer is awaited is held.
  c.change(change(1102, { message: msg(1102) }));
  // The core answers every message after 1,050 (their places are the numbers they were written with).
  assert.deepEqual(c.state(answer(1101, range(1051, 1101).map((p) => msg(p)), { upto: 1101 })), []);
  assert.equal(c.newer, false);
  assert.equal(c.last, 1102);
  assert.equal(c.list().at(-1).place, 1102, 'the live change held meanwhile is applied after it');
  assert.deepEqual(places(c), range(1102 - MESSAGES_MAX + 1, 1102), 'one run of places, the oldest let go again');
  assert.equal(c.older, true);
  // Nothing to come back to: no request.
  assert.deepEqual(c.back(), []);
});

test('the page around a message found further back than the copy reaches stands alone, the newer ones left to come back to', () => {
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(500, range(451, 500).map((p) => msg(p)), { more: true }));
  c.around(answer(500, range(100, 150).map((p) => msg(p)), { more: true }));
  assert.deepEqual(places(c), range(100, 150));
  assert.equal(c.older, true);
  assert.equal(c.newer, true);
  assert.deepEqual(c.back(), [{ kind: 'resync', since: 150 }]);
  // A page that meets what the copy holds joins it.
  const d = new Copy('cv_trip', 'u_amy');
  d.subscribing();
  d.state(answer(200, range(151, 200).map((p) => msg(p)), { more: true }));
  d.around(answer(200, range(130, 160).map((p) => msg(p)), { more: true }));
  assert.deepEqual(places(d), range(130, 200));
  assert.equal(d.newer, false);
});

test('a copy fed the live changes and one fed the since parts end in the same list and header', () => {
  // 600 changes after the first state of 100: new messages, edits and removals of old ones, a header change.
  const changes = [];
  const now = new Map(range(1, 100).map((p) => [`m_${p}`, msg(p)]));
  let seq = 100;
  for (let i = 0; i < 600; i++) {
    seq++;
    let m;
    if (i % 5 === 1) m = msg(1 + ((i * 7) % 100), seq);
    else if (i % 5 === 3) m = { ...msg(1 + ((i * 11) % 100), seq), removed: { at: at(seq) }, parts: undefined };
    else m = msg(seq);
    now.set(m.id, m);
    const c = change(seq, { message: m, ...(i === 300 ? { conversation: header(seq, { name: 'Ski trip' }) } : {}) });
    changes.push(c);
  }
  const first = answer(100, range(1, 100).map((p) => msg(p)));
  // One stayed connected and was fed every change as it came.
  const stayed = new Copy('cv_trip', 'u_amy');
  stayed.subscribing();
  stayed.state(first);
  for (const c of changes) assert.deepEqual(stayed.change(c), []);
  // The other was away and caught up with since, in two parts as the core answers: each message as it is now.
  const away = new Copy('cv_trip', 'u_amy');
  away.subscribing();
  away.state(first);
  assert.equal(away.subscribing(), 100);
  const changed = [...now.values()].filter((m) => m.rev > 100).sort((a, b) => a.rev - b.rev);
  const half = changed.filter((m) => m.rev <= 400);
  const rest = changed.filter((m) => m.rev > 400);
  assert.deepEqual(away.state(answer(700, half, { upto: 400, more: true, header: { name: 'Ski trip' } })), [{ kind: 'resync', since: 400 }]);
  assert.deepEqual(away.state(answer(700, rest, { upto: 700, header: { name: 'Ski trip' } })), []);
  assert.equal(away.last, stayed.last);
  assert.deepEqual(away.list(), stayed.list());
  // The header as each last read it: the same but for the number it was read at (an answer's is the newest).
  const { seq: _a, ...awayHeader } = away.header;
  const { seq: _s, ...stayedHeader } = stayed.header;
  assert.deepEqual(awayHeader, stayedHeader);
  assert.equal(away.header.name, 'Ski trip');
});

test('back at the end, a since answer in two parts goes on from its own upto: no message between the parts is lost', () => {
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(1100, range(1051, 1100).map((p) => msg(p)), { more: true }));
  for (let before = 1051; before > 51; before -= 100) c.page(answer(1100, range(before - 100, before - 1).map((p) => msg(p)), { more: true }));
  assert.equal(c.newer, true);
  const top = c.list().at(-1).place;
  // 300 new messages arrive live while earlier pages are read: their numbers count, the messages wait for the end.
  for (let s = 1101; s <= 1400; s++) c.change(change(s, { message: msg(s) }));
  assert.equal(c.last, 1400);
  assert.deepEqual(c.back(), [{ kind: 'resync', since: top }]);
  // The core answers in two parts (256 KiB each at most): the next part is asked from the first's upto.
  assert.deepEqual(c.state(answer(1400, range(top + 1, 1200).map((p) => msg(p)), { upto: 1200, more: true })), [{ kind: 'resync', since: 1200 }]);
  assert.deepEqual(c.state(answer(1400, range(1201, 1400).map((p) => msg(p)), { upto: 1400 })), []);
  assert.equal(c.last, 1400);
  assert.deepEqual(places(c), range(1400 - MESSAGES_MAX + 1, 1400), 'one run of places, none missing');
});

test('a page around a message newer than the newest held, while the newest end is let go, stands alone and holds the message', () => {
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  c.state(answer(2000, range(1951, 2000).map((p) => msg(p)), { more: true }));
  for (let before = 1951; before > 951; before -= 100) c.page(answer(2000, range(before - 100, before - 1).map((p) => msg(p)), { more: true }));
  assert.equal(c.newer, true);
  const newest = c.list().at(-1).place;
  assert.ok(newest < 1975);
  // A search's find at 1975: the page around it reaches past the newest held.
  c.around(answer(2000, range(1950, 2000).map((p) => msg(p)), { more: true }));
  assert.equal(c.messages.has('m_1975'), true, 'the message found is held');
  assert.deepEqual(places(c), range(1950, 2000));
  assert.equal(c.newer, true);
});

test('a state nobody asked for, with upto, is a resync\'s answer: what changed is applied to the copy held', () => {
  const c = loaded(10);
  c.change(change(11, { message: msg(11) }));
  // A change too large for the bus, or one the core could not send as the next number: it reads from
  // its last number sent and sends the topic's state, as resync answers, without being asked.
  assert.deepEqual(c.state(answer(13, [msg(12), msg(5, 13)], { upto: 13 })), []);
  assert.deepEqual(places(c), range(1, 12));
  assert.equal(c.messages.get('m_5').rev, 13);
  assert.equal(c.last, 13);
  assert.equal(c.waiting, false);
  // In parts: the next is asked for at once, and live changes wait for it.
  assert.deepEqual(c.state(answer(20, [msg(14)], { upto: 14, more: true })), [{ kind: 'resync', since: 14 }]);
  assert.deepEqual(c.change(change(21, { message: msg(21) })), []);
  assert.deepEqual(c.state(answer(20, range(15, 20).map((p) => msg(p)), { upto: 20 })), []);
  assert.equal(c.last, 21);
  // 13 was the edit of message 5: no message has that place.
  assert.deepEqual(places(c), [...range(1, 12), ...range(14, 21)]);
  // A state without upto is the topic's full state (subscribed again): the copy starts from it.
  c.state(answer(30, [msg(30)]));
  assert.deepEqual(places(c), [30]);
});

test('a pin\'s end and expired_before arriving live carry the header: the pin goes from the top, and what was taken away from the copy', () => {
  const c = new Copy('cv_trip', 'u_amy');
  c.subscribing();
  const pin = { message: 'm_5', by: 'u_bob', at: at(5), until: at(100), line: 'words 5 at 5' };
  c.state(answer(10, range(1, 10).map((p) => msg(p)), { header: { pins: [pin] } }));
  assert.deepEqual(c.header.pins, [pin]);
  // The core took the pin down at its end: a change of the message with its own number, and the header.
  assert.deepEqual(c.change(change(11, { message: msg(5, 11), conversation: header(11, { pins: [] }) })), []);
  assert.deepEqual(c.header.pins, []);
  assert.equal(c.messages.get('m_5').rev, 11);
  // A header read before it never brings the pin back.
  c.subscribing();
  c.state(answer(11, [], { upto: 11, header: { seq: 10, pins: [pin] } }));
  assert.deepEqual(c.header.pins, []);
  // The keeping time took messages before 8 away: dropped from the copy, the header saying so.
  assert.deepEqual(c.change(change(12, { expired_before: 8, conversation: header(12, { expired_before: 8 }) })), []);
  assert.deepEqual(places(c), [8, 9, 10]);
  assert.equal(c.header.expired_before, 8);
  assert.equal(c.last, 12);
});

test('a camera\'s still the reader may not see arrives as hidden, naming no camera, in the place of the still that was coming', () => {
  const c = loaded(10);
  const still = (rev, attachment) => msg(11, rev, { author: { kind: 'home' }, parts: [{ kind: 'text', text: 'Someone at the door', alt: 'Someone at the door' }], attachment: { kind: 'picture', from: 'camera', ...attachment } });
  c.change(change(11, { message: still(11, { state: 'coming' }) }));
  assert.equal(c.messages.get('m_11').attachment.state, 'coming');
  c.change(change(12, { message: still(12, { hidden: true }) }));
  assert.deepEqual(c.messages.get('m_11').attachment, { kind: 'picture', from: 'camera', hidden: true });
});
