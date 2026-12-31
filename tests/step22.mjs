// Exercise the generated Wasm kernel against an independent byte-wise CRC.
import {readFileSync} from "node:fs";
import {pathToFileURL} from "node:url";
import {deflateRawSync, constants} from "node:zlib";
import assert from "node:assert/strict";

const path = process.argv[2];
const {instantiate} = await import(pathToFileURL(path + ".mjs").href);
const api = await instantiate(readFileSync(path + ".wasm"));
function crc(bytes, seed) {
    let state = ~seed;
    for (const b of bytes) {
        state ^= b;
        for (let j=0; j<8; j++) state = (state >>> 1) ^ (state & 1 ? 0xedb88320 : 0);
    }
    return BigInt(~state >>> 0);
}
let random = 317;
const input = Uint8Array.from({length:1048583}, (_,i) => {
    random = (Math.imul(random, 1664525) + 1013904223) >>> 0;
    return i%13 < 4 ? random >>> 24 : (i % 977) & 255;
});
for (const size of [0, 15, 16, 17, 16383, 16384, 16385, 32769, 65535, 1048576,
                    ...Array.from({length:128}, (_,i) => 20224+i)]) {
    const data = input.subarray(3, 3+size);
    const seed = (size * 7919) >>> 0;
    assert.equal(api.seeded(input, BigInt(seed), BigInt(size)), crc(data, seed));
    if (size >= 20224 && size < 20352) continue;
    const header = JSON.stringify({size});
    for (const opts of [{}, {strategy:constants.Z_FIXED}, {level:0}]) {
        const packed = deflateRawSync(data,opts);
        const dst = new Uint8Array(size + 17).fill(173);
        assert.equal(api.unpack(header, packed, dst), crc(data,0));
        assert.deepEqual(dst.subarray(0,size), data);
        assert.ok(dst.subarray(size).every(b => b===173));
    }
}
console.log("step22 wasm OK");
