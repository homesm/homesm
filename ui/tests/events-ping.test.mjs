// The event connection's own ping (api/events.ts): every 110 s, under the
// core's 120 s of silence before it pings a connection and Remote Link's
// 300 s before it closes a visitor's; a pong within 10 s keeps the
// connection, none closes it.
import assert from 'node:assert/strict';
import { after, before, mock, test } from 'node:test';
import { done, load, sockets } from './harness.mjs';

let events;
before(async () => {
  events = await load('/src/api/events.ts');
});
after(done);

test('the page pings every 110 s, under the core’s 120 s, and a ping not answered within 10 s closes the connection', () => {
  assert.equal(events.PING_EVERY, 110_000);
  assert.ok(events.PING_EVERY < 120_000, 'the core never pings a page');
  mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const states = [];
  const c = new events.EventConnection({ open() {}, message() {}, state: (s) => states.push(s), failed() {} }, () => '');
  try {
    c.start();
    const s = sockets.at(-1);
    s.open();
    const pings = () => s.got.filter((m) => m.op === 'ping').length;
    mock.timers.tick(109_999);
    assert.equal(pings(), 0, 'nothing before 110 s');
    mock.timers.tick(1);
    assert.equal(pings(), 1, 'a ping at 110 s');
    // Answered: the connection stays, and the next ping is 110 s later.
    s.say({ type: 'pong' });
    mock.timers.tick(109_999);
    assert.equal(pings(), 1);
    assert.equal(s.readyState, 1);
    mock.timers.tick(1);
    assert.equal(pings(), 2, 'the next at 220 s');
    // Not answered within 10 s: closed, and opened again.
    mock.timers.tick(10_000);
    assert.equal(s.readyState, 3);
    assert.equal(states.at(-1), 'closed');
  } finally {
    c.stop();
    mock.timers.reset();
  }
});
