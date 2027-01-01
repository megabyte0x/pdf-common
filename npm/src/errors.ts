/** Why a job failed. */
export type PdfcErrorCode =
  /** The PDF can't be read, or the request makes no sense. */
  | 'invalid'
  /** The PDF, or what is asked, is deliberately not supported. */
  | 'unsupported'
  /** The PDF is encrypted (see `decrypt`), or the password is wrong. */
  | 'password'
  /** A limit was reached that protects against hostile files. */
  | 'limit'
  /** The job ran out of memory or stack. The next one starts afresh. */
  | 'crashed'
  /** The WebAssembly file could not be loaded (see `useWasm`). */
  | 'load';

/** What every function of this package throws. */
export class PdfcError extends Error {
  override readonly name = 'PdfcError';
  readonly code: PdfcErrorCode;

  constructor(code: PdfcErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.code = code;
  }
}

/** @internal The codes by the status numbers of the module. */
export const STATUS_CODES: readonly (PdfcErrorCode | undefined)[] = [
  undefined,
  'invalid',
  'unsupported',
  'password',
  'limit',
];
