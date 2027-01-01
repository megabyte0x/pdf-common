# The npm package: research and decisions

`pdf-common` on npm is `crates/pdfc-wasm` with a thin TypeScript wrapper (`npm/`). Its [README](../npm/README.md) says how to use it. This page says why it is the way it is. Facts about other projects were read on 1 January 2027, in the npm registry and in the repositories' `package.json` files.

## Who it is for

| Project | What it uses for PDFs now | What the package offers it |
| --- | --- | --- |
| bentopdf (Vite 8) | `pdf-lib` 1.17.1, `pdfjs-dist`, `@neslinesli93/qpdf-wasm`, its own PDFium build, and more | One package for page edits, passwords, forms, compression and drawing |
| documenso (Vite 7, Node.js) | `@libpdf/core` 0.5.4, `pdfjs-dist` | Signing with a key that stays in a key service, form filling, drawing |
| pdfme | its own fork of `pdf-lib` | Merging, splitting, rotating and drawing |
| AFFiNE (Vite 7) | `@toeverything/pdf-viewer` | Drawing and text |

All of them bundle for browsers, and three also run on a server. So the package has to work through bundlers, in workers and in Node.js, without setup.

## What is there already

| Package | Last release | Licence | Unpacked | Dependencies |
| --- | --- | --- | --- | --- |
| `pdf-lib` 1.17.1 | November 2021 | MIT | 19.5 MB | 4 |
| `@cantoo/pdf-lib` 2.11.1, a fork | September 2026 | MIT | 26.3 MB | 4 |
| `@libpdf/core` 0.5.4 | December 2026 | MIT | 4.4 MB | 7 |
| `pdfjs-dist` 6.5 | November 2026 | Apache-2.0 | 37.6 MB | 0 |
| `mupdf` 1.28 | November 2026 | AGPL-3.0 | 14.3 MB | 0 |
| `@hyzyla/pdfium` 3.0 | December 2026 | MIT | 14.2 MB | 0 |
| `@neslinesli93/qpdf-wasm` 0.3 | November 2026 | ISC | 1.4 MB | 0 |
| **`pdf-common`** | not released yet | Apache-2.0, and OFL and BSD for fonts and tables | 9.2 MB | 0 |

None of them does all of the jobs below. The JavaScript ones draw no pages (but for `pdfjs-dist`, which changes none), and the WebAssembly ones pass on the interface of a C library, or its command line.

## Decisions

### Name: `pdf-common`

`pdfc` belongs to another project, and the owner of this one chose `pdf-common` over `pdfc-wasm`. It is the name of the repository, was free, and says nothing of how it is built, which is no concern of who uses it. The crate stays `pdfc-wasm`. A scope such as `@pdfc/` would need an organization on npm and gains nothing for one package.

### One package, five files

The rule of the Rust crates is that nobody has to take what they don't need. On npm what counts is the download of the page, not the folder on the developer's disk. So there is one package to install, and five WebAssembly files: `pages`, `text`, `compress`, `render` and `sign`. Each is the crate built with one feature, and is fetched when one of its functions is first called.

Everything in one file would be about 5 MB before anything can run. One file for each function would repeat the PDF parser in each. Five packages would mean five versions to keep the same, for no smaller download.

### No clock, no threads, no randomness

The modules import nothing, which keeps them loadable anywhere, and easy to trust. What follows from that:

- **Randomness.** `encrypt` passes 48 bytes of `crypto.getRandomValues` along as the seed for salts, keys and initialisation vectors. The module refuses to encrypt with less than 32.
- **Time.** `sign` passes the time along.
- **Threads and time limits.** `pdfc-view` uses both. Where there are neither, it now draws on the thread that asks, and a time limit never comes. So a page that takes too long has to be ended from outside, by ending its worker.

### Interface: one signature, and messages

The first exports had an allocator each and returned a bare status: 0, 1 or 2. The new ones share `pdfc_alloc` and `pdfc_dealloc` and the signature `(request, length, result) -> status`, and add 3 (password) and 4 (limit), because a program reacts to those in its own way. With any status but 0 the answer is a message that names what is wrong, such as the number of the signed PDF in a merge. The first exports are unchanged.

### State: none, but for a viewer

Every function takes a PDF and returns a new one, and keeps nothing. This costs parsing the file again with each call, and spares everybody handles that have to be freed. Drawing is the exception, since a viewer draws many pages of one file: `openViewer` keeps the file open in a module instance of its own, which goes away as a whole.

Signing takes two steps, as the keys of a browser answer later. The module works out the bytes to sign, and then does the same again with the signature at hand and compares. It also checks the signature against the certificate before it hands out the file.

### After a crash

No input is known to make a module panic. If one runs out of memory or stack all the same, WebAssembly stops in the middle of it, and its memory can't be trusted any more. The wrapper then throws the instance away and reports `crashed`, and the next call gets a new one. It also gives an instance back that grew beyond 64 MB, as the memory of a module never shrinks.

### Loading

Each group names its file as `new URL('./pages.wasm', import.meta.url)`, which webpack 5, Vite and Parcel know how to copy, and browsers and Node.js can follow. In Node.js the file is read with `process.getBuiltinModule`, so that there is no import of `node:fs` for a bundler to stumble over. That is why it needs Node.js 20.16. `useWasm` is the way out for everything else. The CommonJS build is for Node.js only, as no browser needs it.

### Pages are counted from 1

`pdf-lib` counts from 0 and PDF.js from 1. Ranges such as `1-3,5` are written from 1 everywhere, so numbers are too.

## What is left out

These were not part of the plan for the first version:

- Making PDFs and drawing text or images on them, which `pdfc-build` and `pdfc-ops` can do. Together with flattening forms, which no crate does yet, this is what users of `pdf-lib` would miss most.
- Laying one PDF over another, in `pdfc-ops`.
- Timestamps and long-term data for signatures, and checking signatures.
- Encrypting for a certificate, and signing an encrypted PDF.
- SIMD. The speed of the modules against native code has not been measured.

## Tests

`npm/test` installs the packed package in an empty folder, and then

- runs every function through `import` and through `require`, and lets qpdf, Poppler and MuPDF look at the results: structure, page count, text, page boxes, encryption, drawn pixels and signatures;
- feeds damaged files to every kind of job, which may fail but not crash;
- compiles TypeScript programs against the types, for bundlers and for both kinds of Node.js modules;
- runs the jobs in Chromium, Firefox and WebKit, in a page and in a worker, and bundled by webpack and Vite, and compares the results with those of Node.js byte for byte.

CI does all of this for each pull request, and checks each file against `npm/size-budget.json`.

Before the first version, every function also ran on 646 PDFs from Ubuntu packages and the test files of Python PDF libraries. None crashed it. qpdf found no fault in the 4,667 files that came out, except where it finds the same kind of fault in the original (9 originals). Those PDFs are not in the repository.

## Publishing

See [Releasing](RELEASING.md#the-npm-package).
