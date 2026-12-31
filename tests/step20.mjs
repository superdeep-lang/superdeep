// Execute exactly the generated browser glue on both JS hosts.
import {readFileSync} from "node:fs";
import {deflateRawSync} from "node:zlib";
import {pathToFileURL} from "node:url";
import assert from "node:assert/strict";

async function load(name) {
    const path = process.argv[2] + "/" + name;
    const {instantiate} = await import(pathToFileURL(path + ".mjs").href);
    const module = new WebAssembly.Module(readFileSync(path + ".wasm"));
    assert.deepEqual(WebAssembly.Module.imports(module), []);
    return instantiate(module);
}
const sim = await load("sim");
const x = new Float64Array(100003).fill(1), y = new Float64Array(x.length);
assert.throws(() => sim.advance(x, y.subarray(1), 0, 0, 1), /unequal columns/);
assert.throws(() => sim.advance(x, x, 0, 0, 1), /overlapping/);
sim.advance(x, y, 0, 0, 1n);
assert.equal(x[0], 1);
assert.equal(y.at(-1), 1 / 64);
const kernel = await load("compute");
assert.equal(kernel.checksum("123456789"), 0xcbf43926n);
const data = Buffer.from("aµ猫\0xyz!".repeat(20000));
const compressed = deflateRawSync(data);
const out = new Uint8Array(data.length);
assert.throws(() => kernel.unpack("{", compressed, out), /invalid JSON/);
assert.throws(() => kernel.unpack('{"size":1}', compressed, out), /size mismatch/);
const header = JSON.stringify({size:data.length});
assert.equal(kernel.unpack(header, compressed, out), kernel.checksum(data));
assert.deepEqual(Buffer.from(out), data);
const extra = await load("extra");
assert.equal(extra.decimal("1234567890123456"), 1234567890123456);
assert.ok(Math.abs(extra.decimal("5.4e-80") / 5.4e-80 - 1) < 1e-14);
assert.throws(() => extra.decimal("1e400"), /invalid decimal/);
const v = new BigInt64Array([2n, 3n, 5n]);
assert.throws(() => extra.transform("!", v), /bad label: !/);
assert.equal(extra.transform("abc", v), "abc:3");
assert.deepEqual([...v], [5n, 7n, 10n]);
assert.equal(extra.echo("a\0猫"), "a\0猫");
assert.deepEqual(extra.echo.bytes(new Uint8Array([0, 255])), new Uint8Array([0, 255]));

// Validate all slicing tails independently and vary DEFLATE periods.
// A trap must leave the user's destination intact before the next call.
function crc(bytes) {
    let state = -1;
    for (const b of bytes) {
        state ^= b;
        for (let i=0; i<8; i++) state = (state >>> 1) ^ (state & 1 ? 0xedb88320 : 0);
    }
    return BigInt(~state >>> 0);
}
for (let period=1; period<=65; period++) {
    const block = Uint8Array.from({length:1024 + period}, (_, i) => (i % period)*61);
    assert.equal(kernel.checksum(block), crc(block));
    const encoded = deflateRawSync(block);
    const size = JSON.stringify({size:block.length});
    const dest = new Uint8Array(block.length + 5).fill(91);
    assert.throws(() => kernel.unpack(size, encoded.subarray(0,-1), dest));
    assert.ok(dest.every(v => v === 91));
    assert.equal(kernel.unpack(size, encoded, dest), crc(block));
    assert.deepEqual(dest.subarray(0,block.length), block);
    assert.ok(dest.subarray(block.length).every(v => v === 91));
}
console.log("wasm OK");
