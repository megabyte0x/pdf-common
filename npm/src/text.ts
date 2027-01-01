import { Part } from './module.js';
import { Answer, type Bytes, type Pages, Request, asBytes } from './wire.js';

export { PdfcError, type PdfcErrorCode } from './errors.js';
export { type PartName, type WasmSource, useWasm } from './module.js';
export type { Bytes, Pages } from './wire.js';

const part = new Part('text', () => new URL('./text.wasm', import.meta.url));

export interface TextOptions {
  /** The pages to read. Default: all. */
  pages?: Pages;
}

export interface PageText {
  /** The page, counted from 1. */
  page: number;
  text: string;
  /** Why the page could not be read, in which case `text` is empty. */
  error: string | null;
}

/**
 * Reads the text of each page. Scanned pages have none. A letter that the
 * PDF doesn't say the meaning of becomes U+FFFD (�).
 */
export async function extractText(pdf: Bytes, options: TextOptions = {}): Promise<PageText[]> {
  const request = new Request().pages(options.pages).raw(asBytes(pdf));
  const answer = new Answer(await part.call('pdfc_text', request));
  return answer.list(() => ({
    page: answer.u32(),
    text: answer.text(),
    error: answer.text() || null,
  }));
}
