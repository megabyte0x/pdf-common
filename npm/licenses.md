# Licences

The code is under the Apache License 2.0 (`../LICENSE`, and keep `../NOTICE`). Inside of the WebAssembly files is data under other licences:

| What | In | Licence |
| --- | --- | --- |
| Liberation Sans, Serif and Mono, cut down and renamed "pdfc Sans", "pdfc Serif" and "pdfc Mono" | `render.wasm` | SIL Open Font License 1.1, `LICENSE-Liberation-OFL.txt` |
| The Symbol and Dingbats fonts of PDFium | `render.wasm` | BSD 3-Clause, `LICENSE-Foxit-PDFium-BSD.txt` |
| Tables made from Adobe's cmap-resources and mapping-resources-pdf | `render.wasm`, `text.wasm`, `compress.wasm` | BSD 3-Clause, `LICENSE-cmap-resources.txt` |
| Widths of the 14 standard fonts, from Adobe's Core 14 AFM files | `pages.wasm`, `compress.wasm`, `sign.wasm` | The notice below |

> Copyright (c) 1985, 1987, 1989, 1990, 1991, 1992, 1993, 1997 Adobe Systems Incorporated. All Rights Reserved. This file and the 14 PostScript(R) AFM files it accompanies may be used, copied, and distributed for any purpose and without charge, with or without modification provided that all copyright notices are retained; that the AFM files are not distributed without this file; that all modifications to this file or any of the AFM files are prominently noted in the modified file(s); and that this paragraph is not modified. Adobe Systems has no responsibility or obligation to support the use of the AFM files.

Of those files, only the widths and the vertical metrics are kept, arranged by character code.
