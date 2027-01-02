// A stand-in for a browser's layout, for the parts that measure themselves
// (ResizeObserver, getBoundingClientRect): a row is as wide as the test says,
// everything else as wide as its words.
import { settle } from './harness.mjs';

/** 8 px a letter and 40 px around the words, of what shows and of what is out of sight. */
const words = (n) => 40 + 8 * n.textContent.trim().length;

/** Makes the page measurable: `room` is how wide the rows are (`rows`: their classes), `resize` changes it and tells who listens. */
export function layout(rows = ['fit']) {
  const heard = new Set();
  const page = {
    room: 1000,
    async resize(to) {
      page.room = to;
      for (const f of [...heard]) f();
      await settle();
    },
  };
  globalThis.ResizeObserver = class {
    constructor(f) {
      this.f = f;
      heard.add(f);
    }
    observe() {}
    disconnect() {
      heard.delete(this.f);
    }
  };
  const proto = Object.getPrototypeOf(document.body);
  proto.getBoundingClientRect = function () {
    const width = rows.some((c) => this.is(c)) ? page.room : words(this);
    return { left: 0, right: width, top: 0, bottom: 0, width, height: 44 };
  };
  return page;
}
