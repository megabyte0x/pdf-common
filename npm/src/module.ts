import { PdfcError, STATUS_CODES } from './errors.js';
import type { Request } from './wire.js';

/** The groups of functions. Each has a WebAssembly file of its own. */
export type PartName = 'pages' | 'text' | 'compress' | 'render' | 'sign';

/**
 * Where a WebAssembly file comes from, or what is in it: a URL, its bytes, a
 * `Response` or a compiled `WebAssembly.Module`. The last is called `object`
 * here, as the types of Node.js don't know its name.
 */
export type WasmSource = WasmSourceNow | PromiseLike<WasmSourceNow>;
type WasmSourceNow = string | URL | ArrayBuffer | Uint8Array | Response | object;

/** More memory than this is given back after a job. */
const KEPT_BYTES_MAX = 64 * 1024 * 1024;
/** The bytes of the result: a pointer and a length. */
const DESCRIPTOR_BYTES = 8;

const sources = new Map<PartName, WasmSource>();

/**
 * Says where the WebAssembly file of a group of functions is, for when it
 * isn't found by itself: a URL, its bytes, a `Response` or a compiled
 * `WebAssembly.Module`. Call it before the first function of the group.
 */
export function useWasm(part: PartName, source: WasmSource): void {
  sources.set(part, source);
}

interface Exports {
  memory: WebAssembly.Memory;
  pdfc_alloc(length: number): number;
  pdfc_dealloc(pointer: number, length: number): void;
  [name: string]: unknown;
}

type Job = (request: number, length: number, result: number) => number;

/** @internal One running module with its own memory. */
export class Instance {
  readonly #exports: Exports;
  /** It ended in the middle of a job, so its memory can't be trusted. */
  broken = false;

  constructor(module: WebAssembly.Module) {
    this.#exports = new WebAssembly.Instance(module, {}).exports as unknown as Exports;
  }

  get bytes(): number {
    return this.#exports.memory.buffer.byteLength;
  }

  /** Runs one job. This blocks the thread until it is done. */
  call(name: string, request: Request): Uint8Array<ArrayBuffer> {
    if (this.broken) throw new PdfcError('crashed', 'an earlier job crashed');
    try {
      return this.#call(name, request);
    } catch (error) {
      if (error instanceof PdfcError) throw error;
      // A trap of the module (a WebAssembly.RuntimeError), or the stack of
      // the thread was too small (a RangeError).
      this.broken = true;
      const message = 'the PDF needed more memory or stack than there is';
      throw new PdfcError('crashed', message, { cause: error });
    }
  }

  #call(name: string, request: Request): Uint8Array<ArrayBuffer> {
    const { memory, pdfc_dealloc } = this.#exports;
    const job = this.#exports[name] as Job;
    const result = this.#alloc(DESCRIPTOR_BYTES);
    const input = this.#alloc(request.length);
    let at = input;
    for (const part of request.parts) {
      new Uint8Array(memory.buffer, at, part.length).set(part);
      at += part.length;
    }
    const status = job(input, request.length, result);
    pdfc_dealloc(input, request.length);
    // The memory may have grown, and a view of it from before is empty then.
    const descriptor = new DataView(memory.buffer, result, DESCRIPTOR_BYTES);
    const from = descriptor.getUint32(0, true);
    const length = descriptor.getUint32(4, true);
    pdfc_dealloc(result, DESCRIPTOR_BYTES);
    const answer = new Uint8Array(new Uint8Array(memory.buffer, from, length));
    pdfc_dealloc(from, length);
    if (status === 0) return answer;
    throw new PdfcError(STATUS_CODES[status] ?? 'invalid', new TextDecoder().decode(answer));
  }

  #alloc(length: number): number {
    // Pointers above 2 GiB come back as negative numbers.
    const pointer = this.#exports.pdfc_alloc(length) >>> 0;
    if (pointer === 0) {
      this.broken = true;
      throw new PdfcError('limit', 'there is not enough memory for the PDF');
    }
    return pointer;
  }
}

/** @internal A group of functions: loads its file once, when first asked. */
export class Part {
  readonly #name: PartName;
  readonly #url: () => URL;
  #module: Promise<WebAssembly.Module> | undefined;
  #instance: Instance | undefined;

  constructor(name: PartName, url: () => URL) {
    this.#name = name;
    this.#url = url;
  }

  /** A module with memory of its own, for a job in several steps. */
  async instance(): Promise<Instance> {
    this.#module ??= this.#load();
    try {
      return new Instance(await this.#module);
    } catch (error) {
      // So that the next call can try again.
      this.#module = undefined;
      if (error instanceof PdfcError) throw error;
      const message = `the ${this.#name} module could not be started`;
      throw new PdfcError('load', message, { cause: error });
    }
  }

  async call(name: string, request: Request): Promise<Uint8Array<ArrayBuffer>> {
    const instance = (this.#instance ??= await this.instance());
    try {
      return instance.call(name, request);
    } finally {
      // Memory of a module only ever grows.
      if (instance.broken || instance.bytes > KEPT_BYTES_MAX) this.#instance = undefined;
    }
  }

  async #load(): Promise<WebAssembly.Module> {
    const source = await (sources.get(this.#name) ?? this.#url());
    try {
      if (typeof source === 'string' || source instanceof URL) return await compile(source);
      if (source instanceof WebAssembly.Module) return source;
      if (source instanceof ArrayBuffer || source instanceof Uint8Array) {
        return await compileBytes(source);
      }
      return await compileResponse(source as Response);
    } catch (error) {
      const where = typeof source === 'string' || source instanceof URL ? ` from ${source}` : '';
      const reason = error instanceof Error ? error.message : String(error);
      const message = `${this.#name}.wasm could not be loaded${where}: ${reason}`;
      throw new PdfcError('load', message, { cause: error });
    }
  }
}

interface NodeProcess {
  getBuiltinModule?(name: 'node:fs/promises'): {
    readFile(path: URL): Promise<Uint8Array<ArrayBuffer>>;
  };
}

async function compile(source: string | URL): Promise<WebAssembly.Module> {
  const url = source instanceof URL ? source : parseUrl(source);
  // Node.js can't fetch files. Asked for this way, its file system is no
  // import that a bundler for browsers would stumble over.
  const node = (globalThis as { process?: NodeProcess }).process;
  if (url?.protocol === 'file:' && node?.getBuiltinModule) {
    return compileBytes(await node.getBuiltinModule('node:fs/promises').readFile(url));
  }
  return compileResponse(await fetch(source));
}

/** A URL in full; `undefined` for one relative to the page. */
function parseUrl(source: string): URL | undefined {
  try {
    return new URL(source);
  } catch {
    return undefined;
  }
}

async function compileResponse(response: Response): Promise<WebAssembly.Module> {
  if (!response.ok) throw new Error(`the server answered ${response.status}`);
  const type = response.headers.get('content-type') ?? '';
  // Compiles while it loads, but only under this type.
  if (type.startsWith('application/wasm') && WebAssembly.compileStreaming) {
    return WebAssembly.compileStreaming(response);
  }
  return compileBytes(await response.arrayBuffer());
}

async function compileBytes(
  bytes: ArrayBuffer | Uint8Array,
): Promise<WebAssembly.Module> {
  const [a, b, c, d] = new Uint8Array(bytes instanceof Uint8Array ? bytes.subarray(0, 4) : bytes);
  if (a !== 0 || b !== 0x61 || c !== 0x73 || d !== 0x6d) {
    throw new Error('this is no WebAssembly file (a bundler may not have copied it: see useWasm)');
  }
  return WebAssembly.compile(bytes as Uint8Array<ArrayBuffer>);
}
