const assert = require("node:assert/strict");
const api = require("./main.node");

assert.equal(api.decimal_probe("15e-1", false), true);
assert.equal(api.decimal_probe("1.50000000000000000", false), true);
assert.throws(() => api.decimal_probe("1.5", true), /^Error: 1\.5$/);
assert.equal(api.decimal_probe("1,5", false), false);
assert.equal(api.decimal_probe("1.5", false), true);

assert.equal(api.guarded("A", 0n), 65n);
assert.throws(() => api.guarded("A", 1n), /requires failed/);
assert.throws(() => api.contract_trap(1n), /ensures failed/);
assert.throws(() => api.contract_trap(2n), /invariant failed/);
const src = new Float64Array([-2, 3.5, 0]);
const dst = new Float64Array(3);
assert.equal(api.transform(src, dst, 2), 3n);
assert.deepEqual([...dst], [-4, 7, 0]);
assert.equal(api.transform(new Float64Array(), new Float64Array(), 2), 0n);
assert.equal(api.echo(2n**64n - 1n), 2n**64n - 1n);
assert.equal(api.increment(-(2n**63n)), -(2n**63n) + 1n);
assert.equal(api.small(65535, 3, -1), 1);
assert.equal(api.half(5), 2.5);
assert.equal(api.test_flag(true, 255), true);
assert.equal(api.test_flag(false, 255), false);
const f = new Float32Array([1.5]);
assert.equal(api.widths(new BigInt64Array([-2n]), new BigUint64Array([2n**64n-1n]),
  new Int32Array([-3]), new Uint32Array([4294967295]), new Uint16Array([65535]), f), true);
assert.equal(f[0], 3);
assert.equal(api.byte_sum("😀"), 679n);
assert.equal(api.byte_sum(""), 0n);
assert.equal(api.byte_sum(Buffer.from([0, 255, 1])), 256n);
const buf = new Uint8Array(6);
assert.equal(api.fill(buf.subarray(1, 4)), undefined);
assert.deepEqual([...buf], [0, 0, 1, 2, 0, 0]);
api.copy_bytes("foo", buf.subarray(0, 3));
api.copy_bytes(buf.subarray(0, 3), buf.subarray(3));
assert.equal(Buffer.from(buf).toString(), "foofoo");
const fake = new Uint8Array(3);
Object.defineProperties(fake, { byteLength: { value: 1e9 }, byteOffset: { value: 4 } });
api.fill(fake);
assert.deepEqual([...fake], [0, 1, 2]);
const detached = new Uint8Array(8);
structuredClone(detached.buffer, {transfer: [detached.buffer]});
const shared = new Uint8Array(new SharedArrayBuffer(4));
Object.defineProperty(shared, "buffer", { value: new ArrayBuffer(4) });
const bad = [
  () => api.echo(-1n), () => api.echo(2n**64n), () => api.increment(2n**63n),
  () => api.increment(-(2n**63n)-1n), () => api.increment(1), () => api.test_flag(1, 1),
  () => api.test_flag(true, 256), () => api.half(1e100), () => api.half("2"),
  () => api.small(0, 0, -2147483649), () => api.small(1, 2**32, 3), () => api.small(1.1, 2, 3),
  () => api.byte_sum("\ud800"), () => api.fill("bad"), () => api.fill(detached),
  () => api.fill(shared), () => api.fill(new Uint8ClampedArray(0)),
  () => api.fill(new DataView(buf.buffer)), () => api.fill(new Proxy(fake, {})),
  () => api.transform(src, src, 2), () => api.transform(src.subarray(0,2), src.subarray(1), 1),
  () => api.copy_bytes(buf, buf), () => api.fill(), () => api.fill(buf, 0),
];
if ("resizable" in ArrayBuffer.prototype) {
  const rab = new ArrayBuffer(4, {maxByteLength: 8});
  Object.defineProperty(rab, "resizable", { value: false });
  bad.push(() => api.fill(new Uint8Array(rab)));
}
for (const call of bad) {
  assert.throws(call, e => e instanceof TypeError || e instanceof RangeError, String(call));
}
assert.deepEqual([...src], [-2, 3.5, 0]);

for (const [mode, reason] of [[1n, /index out of bounds/], [2n, /assertion failed/],
    [3n, /probe 3 failed/], [4n, /division by zero/]]) {
  assert.throws(() => api.probe(mode), reason);
  assert.equal(api.probe(0n), 7n);
}
assert.throws(() => api.trap_void("plain message"), /plain message/);
assert.throws(() => api.workers(3n), /worker 3/);
assert.throws(() => api.workers(99n), /worker 99/);
assert.equal(api.workers(-1n), 100n);
console.log("Node OK");
