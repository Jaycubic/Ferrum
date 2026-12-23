// SPDX-License-Identifier: Apache-2.0
// Another website pays for every byte, so the build fails above the limit.
import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";

const limit = 45, size = gzipSync(readFileSync(new URL("../dist/lynerrum-elements.js", import.meta.url)), { level: 9 }).length / 1024;
console.log(`lynerrum-elements.js: ${size.toFixed(1)} KB compressed, limit ${limit} KB`);
if (size > limit) process.exit(1);
