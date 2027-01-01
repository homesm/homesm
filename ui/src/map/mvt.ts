// Mapbox Vector Tiles (the format OpenFreeMap and OpenStreetMap serve), read
// without a library: a tile is a protobuf of layers, each of features with
// tags and a geometry of commands (docs/maps.md, "In the browser").

export type Value = string | number | boolean;

export interface Feature {
  /** 1 point, 2 line, 3 polygon. */
  type: number;
  props: Record<string, Value>;
  /** Point lists in the layer's extent: a polygon's rings, a line's parts, points. */
  geom: number[][];
}

export interface Layer {
  name: string;
  extent: number;
  features: Feature[];
}

/** A reader of protobuf's wire format over one buffer. */
class Pbf {
  pos = 0;
  private view: DataView;
  constructor(
    private buf: Uint8Array,
    public end = buf.length,
  ) {
    this.view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  }

  float32(): number {
    const v = this.view.getFloat32(this.pos, true);
    this.pos += 4;
    return v;
  }

  float64(): number {
    const v = this.view.getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }

  varint(): number {
    let v = 0;
    let shift = 0;
    for (;;) {
      if (this.pos >= this.end) throw new Error('vector tile cut short');
      const b = this.buf[this.pos++]!;
      // Past 28 bits multiply, as JavaScript's bit operators stop at 32.
      v += shift < 28 ? (b & 0x7f) << shift : (b & 0x7f) * 2 ** shift;
      if (b < 0x80) return v;
      shift += 7;
      if (shift > 63) throw new Error('vector tile varint too long');
    }
  }

  /** A field's key: [field number, wire type]. */
  key(): [number, number] {
    const k = this.varint();
    return [Math.floor(k / 8), k & 7];
  }

  bytes(): Uint8Array {
    const n = this.varint();
    const start = this.pos;
    this.pos += n;
    if (this.pos > this.end) throw new Error('vector tile cut short');
    return this.buf.subarray(start, this.pos);
  }

  string(): string {
    return new TextDecoder().decode(this.bytes());
  }

  skip(wire: number) {
    if (wire === 0) this.varint();
    else if (wire === 1) this.pos += 8;
    else if (wire === 2) this.pos += this.varint();
    else if (wire === 5) this.pos += 4;
    else throw new Error(`vector tile wire type ${wire}`);
  }

  packed(): number[] {
    const end = this.varint() + this.pos;
    const out: number[] = [];
    while (this.pos < end) out.push(this.varint());
    return out;
  }
}

const zigzag = (n: number) => (n % 2 === 1 ? -(n + 1) / 2 : n / 2);

function value(p: Pbf): Value | undefined {
  const end = p.varint() + p.pos;
  let v: Value | undefined;
  while (p.pos < end) {
    const [f, w] = p.key();
    if (f === 1 && w === 2) v = p.string();
    else if (f === 2 && w === 5) v = p.float32();
    else if (f === 3 && w === 1) v = p.float64();
    else if ((f === 4 || f === 5) && w === 0) v = p.varint();
    else if (f === 6 && w === 0) v = zigzag(p.varint());
    else if (f === 7 && w === 0) v = p.varint() !== 0;
    else p.skip(w);
  }
  return v;
}

/** Turns a feature's commands into point lists (x, y pairs flattened). */
function geometry(cmds: number[]): number[][] {
  const out: number[][] = [];
  let cur: number[] | null = null;
  let x = 0;
  let y = 0;
  let i = 0;
  while (i < cmds.length) {
    const c = cmds[i++]!;
    const id = c & 7;
    const count = c >> 3;
    if (id === 1 || id === 2) {
      for (let k = 0; k < count && i + 1 < cmds.length; k++) {
        x += zigzag(cmds[i++] ?? 0);
        y += zigzag(cmds[i++] ?? 0);
        if (id === 1) {
          cur = [];
          out.push(cur);
        }
        cur?.push(x, y);
      }
    } else if (id === 7) {
      if (cur && cur.length >= 2) cur.push(cur[0]!, cur[1]!);
    } else {
      break;
    }
  }
  return out;
}

function layer(p: Pbf): Layer {
  const end = p.varint() + p.pos;
  let name = '';
  let extent = 4096;
  const keys: string[] = [];
  const values: (Value | undefined)[] = [];
  const raw: { type: number; tags: number[]; geom: number[] }[] = [];
  while (p.pos < end) {
    const [f, w] = p.key();
    if (f === 1 && w === 2) name = p.string();
    else if (f === 5 && w === 0) extent = p.varint();
    else if (f === 3 && w === 2) keys.push(p.string());
    else if (f === 4 && w === 2) values.push(value(p));
    else if (f === 2 && w === 2) {
      const fend = p.varint() + p.pos;
      const feat = { type: 0, tags: [] as number[], geom: [] as number[] };
      while (p.pos < fend) {
        const [ff, fw] = p.key();
        if (ff === 2 && fw === 2) feat.tags = p.packed();
        else if (ff === 3 && fw === 0) feat.type = p.varint();
        else if (ff === 4 && fw === 2) feat.geom = p.packed();
        else p.skip(fw);
      }
      raw.push(feat);
    } else p.skip(w);
  }
  const features = raw.map((r) => {
    const props: Record<string, Value> = {};
    for (let i = 0; i + 1 < r.tags.length; i += 2) {
      const k = keys[r.tags[i]!];
      const v = values[r.tags[i + 1]!];
      if (k !== undefined && v !== undefined) props[k] = v;
    }
    return { type: r.type, props, geom: geometry(r.geom) };
  });
  return { name, extent, features };
}

/** Reads a whole tile; an empty buffer is a tile with nothing on it. */
export function readTile(buf: ArrayBuffer): Map<string, Layer> {
  const p = new Pbf(new Uint8Array(buf));
  const out = new Map<string, Layer>();
  while (p.pos < p.end) {
    const [f, w] = p.key();
    if (f === 3 && w === 2) {
      const l = layer(p);
      out.set(l.name, l);
    } else p.skip(w);
  }
  return out;
}
