// SPDX-License-Identifier: AGPL-3.0-only
// SHA-256, for the sample journal only. The browser's own is missing on plain HTTP addresses.
const cut = (x: number) => ((x - Math.floor(x)) * 2 ** 32) | 0;
const primes: number[] = [];
for (let n = 2; primes.length < 64; n++) if (primes.every((p) => n % p)) primes.push(n);
const K = primes.map((p) => cut(Math.cbrt(p))), START = primes.slice(0, 8).map((p) => cut(Math.sqrt(p)));
const turn = (x: number, by: number) => (x >>> by) | (x << (32 - by));

export function fingerprint(text: string): string {
  const bytes = new TextEncoder().encode(text), size = (Math.floor((bytes.length + 8) / 64) + 1) * 64;
  const padded = new Uint8Array(size), view = new DataView(padded.buffer), state = Int32Array.from(START), w = new Int32Array(64);
  padded.set(bytes); padded[bytes.length] = 0x80; view.setUint32(size - 4, bytes.length * 8);
  const at = (list: ArrayLike<number>, i: number) => list[i] ?? 0;
  for (let block = 0; block < size; block += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getInt32(block + i * 4);
    for (let i = 16; i < 64; i++) {
      const a = at(w, i - 15), b = at(w, i - 2);
      w[i] = at(w, i - 16) + (turn(a, 7) ^ turn(a, 18) ^ (a >>> 3)) + at(w, i - 7) + (turn(b, 17) ^ turn(b, 19) ^ (b >>> 10));
    }
    let [a = 0, b = 0, c = 0, d = 0, e = 0, f = 0, g = 0, h = 0] = state;
    for (let i = 0; i < 64; i++) {
      const x = (h + (turn(e, 6) ^ turn(e, 11) ^ turn(e, 25)) + ((e & f) ^ (~e & g)) + at(K, i) + at(w, i)) | 0;
      const y = ((turn(a, 2) ^ turn(a, 13) ^ turn(a, 22)) + ((a & b) ^ (a & c) ^ (b & c))) | 0;
      h = g; g = f; f = e; e = (d + x) | 0; d = c; c = b; b = a; a = (x + y) | 0;
    }
    [a, b, c, d, e, f, g, h].forEach((v, i) => { state[i] = at(state, i) + v; });
  }
  return [...state].map((v) => (v >>> 0).toString(16).padStart(8, "0")).join("");
}
