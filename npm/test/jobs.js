// The same jobs for Node.js, every browser and every bundler. Each result is
// the same bytes everywhere, so what other PDF programs find right in
// Node.js is right in a browser too.

/** @param {typeof import('pdf-common')} api */
export async function runJobs(api, { pages, form, picture, patterns, masks }) {
  const filled = await api.fillForm(form, { name: 'Ngoc', agree: true, size: 'large', city: 'hn' });
  const drawn = await api.renderPage(picture, 1, { scale: 0.5 });
  const viewer = await api.openViewer(pages);
  const second = await viewer.render(2);
  viewer.close();
  const text = await api.extractText(pages);
  // Nested far deeper than the stack of any browser would allow.
  const deep = [await api.renderPage(patterns, 1), await api.renderPage(masks, 1)];
  // Made with random numbers, so never the same bytes twice.
  const locked = await api.encrypt(pages, { userPassword: 'mật khẩu' });
  const decrypted = await api.decrypt(locked, 'mật khẩu');
  return {
    info: JSON.stringify(await api.getInfo(pages)),
    size: JSON.stringify(await api.analyzeSize(picture)),
    fields: JSON.stringify(await api.getFormFields(form)),
    text: JSON.stringify(text),
    merged: await api.merge([pages, form, picture]),
    parts: await api.split(pages, { every: 2 }),
    extracted: await api.extractPages(pages, [3, 1]),
    rotated: await api.rotate(pages, { by: 90, pages: '2' }),
    cropped: await api.crop(pages, { box: [0, 200, 150, 400] }),
    scaled: await api.scale(pages, { by: 2 }),
    filled: filled.pdf,
    compressed: await api.compress(picture, { images: { dpi: 72, quality: 60 } }),
    decrypted: JSON.stringify(await api.extractText(decrypted)),
    drawn: new Uint8Array(drawn.data.buffer),
    second: new Uint8Array(second.data.buffer),
    deep: deep.map(({ data }) => new Uint8Array(data.buffer)),
    png: await api.renderPagePng(pages, 1),
  };
}

/** A short text that is equal for equal results. */
export async function digest(results) {
  const lines = [];
  for (const [name, result] of Object.entries(results)) {
    for (const part of Array.isArray(result) ? result : [result]) {
      const bytes = typeof part === 'string' ? new TextEncoder().encode(part) : part;
      const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
      lines.push(`${name} ${bytes.length} ${[...hash.subarray(0, 8)].join('.')}`);
    }
  }
  return lines.join('\n');
}
