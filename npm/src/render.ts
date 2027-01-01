import { PdfcError } from './errors.js';
import { type Instance, Part } from './module.js';
import { Answer, type Bytes, Request, asBytes } from './wire.js';

export { PdfcError, type PdfcErrorCode } from './errors.js';
export { type PartName, type WasmSource, useWasm } from './module.js';
export type { Bytes } from './wire.js';

const part = new Part('render', () => new URL('./render.wasm', import.meta.url));

export interface RenderOptions {
  /** Pixels per point. Default 1, which is 72 dots per inch. */
  scale?: number;
  /** Draw comments, stamps and form fields too. Default: `true`. */
  annotations?: boolean;
}

/** A picture of a page. `new ImageData(data, width)` puts it on a canvas. */
export interface RenderedPage {
  width: number;
  height: number;
  /** Red, green, blue and alpha of each pixel, from the top left. */
  data: Uint8ClampedArray<ArrayBuffer>;
}

/** An open PDF that draws its pages. Close it to give its memory back. */
export class Viewer {
  #instance: Instance | undefined;
  readonly pageCount: number;

  /** @internal Use `openViewer`. */
  constructor(instance: Instance, pageCount: number) {
    this.#instance = instance;
    this.pageCount = pageCount;
  }

  /** Draws a page, counted from 1, as pixels. */
  async render(page: number, options: RenderOptions = {}): Promise<RenderedPage> {
    const answer = this.#draw(page, options, false);
    const width = answer.u32();
    const height = answer.u32();
    const pixels = answer.rest();
    const data = new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length);
    return { width, height, data };
  }

  /** Draws a page, counted from 1, as a PNG file. */
  async renderPng(page: number, options: RenderOptions = {}): Promise<Uint8Array<ArrayBuffer>> {
    const answer = this.#draw(page, options, true);
    answer.u32();
    answer.u32();
    return answer.rest().slice();
  }

  /** Gives the memory back. The viewer can't draw any more then. */
  close(): void {
    this.#instance = undefined;
  }

  #draw(page: number, options: RenderOptions, png: boolean): Answer {
    if (!this.#instance) throw new PdfcError('invalid', 'the viewer is closed');
    const request = new Request()
      .u32(page, 'the page')
      .f64(options.scale ?? 1, 'the scale')
      .flag(options.annotations === false)
      .flag(png);
    try {
      return new Answer(this.#instance.call('pdfc_view_draw', request));
    } finally {
      if (this.#instance.broken) this.close();
    }
  }
}

/** Opens a PDF to draw several of its pages. */
export async function openViewer(pdf: Bytes): Promise<Viewer> {
  const request = new Request().raw(asBytes(pdf));
  const instance = await part.instance();
  return new Viewer(instance, new Answer(instance.call('pdfc_view_open', request)).u32());
}

/** Draws one page, counted from 1, as pixels. */
export async function renderPage(
  pdf: Bytes,
  page: number,
  options: RenderOptions = {},
): Promise<RenderedPage> {
  const viewer = await openViewer(pdf);
  return viewer.render(page, options);
}

/** Draws one page, counted from 1, as a PNG file. */
export async function renderPagePng(
  pdf: Bytes,
  page: number,
  options: RenderOptions = {},
): Promise<Uint8Array<ArrayBuffer>> {
  const viewer = await openViewer(pdf);
  return viewer.renderPng(page, options);
}
