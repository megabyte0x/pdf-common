import { readFileSync } from "node:fs";
import { join } from "node:path";
import { strict as assert } from "node:assert";

const binary = readFileSync("target/wasm32-unknown-unknown/wasm/pdfc_wasm.wasm");
const module = await WebAssembly.compile(binary);
for (const pages of [16, 32, 64, 128, 256, 512]) {
    const instance = new WebAssembly.Instance(module, {});
    const { memory, size_analyzer_alloc: alloc, size_analyzer_dealloc: free,
        size_analyzer_run: analyze } = instance.exports;
    const pdf = readFileSync(join(process.argv[2], pages + ".pdf"));
    const input = alloc(pdf.length);
    const output = alloc(48);
    assert(input && output);
    new Uint8Array(memory.buffer, input, pdf.length).set(pdf);
    const times = [];
    for (let sample = -10; sample < 31; sample++) {
        const start = performance.now();
        const status = analyze(input, pdf.length, output);
        const micros = (performance.now() - start) * 1000;
        assert.equal(status, 0);
        assert.equal(new DataView(memory.buffer).getBigUint64(output, true), BigInt(pages));
        if (sample >= 0) times.push(micros);
    }
    times.sort((a, b) => a - b);
    console.log(pages, times[0], times[15], times[30], memory.buffer.byteLength);
    free(output, 48);
    free(input, pdf.length);
}
