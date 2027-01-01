import { PdfcError } from './errors.js';

/** A PDF: its bytes. A Node.js `Buffer` is a `Uint8Array`. */
export type Bytes = Uint8Array | ArrayBuffer;

/**
 * Pages, counted from 1: their numbers, or a range such as `'1-3,5,end'`,
 * `'odd'` or `'reverse'`.
 */
export type Pages = string | readonly number[];

const U32_MAX = 0xffff_ffff;
const utf8 = new TextEncoder();

/** @internal */
export function asBytes(value: Bytes, what = 'the PDF'): Uint8Array {
  if (value instanceof Uint8Array) return value;
  // Also an ArrayBuffer of another frame or worker.
  if (Object.prototype.toString.call(value) === '[object ArrayBuffer]') {
    return new Uint8Array(value);
  }
  throw new PdfcError('invalid', `${what} must be a Uint8Array or an ArrayBuffer`);
}

/**
 * @internal The fields of a request, one after the other. The parts are only put
 * together inside of the module's memory, so a PDF is copied once.
 */
export class Request {
  readonly parts: Uint8Array[] = [];
  length = 0;

  raw(bytes: Uint8Array): this {
    this.parts.push(bytes);
    this.length += bytes.length;
    return this;
  }

  u8(value: number): this {
    return this.raw(Uint8Array.of(value));
  }

  flag(value: boolean | undefined): this {
    return this.u8(value ? 1 : 0);
  }

  u32(value: number, what = 'a number'): this {
    if (!Number.isInteger(value) || value < 0 || value > U32_MAX) {
      throw new PdfcError('invalid', `${what} must be a whole number of 0 or more`);
    }
    return this.#number(4, (view) => view.setUint32(0, value, true));
  }

  i32(value: number, what = 'a number'): this {
    if (!Number.isInteger(value) || (value | 0) !== value) {
      throw new PdfcError('invalid', `${what} must be a whole number`);
    }
    return this.#number(4, (view) => view.setInt32(0, value, true));
  }

  f64(value: number, what = 'a number'): this {
    if (typeof value !== 'number' || !Number.isFinite(value)) {
      throw new PdfcError('invalid', `${what} must be a number`);
    }
    return this.#number(8, (view) => view.setFloat64(0, value, true));
  }

  bytes(value: Uint8Array): this {
    return this.u32(value.length).raw(value);
  }

  text(value: string, what = 'a text'): this {
    if (typeof value !== 'string') throw new PdfcError('invalid', `${what} must be a string`);
    return this.bytes(utf8.encode(value));
  }

  /** Pages as a range; nothing at all stands for every page. */
  pages(value: Pages | undefined): this {
    if (value === undefined) return this.text('');
    const range = typeof value === 'string' ? value : rangeOf(value);
    if (range.trim() === '') throw new PdfcError('invalid', 'no pages are chosen');
    return this.text(range, 'pages');
  }

  #number(length: number, set: (view: DataView) => void): this {
    const bytes = new Uint8Array(length);
    set(new DataView(bytes.buffer));
    return this.raw(bytes);
  }
}

/** Writes page numbers as a range: `[1, 2, 3, 7]` as `1-3,7`. */
function rangeOf(pages: readonly number[]): string {
  const runs: [number, number][] = [];
  for (const page of pages) {
    if (!Number.isInteger(page) || page < 1) {
      throw new PdfcError('invalid', `there is no page ${String(page)}: pages are counted from 1`);
    }
    const run = runs.at(-1);
    if (run && run[1] + 1 === page) run[1] = page;
    else runs.push([page, page]);
  }
  return runs.map(([from, to]) => (from === to ? `${from}` : `${from}-${to}`)).join(',');
}

/** @internal Reads the fields of an answer. */
export class Answer {
  #bytes: Uint8Array<ArrayBuffer>;
  #view: DataView;
  #at = 0;

  constructor(bytes: Uint8Array<ArrayBuffer>) {
    this.#bytes = bytes;
    this.#view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }

  u8(): number {
    return this.#view.getUint8(this.#step(1));
  }

  u32(): number {
    return this.#view.getUint32(this.#step(4), true);
  }

  f64(): number {
    return this.#view.getFloat64(this.#step(8), true);
  }

  /** A copy, so that keeping a small part doesn't keep the whole answer. */
  bytes(): Uint8Array<ArrayBuffer> {
    const length = this.u32();
    const from = this.#step(length);
    return this.#bytes.slice(from, from + length);
  }

  text(): string {
    return new TextDecoder().decode(this.bytes());
  }

  list<T>(entry: () => T): T[] {
    return Array.from({ length: this.u32() }, entry);
  }

  rest(): Uint8Array<ArrayBuffer> {
    return this.#bytes.subarray(this.#at);
  }

  #step(length: number): number {
    const from = this.#at;
    this.#at += length;
    return from;
  }
}
