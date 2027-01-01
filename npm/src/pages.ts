import { Part } from './module.js';
import { Answer, type Bytes, type Pages, Request, asBytes } from './wire.js';
import { PdfcError } from './errors.js';

export { PdfcError, type PdfcErrorCode } from './errors.js';
export { type PartName, type WasmSource, useWasm } from './module.js';
export type { Bytes, Pages } from './wire.js';

const part = new Part('pages', () => new URL('./pages.wasm', import.meta.url));

/** What every function that changes a PDF takes. */
export interface EditOptions {
  /**
   * A signature stops holding once the PDF is changed, so signed PDFs are
   * refused. With `true`, their signatures are removed instead.
   */
  removeSignatures?: boolean;
}

/** An edit of some pages. */
export interface PageOptions extends EditOptions {
  /** The pages to change. Default: all. */
  pages?: Pages;
}

export interface PageInfo {
  /** Width as shown, in points (1/72 inch). */
  width: number;
  /** Height as shown, in points. */
  height: number;
  /** Clockwise rotation: 0, 90, 180 or 270. */
  rotation: number;
}

export interface PdfInfo {
  pageCount: number;
  pages: PageInfo[];
  /** Encrypted, but open to everybody: only changing it needs a password. */
  encrypted: boolean;
  signed: boolean;
}

/** Reads how many pages a PDF has and how large they are. */
export async function getInfo(pdf: Bytes): Promise<PdfInfo> {
  const answer = new Answer(await part.call('pdfc_info', new Request().raw(asBytes(pdf))));
  const encrypted = answer.u8() === 1;
  const signed = answer.u8() === 1;
  const pages = answer.list(() => ({
    width: answer.f64(),
    height: answer.f64(),
    rotation: answer.u32(),
  }));
  return { pageCount: pages.length, pages, encrypted, signed };
}

/** What takes up the space in a PDF. */
export interface SizeReport {
  pageCount: number;
  /** Bytes of images. */
  images: number;
  /** Bytes of fonts. */
  fonts: number;
  /** Bytes of text and drawings. */
  pageContent: number;
  /** Bytes of metadata. */
  metadata: number;
  /** Bytes of other streams. */
  other: number;
}

/** Tells what takes up the space in a PDF. */
export async function analyzeSize(pdf: Bytes): Promise<SizeReport> {
  const answer = new Answer(await part.call('pdfc_size', new Request().raw(asBytes(pdf))));
  return {
    pageCount: answer.f64(),
    images: answer.f64(),
    fonts: answer.f64(),
    pageContent: answer.f64(),
    metadata: answer.f64(),
    other: answer.f64(),
  };
}

/** Joins PDFs, with their bookmarks, links, forms, layers and tags. */
export async function merge(
  pdfs: readonly Bytes[],
  options: EditOptions = {},
): Promise<Uint8Array<ArrayBuffer>> {
  const request = new Request().flag(options.removeSignatures).u32(pdfs.length);
  pdfs.forEach((pdf, i) => request.bytes(asBytes(pdf, `PDF ${i + 1}`)));
  return part.call('pdfc_merge', request);
}

/** How to split: every so many pages, or one part for each range. */
export type SplitOptions = EditOptions & ({ every: number } | { ranges: readonly Pages[] });

/** Splits a PDF into several. `{ every: 1 }` gives one for each page. */
export async function split(
  pdf: Bytes,
  options: SplitOptions,
): Promise<Uint8Array<ArrayBuffer>[]> {
  const request = new Request().flag(options.removeSignatures);
  if ('every' in options) {
    if (options.every === 0) throw new PdfcError('invalid', 'every must be 1 or more');
    request.u32(options.every, 'every');
  } else {
    request.u32(0).u32(options.ranges.length);
    options.ranges.forEach((range) => request.pages(range));
  }
  const answer = new Answer(await part.call('pdfc_split', request.raw(asBytes(pdf))));
  return answer.list(() => answer.bytes());
}

/**
 * Makes a PDF of some pages of another, in the order given. This is also how
 * to reorder, repeat or delete pages.
 */
export async function extractPages(
  pdf: Bytes,
  pages: Pages,
  options: EditOptions = {},
): Promise<Uint8Array<ArrayBuffer>> {
  const request = new Request().flag(options.removeSignatures).pages(pages);
  return part.call('pdfc_extract', request.raw(asBytes(pdf)));
}

/** Clockwise, in steps of 90 degrees: further `by`, or upright at `to`. */
export type RotateOptions = PageOptions & ({ by: number } | { to: number });

/** Turns pages. */
export async function rotate(pdf: Bytes, options: RotateOptions): Promise<Uint8Array<ArrayBuffer>> {
  const to = 'to' in options;
  const request = new Request()
    .flag(options.removeSignatures)
    .pages(options.pages)
    .flag(to)
    .i32(to ? options.to : options.by, 'degrees');
  return part.call('pdfc_rotate', request.raw(asBytes(pdf)));
}

/** Left, bottom, right and top in points, from the lower left corner. */
export type Box = readonly [left: number, bottom: number, right: number, top: number];

export interface CropOptions extends PageOptions {
  /** What stays visible, in the coordinates of a page that isn't turned. */
  box: Box;
}

/**
 * Crops pages. What lies outside is hidden, not removed: don't use this to
 * keep something secret.
 */
export async function crop(pdf: Bytes, options: CropOptions): Promise<Uint8Array<ArrayBuffer>> {
  const request = new Request().flag(options.removeSignatures).pages(options.pages);
  const [left, bottom, right, top] = options.box;
  [left, bottom, right, top].forEach((side) => request.f64(side, 'each side of the box'));
  return part.call('pdfc_crop', request.raw(asBytes(pdf)));
}

/**
 * `by` a factor, or one across and one up; or `toFit` a width and height in
 * points, in which the page is centred and keeps its shape.
 */
export type ScaleOptions = PageOptions &
  ({ by: number | readonly [across: number, up: number] } | {
    toFit: readonly [width: number, height: number];
  });

/** Scales pages with everything on them. */
export async function scale(pdf: Bytes, options: ScaleOptions): Promise<Uint8Array<ArrayBuffer>> {
  const fit = 'toFit' in options;
  const by = fit ? options.toFit : options.by;
  const [across, up] = typeof by === 'number' ? [by, by] : by;
  const request = new Request()
    .flag(options.removeSignatures)
    .pages(options.pages)
    .flag(fit)
    .f64(across, 'the scale')
    .f64(up, 'the scale');
  return part.call('pdfc_scale', request.raw(asBytes(pdf)));
}

const FIELD_TYPES = [
  'unknown',
  'text',
  'checkbox',
  'radio',
  'button',
  'choice',
  'signature',
] as const;
const MAX_LENGTH_NONE = 0xffff_ffff;

export interface FormField {
  /** The full name, such as `address.street`. */
  name: string;
  type: (typeof FIELD_TYPES)[number];
  /**
   * The text, the chosen button of a check box or radio group (`'Off'` for
   * none), or the chosen entries of a choice field.
   */
  value: string | string[] | null;
  /** The entries of a choice field, or the buttons of the others. */
  options: { value: string; label: string }[];
  readOnly: boolean;
  required: boolean;
  /** A text field of several lines. */
  multiline: boolean;
  /** A text field that shows no letters. */
  password: boolean;
  /** A choice field that opens when it is pressed. */
  dropdown: boolean;
  /** A choice field that also takes what isn't in its list. */
  editable: boolean;
  /** A choice field that takes several entries. */
  multiple: boolean;
  /** The longest text a text field takes. */
  maxLength: number | null;
  /** Where it is shown. The page is `null` when it is on none. */
  places: { page: number | null; box: Box }[];
}

/** Lists the fields of a form. */
export async function getFormFields(pdf: Bytes): Promise<FormField[]> {
  const request = new Request().raw(asBytes(pdf));
  const answer = new Answer(await part.call('pdfc_form_fields', request));
  return answer.list(() => {
    const name = answer.text();
    const type = FIELD_TYPES[answer.u8()] ?? 'unknown';
    const bits = answer.u32();
    const is = (bit: number): boolean => ((bits >> bit) & 1) === 1;
    const kind = answer.u8();
    const value = kind === 0 ? null : kind === 1 ? answer.text() : answer.list(() => answer.text());
    const options = answer.list(() => ({ value: answer.text(), label: answer.text() }));
    const maxLength = answer.u32();
    const places = answer.list(() => {
      const page = answer.u32() || null;
      const box: Box = [answer.f64(), answer.f64(), answer.f64(), answer.f64()];
      return { page, box };
    });
    return {
      name,
      type,
      value,
      options,
      readOnly: is(0),
      required: is(1),
      multiline: is(2),
      password: is(3),
      dropdown: is(4),
      editable: is(5),
      multiple: is(6),
      maxLength: maxLength === MAX_LENGTH_NONE ? null : maxLength,
      places,
    };
  });
}

/**
 * What to put in a field: text, the value of a button or an entry, several
 * entries, `true` or `false` for a check box, or `null` to empty it.
 */
export type FieldValue = string | boolean | readonly string[] | null;

export interface FilledForm {
  pdf: Uint8Array<ArrayBuffer>;
  /**
   * How many characters are stored but shown as `?`, because the font of
   * their field doesn't have them.
   */
  missingCharacters: number;
}

/** Fills in fields by their full names and redraws them. */
export async function fillForm(
  pdf: Bytes,
  values: Readonly<Record<string, FieldValue>>,
  options: EditOptions = {},
): Promise<FilledForm> {
  const entries = Object.entries(values);
  const request = new Request().flag(options.removeSignatures).u32(entries.length);
  for (const [name, value] of entries) {
    request.text(name);
    if (value === null) request.u8(0);
    else if (typeof value === 'boolean') request.u8(3).flag(value);
    else if (typeof value === 'string') request.u8(1).text(value);
    else if (Array.isArray(value)) {
      request.u8(2).u32(value.length);
      value.forEach((entry: string) => request.text(entry, 'each entry'));
    } else {
      const message = `${JSON.stringify(name)} takes a string, a boolean, an array or null`;
      throw new PdfcError('invalid', message);
    }
  }
  const answer = new Answer(await part.call('pdfc_form_fill', request.raw(asBytes(pdf))));
  const missingCharacters = answer.u32();
  return { pdf: answer.rest().slice(), missingCharacters };
}

/** What those who open a PDF with the user password may do. */
export interface Permissions {
  print?: boolean;
  /** Print in full quality. */
  printHighQuality?: boolean;
  /** Change the pages. */
  modify?: boolean;
  /** Copy text and pictures. */
  copy?: boolean;
  /** Add comments. */
  annotate?: boolean;
  fillForms?: boolean;
  /** Insert, turn and delete pages. */
  assemble?: boolean;
}

const PERMISSIONS = [
  'print',
  'modify',
  'copy',
  'annotate',
  'fillForms',
  'assemble',
  'printHighQuality',
] as const;

export interface EncryptOptions extends EditOptions {
  /** Opens the PDF. Without one, everybody can open it. */
  userPassword?: string;
  /** Opens it and lifts the restrictions. Default: the user password. */
  ownerPassword?: string;
  /**
   * Everything is allowed unless set to `false`. Programs keep to this out
   * of courtesy; only the user password really locks the PDF.
   */
  permissions?: Permissions;
}

/** Encrypts a PDF with AES-256. */
export async function encrypt(
  pdf: Bytes,
  options: EncryptOptions,
): Promise<Uint8Array<ArrayBuffer>> {
  const allowed = options.permissions ?? {};
  const bits = PERMISSIONS.reduce((sum, name, bit) => sum + (allowed[name] === false ? 0 : 1 << bit), 0);
  const request = new Request()
    .flag(options.removeSignatures)
    // The module has no randomness of its own.
    .bytes(crypto.getRandomValues(new Uint8Array(48)))
    .text(options.userPassword ?? '', 'the user password')
    .text(options.ownerPassword ?? '', 'the owner password')
    .u32(bits);
  return part.call('pdfc_encrypt', request.raw(asBytes(pdf)));
}

/**
 * Removes the encryption, with the user or the owner password. A PDF that
 * isn't encrypted comes back as it is.
 */
export async function decrypt(pdf: Bytes, password = ''): Promise<Uint8Array<ArrayBuffer>> {
  const request = new Request().text(password, 'the password');
  return part.call('pdfc_decrypt', request.raw(asBytes(pdf)));
}
