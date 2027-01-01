import { PdfcError } from './errors.js';
import { Part } from './module.js';
import { type Bytes, Request, asBytes } from './wire.js';

export { PdfcError, type PdfcErrorCode } from './errors.js';
export { type PartName, type WasmSource, useWasm } from './module.js';
export type { Bytes } from './wire.js';

const part = new Part('sign', () => new URL('./sign.wasm', import.meta.url));

/** How a key signs. RSA-PSS uses a salt as long as the hash. */
export type SignatureAlgorithm =
  | { name: 'RSASSA-PKCS1-v1_5' | 'RSA-PSS' | 'ECDSA'; hash: 'SHA-256' | 'SHA-384' | 'SHA-512' }
  | { name: 'Ed25519' };

/** The part of a `CryptoKey` that is looked at. */
export interface SigningKey {
  readonly type: string;
  readonly algorithm: { readonly name: string };
}

/**
 * Signs bytes somewhere else: in a token, a key service or `node:crypto`.
 * It gets the bytes, not their hash. An ECDSA signature is expected in DER
 * form, which is what nearly all of them give.
 */
export type Signer = (bytes: Uint8Array<ArrayBuffer>) => Bytes | PromiseLike<Bytes>;

/** A signature that can be seen on a page. */
export interface VisibleSignature {
  /** The page, counted from 1. */
  page: number;
  /** Left, bottom, right and top in points, from the lower left corner. */
  box: readonly [left: number, bottom: number, right: number, top: number];
  /**
   * What is written there. Default: who signed, when, why and where. It is
   * set in Helvetica, which has Western European letters only.
   */
  lines?: readonly string[];
}

interface SignOptionsBase {
  /** The signer's certificate: DER bytes, or PEM text. */
  certificate: Bytes | string;
  /** The certificates that lead from it to one that is trusted. */
  chain?: readonly (Bytes | string)[];
  /** The signer's name as the signature states it. */
  name?: string;
  reason?: string;
  location?: string;
  contactInfo?: string;
  /** The time the signature claims. Default: now. */
  time?: Date;
  /**
   * The signature field. An empty one of this name is signed, and otherwise
   * a new one is made. Default: `Signature1`.
   */
  field?: string;
  /** Shows the signature on a page. Without it, only viewers list it. */
  visible?: VisibleSignature;
}

/** A key of the Web Crypto API, or a function that signs. */
export type SignOptions = SignOptionsBase &
  ({ key: SigningKey } | { signer: Signer; algorithm: SignatureAlgorithm });

const NAMES = ['RSASSA-PKCS1-v1_5', 'RSA-PSS', 'ECDSA'];
const HASHES = ['SHA-256', 'SHA-384', 'SHA-512'];
const CURVE_HASHES: Record<string, string> = {
  'P-256': 'SHA-256',
  'P-384': 'SHA-384',
  'P-521': 'SHA-512',
};

/** The number of a scheme: see `sign.rs`. */
function schemeOf(name: string, hash: string): number {
  if (name === 'Ed25519') return 10;
  const [family, step] = [NAMES.indexOf(name), HASHES.indexOf(hash)];
  if (family < 0 || step < 0) {
    throw new PdfcError('unsupported', `keys that sign with ${name} and ${hash}`);
  }
  return family * 3 + step + 1;
}

/**
 * Signs a PDF (PAdES baseline B-B). The key stays where it is: this package
 * only hands out the bytes to sign. Earlier signatures keep holding, as the
 * signature is added at the end of the file. No timestamp is asked for.
 */
export async function sign(pdf: Bytes, options: SignOptions): Promise<Uint8Array<ArrayBuffer>> {
  const { scheme, signer } = signerOf(options);
  const request = new Request()
    .u8(scheme)
    .bytes(certificateOf(options.certificate))
    .u32(options.chain?.length ?? 0);
  options.chain?.forEach((certificate) => request.bytes(certificateOf(certificate)));
  request
    .text(options.field ?? 'Signature1', 'field')
    .text(options.name ?? '', 'name')
    .text(options.reason ?? '', 'reason')
    .text(options.location ?? '', 'location')
    .text(options.contactInfo ?? '', 'contactInfo')
    .f64(Math.floor((options.time ?? new Date()).getTime() / 1000), 'time')
    .flag(options.visible !== undefined);
  if (options.visible) {
    const { page, box, lines = [] } = options.visible;
    request.u32(page, 'the page');
    const [left, bottom, right, top] = box;
    [left, bottom, right, top].forEach((side) => request.f64(side, 'each side of the box'));
    request.u32(lines.length);
    lines.forEach((line) => request.text(line, 'each line'));
  }
  request.raw(asBytes(pdf).slice());
  const toSign = await part.call('pdfc_sign_prepare', request);
  const signature = asBytes(await signer(toSign.slice()), 'the signature');
  const finish = new Request().bytes(signature).bytes(toSign);
  request.parts.forEach((bytes) => finish.raw(bytes));
  return part.call('pdfc_sign_finish', finish);
}

function signerOf(options: SignOptions): { scheme: number; signer: Signer } {
  if ('signer' in options) {
    const { algorithm } = options;
    const hash = algorithm.name === 'Ed25519' ? '' : algorithm.hash;
    return { scheme: schemeOf(algorithm.name, hash), signer: options.signer };
  }
  const key = options.key as CryptoKey;
  const about = key.algorithm as { name: string; hash?: { name: string }; namedCurve?: string };
  const hash = about.hash?.name ?? CURVE_HASHES[about.namedCurve ?? ''] ?? '';
  const scheme = schemeOf(about.name, hash);
  const saltLength = Number(hash.slice(4)) / 8;
  return {
    scheme,
    signer: async (bytes) => {
      const how = { name: about.name, hash, saltLength };
      const signature = new Uint8Array(await crypto.subtle.sign(how, key, bytes));
      return about.name === 'ECDSA' ? derOf(signature) : signature;
    },
  };
}

/** An ECDSA signature of the Web Crypto API, two numbers, in DER form. */
function derOf(signature: Uint8Array): Uint8Array {
  const half = signature.length / 2;
  const element = (tag: number, content: number[]): number[] => {
    const { length } = content;
    return [tag, ...(length < 128 ? [length] : [0x81, length]), ...content];
  };
  const number = (bytes: Uint8Array): number[] => {
    const from = bytes.findIndex((byte) => byte !== 0);
    const digits = [...bytes.subarray(from < 0 ? -1 : from)];
    // A first bit of 1 would make it negative.
    return element(0x02, (digits[0] ?? 0) >= 128 ? [0, ...digits] : digits);
  };
  const numbers = [signature.subarray(0, half), signature.subarray(half)].flatMap(number);
  return Uint8Array.from(element(0x30, numbers));
}

function certificateOf(certificate: Bytes | string): Uint8Array {
  if (typeof certificate !== 'string') return asBytes(certificate, 'a certificate');
  const pem = /-----BEGIN CERTIFICATE-----([^-]+)-----END CERTIFICATE-----/.exec(certificate);
  if (!pem?.[1]) throw new PdfcError('invalid', 'the certificate is no PEM text');
  return Uint8Array.from(atob(pem[1].replace(/\s/g, '')), (letter) => letter.charCodeAt(0));
}
