import { Part } from './module.js';
import { type Bytes, Request, asBytes } from './wire.js';

export { PdfcError, type PdfcErrorCode } from './errors.js';
export { type PartName, type WasmSource, useWasm } from './module.js';
export type { Bytes } from './wire.js';

const part = new Part('compress', () => new URL('./compress.wasm', import.meta.url));

/** JPEG quality when none is given. */
const QUALITY_DEFAULT = 80;

export interface CompressOptions {
  /**
   * What to do with photos. By default they stay as they are. Otherwise they
   * are saved as JPEG of a `quality` from 1 to 100 (default 80), scaled down
   * to `dpi` dots per inch where they are shown, or to `maxEdge` pixels on
   * their longer side.
   */
  images?: { dpi: number; quality?: number } | { maxEdge: number; quality?: number };
  /**
   * Cut embedded fonts down to the letters that the pages use, and store
   * equal ones once. Default: `true`.
   */
  fonts?: boolean;
}

/** Makes a PDF smaller. One that can't be made smaller comes back as it is. */
export async function compress(
  pdf: Bytes,
  options: CompressOptions = {},
): Promise<Uint8Array<ArrayBuffer>> {
  const { images, fonts = true } = options;
  const request = new Request();
  if (!images) request.u8(0).u32(0).u8(0);
  else {
    if ('dpi' in images) request.u8(2).u32(images.dpi, 'dpi');
    else request.u8(1).u32(images.maxEdge, 'maxEdge');
    request.u8(Math.min(Math.max(Math.round(images.quality ?? QUALITY_DEFAULT), 0), 255));
  }
  return part.call('pdfc_compress', request.flag(fonts).raw(asBytes(pdf)));
}
