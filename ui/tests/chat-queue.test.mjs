// What waits after a lost connection (chat/queue.ts): at most 100
// messages for 7 days, text only, each with its key and how long it waited,
// sent in order when the home answers. No answer, a fault of the hub and
// "too many" are not refusals (the same key again, nothing after it first);
// any other refusal leaves that message "not sent" and the rest go on; a
// waiting reply to a refused message is held too; nothing leaves unseen.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

let q, ApiError;
before(async () => {
  q = await load('/src/chat/queue.ts');
  ({ ApiError } = await load('/src/api/client.ts'));
});
after(done);

const DAY = 24 * 3600_000;
const T0 = Date.UTC(2026, 10, 24, 14, 0, 0);
const text = (s) => [{ kind: 'text', text: s }];
/** A shelf of the test's own: what the browser's local storage would keep. */
const shelf = () => {
  let v = null;
  return { get: () => v, set: (x) => (v = x) };
};
const stored = (w, n) => ({ epoch: 'k3m9q2rt7a4x', message: { id: `m_${n}`, place: n, rev: n, at: new Date(T0).toISOString(), kind: 'text', author: { kind: 'person', id: 'u_amy' }, parts: w.parts, client_id: w.key } });
const tooMany = () => new ApiError(429, 'limit_reached', undefined, undefined, 3, undefined, undefined, 'chat_pace');

/** A queue whose home answers as `answer` says; it records every try. */
function queueWith(answer) {
  const tries = [];
  const sent = [];
  let n = 0;
  const queue = new q.Queue(shelf(), {
    send: async (w, waited) => {
      tries.push({ key: w.key, text: w.parts[0]?.text, waited, body: q.messageOf(w, waited) });
      const said = await answer(w, tries.length);
      if (said instanceof Error) throw said;
      return stored(w, ++n);
    },
    sent: (w, a) => sent.push([w.parts[0].text, a.message.id]),
  });
  return { queue, tries, sent };
}

test('a key is 128 random bits, and how long a message waited is said in whole seconds', () => {
  const a = q.newKey();
  assert.match(a, /^[0-9a-f]{32}$/);
  assert.notEqual(q.newKey(), a);
  assert.equal(q.waitedText(35 * 60_000 + 999), 'PT2100S');
  assert.equal(q.waitedText(-5000), 'PT0S', 'a clock that went back waited no time');
});

test('100 messages wait at most; against "too many" the first goes again with its key and nothing after it first', async () => {
  let refuse = 3;
  const { queue, tries, sent } = queueWith(() => (refuse-- > 0 ? tooMany() : undefined));
  for (let i = 0; i < q.QUEUE_MAX; i++) assert.equal(typeof queue.add('cv_trip', text(`m${i}`), T0 + i), 'object');
  assert.equal(queue.add('cv_trip', text('one too many'), T0), 'full');
  const first = queue.list()[0].key;
  // Three tries meet "too many": each time only the first was tried, and the core's wait is answered.
  for (let i = 0; i < 3; i++) assert.deepEqual(await queue.flush(() => T0 + 60_000), { after: 3000 });
  assert.deepEqual(
    tries.map((x) => x.key),
    [first, first, first],
  );
  assert.equal(queue.list().length, 100);
  // The home takes them: all go, in the order written, each once.
  assert.equal(await queue.flush(() => T0 + 120_000), undefined);
  assert.equal(sent.length, 100);
  assert.deepEqual(
    sent.map((s) => s[0]),
    Array.from({ length: 100 }, (_, i) => `m${i}`),
  );
  assert.equal(new Set(tries.slice(3).map((x) => x.key)).size, 100);
  assert.equal(tries[3].key, first);
  // Each carries how long it waited, by the device's clock.
  assert.equal(tries[3].waited, 'PT120S');
  assert.deepEqual(tries[3].body, { client_id: first, parts: text('m0'), waited: 'PT120S' });
  assert.equal(queue.list().length, 0);
});

test('no answer and a fault of the hub are not refusals: the same key goes again', async () => {
  const faults = [new ApiError(0, 'network'), new ApiError(502, 'internal'), undefined];
  const { queue, tries } = queueWith(() => faults.shift());
  queue.add('cv_trip', text('on my way'), T0);
  queue.add('cv_trip', text('ten minutes'), T0 + 1000);
  assert.deepEqual(await queue.flush(() => T0 + 5000), { after: null }, 'no answer: when the home answers again');
  assert.deepEqual(await queue.flush(() => T0 + 6000), { after: null });
  assert.equal(await queue.flush(() => T0 + 7000), undefined);
  assert.deepEqual(
    tries.map((x) => x.text),
    ['on my way', 'on my way', 'on my way', 'ten minutes'],
  );
  assert.equal(tries[0].key, tries[2].key);
});

test('a sign-in that ended, the person\'s hours and the home network only are no refusals: the messages wait, held until the connection opens again', async () => {
  const held = [new ApiError(401, 'unauthorized'), new ApiError(403, 'outside_hours'), new ApiError(403, 'home_network_only'), undefined];
  const { queue, tries } = queueWith(() => held.shift());
  queue.add('cv_trip', text('on my way'), T0);
  queue.add('cv_trip', text('ten minutes'), T0 + 1000);
  for (const at of [5000, 6000, 7000]) {
    assert.deepEqual(await queue.flush(() => T0 + at), { after: null, held: true });
    assert.deepEqual(
      queue.list().map((w) => [w.parts[0].text, w.state]),
      [
        ['on my way', 'waiting'],
        ['ten minutes', 'waiting'],
      ],
      'nothing is "not sent", nothing after the first was tried',
    );
  }
  assert.equal(await queue.flush(() => T0 + 8000), undefined);
  assert.deepEqual(
    tries.map((x) => x.text),
    ['on my way', 'on my way', 'on my way', 'on my way', 'ten minutes'],
  );
  assert.equal(new Set(tries.slice(0, 4).map((x) => x.key)).size, 1, 'the same key each time');
  // Another refusal is one.
  const { queue: other } = queueWith(() => new ApiError(403, 'forbidden'));
  other.add('cv_trip', text('x'), T0);
  await other.flush(() => T0);
  assert.equal(other.list()[0].why, 'forbidden');
});

test('a refused message in the middle stays "not sent", the rest go on, and it can go again or be discarded', async () => {
  const { queue, tries, sent } = queueWith((w) => (w.parts[0].text === 'two' && tries.length === 2 ? new ApiError(400, 'invalid', '/parts') : undefined));
  queue.add('cv_trip', text('one'), T0);
  const two = queue.add('cv_trip', text('two'), T0 + 1);
  queue.add('cv_trip', text('three'), T0 + 2);
  assert.equal(await queue.flush(() => T0 + 10), undefined);
  assert.deepEqual(
    sent.map((s) => s[0]),
    ['one', 'three'],
  );
  assert.deepEqual(queue.list(), [{ ...two, state: 'not_sent', why: 'invalid', late: true }], 'it does not leave unseen');
  // Sent again: it goes, with its key.
  queue.again(two.key, T0 + 100);
  assert.equal(await queue.flush(() => T0 + 110), undefined);
  assert.equal(tries.at(-1).key, two.key);
  assert.deepEqual(queue.list(), []);
  // Or discarded, when the person chooses.
  const { queue: other } = queueWith(() => new ApiError(409, 'chat_off'));
  const x = other.add('cv_trip', text('off'), T0);
  await other.flush(() => T0);
  assert.equal(other.list()[0].why, 'chat_off');
  other.discard(x.key);
  assert.deepEqual(other.list(), []);
});

test('a reply to a waiting message names it by its key, and by its id once it is stored', async () => {
  const { queue, tries } = queueWith(() => undefined);
  const first = queue.add('cv_trip', text('who takes the dog?'), T0);
  queue.add('cv_trip', text('I do'), T0 + 1, { key: first.key });
  assert.equal(queue.list()[1].reply_to_key, first.key);
  await queue.flush(() => T0 + 10);
  // Both went at once: neither says how long it waited.
  assert.deepEqual(tries[1].body, { client_id: tries[1].key, parts: text('I do'), reply_to: 'm_1' });
});

test('only a message that waited on the device says how long it waited; one sent at once says nothing, and the hub shows its time alone', async () => {
  // Sent at once.
  const { queue, tries } = queueWith(() => undefined);
  queue.add('cv_trip', text('at once'), T0);
  assert.equal(await queue.flush(() => T0 + 300), undefined);
  assert.deepEqual(tries[0].body, { client_id: tries[0].key, parts: text('at once') });
  // Written while the home could not be reached: it waited, however soon it goes.
  queue.add('cv_trip', text('written away'), T0 + 1000, { away: true });
  assert.equal(queue.list()[0].late, true);
  await queue.flush(() => T0 + 1000);
  assert.equal(tries[1].waited, 'PT0S');
  // Not sent at its first try: that try went at once, and the next says how long it waited, also within the second.
  const faults = [new ApiError(0, 'network')];
  const lost = queueWith(() => faults.shift());
  lost.queue.add('cv_trip', text('lost'), T0);
  assert.deepEqual(await lost.queue.flush(() => T0 + 100), { after: null });
  assert.equal(lost.tries[0].waited, undefined, 'its first try went at once');
  assert.equal(lost.queue.list()[0].late, true, 'kept as having waited, across a reload too');
  assert.equal(await lost.queue.flush(() => T0 + 400), undefined);
  assert.equal(lost.tries[1].waited, 'PT0S');
  // First tried a second or more after it was written: it waited behind another, or the page was closed meanwhile.
  const slow = queueWith(() => undefined);
  slow.queue.add('cv_trip', text('within the second'), T0);
  slow.queue.add('cv_trip', text('a second after'), T0);
  slow.queue.add('cv_trip', text('later still'), T0);
  let clock = T0 + q.AT_ONCE_MS - 1;
  assert.equal(await slow.queue.flush(() => clock++), undefined);
  assert.deepEqual(
    slow.tries.map((x) => [x.text, x.waited]),
    [
      ['within the second', undefined],
      ['a second after', 'PT1S'],
      ['later still', 'PT1S'],
    ],
  );
});

test('a waiting reply to a message that was refused is held as "not sent" too', async () => {
  const { queue, tries } = queueWith((w) => (w.parts[0].text === 'refused' ? new ApiError(403, 'forbidden') : undefined));
  const first = queue.add('cv_trip', text('refused'), T0);
  queue.add('cv_trip', text('reply to it'), T0 + 1, { key: first.key });
  queue.add('cv_trip', text('something else'), T0 + 2);
  await queue.flush(() => T0 + 10);
  assert.deepEqual(
    tries.map((x) => x.text),
    ['refused', 'something else'],
  );
  assert.deepEqual(
    queue.list().map((w) => [w.parts[0].text, w.state, w.why]),
    [
      ['refused', 'not_sent', 'forbidden'],
      ['reply to it', 'not_sent', 'reply'],
    ],
  );
});

test('a message waits 7 days at most: older, it is "not sent", never dropped unseen', async () => {
  const { queue, tries } = queueWith(() => undefined);
  queue.add('cv_trip', text('from last week'), T0);
  queue.add('cv_trip', text('from today'), T0 + 7 * DAY);
  await queue.flush(() => T0 + 7 * DAY + 1);
  assert.deepEqual(
    tries.map((x) => x.text),
    ['from today'],
  );
  assert.deepEqual(
    queue.list().map((w) => [w.state, w.why]),
    [['not_sent', 'old']],
  );
});

test('the hub refusing one as too old by its own clock (conflict) leaves it "not sent", and the next goes', async () => {
  const { queue, tries } = queueWith((w) => (w.parts[0].text === 'by a slow clock' ? new ApiError(409, 'conflict') : undefined));
  queue.add('cv_trip', text('by a slow clock'), T0);
  queue.add('cv_trip', text('next'), T0 + 1000);
  await queue.flush(() => T0 + 7 * DAY - 1000);
  assert.deepEqual(
    tries.map((x) => [x.text, x.waited]),
    [
      ['by a slow clock', 'PT604799S'],
      ['next', 'PT604798S'],
    ],
  );
  assert.deepEqual(
    queue.list().map((w) => [w.parts[0].text, w.state, w.why]),
    [['by a slow clock', 'not_sent', 'conflict']],
  );
});

test('what waits survives the page: a queue over the same storage has it, and being out drops a conversation’s', async () => {
  const s = shelf();
  const a = new q.Queue(s, { send: async () => new Promise(() => {}) });
  a.add('cv_trip', text('one'), T0);
  a.add('cv_home', text('two'), T0);
  const b = new q.Queue(s, { send: async () => new Promise(() => {}) });
  assert.deepEqual(
    b.list().map((w) => w.cv),
    ['cv_trip', 'cv_home'],
  );
  assert.equal(b.dropConversation('cv_trip'), 1);
  assert.deepEqual(
    a.list().map((w) => w.parts[0].text),
    ['two'],
  );
  // What does not read as waiting messages is left out, never sent.
  s.set(JSON.stringify([{ key: 'not a key', cv: 'cv_trip', parts: [], written: 0 }, 'junk']));
  assert.deepEqual(b.list(), []);
  s.set('{');
  assert.deepEqual(b.list(), []);
});

test('a message longer than one may be does not wait; storage that keeps nothing is said', () => {
  const { queue } = queueWith(() => undefined);
  assert.equal(queue.add('cv_trip', text('x'.repeat(q.TEXT_MAX + 1)), T0), 'long');
  // Characters, as the core counts them: an emoji of two UTF-16 units is one.
  assert.equal(typeof queue.add('cv_trip', text('🙂'.repeat(q.TEXT_MAX)), T0), 'object');
  assert.equal(queue.add('cv_trip', text('🙂'.repeat(q.TEXT_MAX + 1)), T0), 'long');
  const broken = new q.Queue(
    {
      get: () => null,
      set: () => {
        throw new Error('quota');
      },
    },
    { send: async () => undefined },
  );
  assert.equal(broken.add('cv_trip', text('hello'), T0), 'storage');
});

test('the unsent text is kept for each conversation, and at most for 200', () => {
  const d = new q.Drafts(shelf());
  d.set('cv_trip', 'half a thought');
  assert.equal(d.get('cv_trip'), 'half a thought');
  assert.equal(d.delete('cv_trip'), true);
  assert.equal(d.get('cv_trip'), '');
  for (let i = 0; i <= q.DRAFTS_MAX; i++) d.set(`cv_${i}`, `t${i}`);
  assert.equal(d.get('cv_0'), '', 'the oldest went');
  assert.equal(d.get(`cv_${q.DRAFTS_MAX}`), `t${q.DRAFTS_MAX}`);
});

test('a message refused with not_member is being out: what waited in that conversation goes, the rest go on, and the page is told', async () => {
  const tries = [];
  const outs = [];
  const queue = new q.Queue(shelf(), {
    send: async (w) => {
      tries.push(w.parts[0].text);
      if (w.cv === 'cv_ski') throw new ApiError(404, 'not_member');
      return stored(w, tries.length);
    },
    out: (w) => outs.push(w.cv),
  });
  queue.add('cv_ski', text('a'), T0);
  queue.add('cv_trip', text('b'), T0 + 1);
  queue.add('cv_ski', text('c'), T0 + 2);
  assert.equal(await queue.flush(() => T0 + 10), undefined);
  assert.deepEqual(tries, ['a', 'b']);
  assert.deepEqual(outs, ['cv_ski']);
  assert.deepEqual(queue.list(), [], 'nothing stays as an unseen "not sent"');
});

test('a reply held because the message it answers was not sent waits again once that message is discarded, and goes as a message of its own', async () => {
  const { queue, tries } = queueWith((w) => (w.parts[0].text === 'refused' ? new ApiError(403, 'forbidden') : undefined));
  const first = queue.add('cv_trip', text('refused'), T0);
  const reply = queue.add('cv_trip', text('reply to it'), T0 + 1, { key: first.key });
  await queue.flush(() => T0 + 10);
  assert.deepEqual(queue.list().map((w) => w.why), ['forbidden', 'reply']);
  queue.discard(first.key);
  // Its reason no longer holds: it waits, without the message it answered.
  assert.deepEqual(
    queue.list().map((w) => [w.parts[0].text, w.state, w.why, w.reply_to_key]),
    [['reply to it', 'waiting', undefined, undefined]],
  );
  assert.equal(await queue.flush(() => T0 + 30), undefined);
  assert.deepEqual(tries.at(-1).body, { client_id: reply.key, parts: text('reply to it'), waited: 'PT0S' });
  assert.deepEqual(queue.list(), []);
});

test("a reply kept after a reset, to a message the restored file lacks, goes at once without it, with the same key", async () => {
  const lost = 'ab'.repeat(16);
  const { queue, tries } = queueWith((w) => (w.reply_to ? new ApiError(422, 'invalid', '/reply_to') : undefined));
  queue.keepUnsent('cv_trip', [{ key: lost, parts: text('yes, at 7'), written: T0, reply_to: 'm_41' }]);
  queue.again(lost, T0 + 10);
  assert.equal(await queue.flush(() => T0 + 20), undefined);
  assert.deepEqual(
    tries.map((x) => [x.key, x.body.reply_to]),
    [
      [lost, 'm_41'],
      [lost, undefined],
    ],
  );
  assert.deepEqual(queue.list(), []);
});
