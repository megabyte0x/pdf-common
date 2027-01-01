# pdf-common

PDF jobs for browsers and Node.js: merge, split, rotate, crop, scale, compress, encrypt, fill in forms, read text, draw pages and sign. It is the Rust library [pdfc](https://github.com/megabyte0x/pdf-common) in WebAssembly, with TypeScript types and no dependencies.

Files stay on the device: nothing is uploaded, and nothing needs a server.

```sh
npm install pdf-common
```

```js
import { merge, renderPage } from 'pdf-common';

const merged = await merge([first, second]); // Uint8Array in, Uint8Array out
const { width, height, data } = await renderPage(merged, 1, { scale: 2 });
canvas.getContext('2d').putImageData(new ImageData(data, width), 0, 0);
```

`require('pdf-common')` works too. PDFs go in as a `Uint8Array` (a Node.js `Buffer` is one) or an `ArrayBuffer`. For a `File` of the browser, use `await file.arrayBuffer()`.

## Only what you call is downloaded

The functions come in five groups, each with a WebAssembly file of its own. It is loaded when you first call one of its functions.

| Group | Functions | Download (gzip) |
| --- | --- | --- |
| `pdf-common/pages` | `getInfo` `analyzeSize` `merge` `split` `extractPages` `rotate` `crop` `scale` `getFormFields` `fillForm` `encrypt` `decrypt` | 500 KB |
| `pdf-common/text` | `extractText` | 1.1 MB |
| `pdf-common/compress` | `compress` | 1.5 MB |
| `pdf-common/render` | `openViewer` `renderPage` `renderPagePng` | 1.8 MB |
| `pdf-common/sign` | `sign` | 295 KB |

`pdf-common` has them all. Import from a group to keep the files of the others out of your build as well.

## Pages

Pages are counted from 1. Name them as numbers, `[1, 2, 5]`, or as a range: `'1-3,5'`, `'2-end'`, `'odd'`, `'reverse'`. Sizes are in points, 72 to an inch.

```js
import { crop, extractPages, getInfo, rotate, scale, split } from 'pdf-common';

const { pageCount, pages } = await getInfo(pdf); // pages[0]: { width, height, rotation }
const parts = await split(pdf, { every: 10 }); // or { ranges: ['1-3', '4-end'] }
const some = await extractPages(pdf, '3,1-2'); // also to reorder, repeat or delete
const turned = await rotate(pdf, { by: 90, pages: 'odd' }); // or { to: 0 }
const cropped = await crop(pdf, { box: [50, 50, 500, 700] }); // left, bottom, right, top
const a4 = await scale(pdf, { toFit: [595, 842] }); // or { by: 0.5 }
```

## Forms

```js
import { fillForm, getFormFields } from 'pdf-common';

const fields = await getFormFields(pdf); // name, type, value, options, places, ...
const { pdf: filled, missingCharacters } = await fillForm(pdf, {
  'address.city': 'Hanoi',
  agree: true, // a check box
  size: 'large', // a radio button or an entry of a list, by its value
});
```

Forms often use a font with Western European letters only. Other letters are stored, but shown as `?`; `missingCharacters` counts them.

## Passwords

```js
import { decrypt, encrypt } from 'pdf-common';

const locked = await encrypt(pdf, { userPassword: 'secret' }); // AES-256
const open = await decrypt(locked, 'secret');
```

The other functions don't take a password: decrypt first. Some PDFs open for everybody but are locked against changes. `decrypt(pdf)` opens those without one.

## Text, size and pictures

```js
import { compress, extractText, openViewer } from 'pdf-common';

const text = await extractText(pdf); // [{ page: 1, text: '...', error: null }, ...]
const smaller = await compress(pdf, { images: { dpi: 150, quality: 80 } });

const viewer = await openViewer(pdf); // quicker than renderPage for several pages
const png = await viewer.renderPng(2, { scale: 2 });
viewer.close();
```

Without `images`, `compress` leaves photos as they are.

## Sign

Your key never goes into the package: it only hands out the bytes to sign.

```js
import { sign } from 'pdf-common';

const signed = await sign(pdf, {
  certificate, // PEM text or DER bytes
  key, // a CryptoKey that may sign: RSA, ECDSA or Ed25519
  name: 'Maya Stone',
  reason: 'Approved',
  visible: { page: 1, box: [60, 60, 260, 120] }, // leave out to show nothing
});
```

For a key in a token, in a key service or in `node:crypto`, give a function in place of `key`:

```js
import { createSign } from 'node:crypto';

const signed = await sign(pdf, {
  certificate,
  signer: (bytes) => createSign('sha256').update(bytes).sign(privateKey),
  algorithm: { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' },
});
```

Changing a signed PDF breaks its signatures, so the other functions refuse it. Where that is fine, pass `removeSignatures: true`. `sign` itself can add a second signature.

## Errors

Every function throws a `PdfcError` with a `code`:

| Code | Meaning |
| --- | --- |
| `password` | The PDF is encrypted, or the password is wrong |
| `invalid` | It is no readable PDF, or the request makes no sense |
| `unsupported` | For example, the PDF is signed |
| `limit` | It reached a limit that protects against hostile files |
| `crashed` | It ran out of memory or stack. The next call starts afresh |
| `load` | The WebAssembly file wasn't found |

## Files from strangers, and large ones

A job runs on the thread that calls it and can't be interrupted. In a page, call this package in a [worker](https://developer.mozilla.org/docs/Web/API/Worker), so that the page stays responsive and you can end a file that takes too long with `worker.terminate()`. A PDF, and what becomes of it, have to fit into 4 GB of memory together.

## Setup

- **Node.js** 20.16 or later: nothing to do. Deno and Bun have not been tried.
- **Vite and webpack 5**: nothing to do. With Vite 7 or earlier, add `optimizeDeps: { exclude: ['pdf-common'] }` to its configuration for the development server.
- **Other bundlers, and edge workers**: if the WebAssembly file isn't found, say where it is, before the first call:

  ```js
  import { useWasm } from 'pdf-common';
  useWasm('pages', '/static/pages.wasm'); // a URL, bytes, a Response or a WebAssembly.Module
  ```

  The files are `pdf-common/pages.wasm`, `text.wasm`, `compress.wasm`, `render.wasm` and `sign.wasm`.
- **Content Security Policy**: `script-src` needs `'wasm-unsafe-eval'`.
- **TypeScript** 5.7 or later.

## Licence

[Apache 2.0](https://github.com/megabyte0x/pdf-common/blob/main/LICENSE). Keep the [NOTICE](https://github.com/megabyte0x/pdf-common/blob/main/NOTICE). The fonts and tables inside have licences of their own, in `licenses/`.
