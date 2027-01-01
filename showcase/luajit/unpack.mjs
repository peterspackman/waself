// unpack.mjs PACKAGE pkg|info: writes one of the two tar files in a .conda package, which is a zip file of
// .tar.zst files: what it installs, or what is known about it.
import fs from 'node:fs';
import { zstdDecompressSync } from 'node:zlib';

const b = fs.readFileSync(process.argv[2]), end = b.lastIndexOf('PK\x05\x06', undefined, 'latin1');
let p = b.readUInt32LE(end + 16);
for (let n = b.readUInt16LE(end + 10); n--;) {
  const method = b.readUInt16LE(p + 10), size = b.readUInt32LE(p + 20), name = b.toString('utf8', p + 46, p + 46 + b.readUInt16LE(p + 28)), at = b.readUInt32LE(p + 42);
  if (name.startsWith(process.argv[3] + '-')) {
    if (method) throw new Error(`${name} is compressed twice`);
    const from = at + 30 + b.readUInt16LE(at + 26) + b.readUInt16LE(at + 28);
    fs.writeFileSync(1, zstdDecompressSync(b.subarray(from, from + size)));
  }
  p += 46 + b.readUInt16LE(p + 28) + b.readUInt16LE(p + 30) + b.readUInt16LE(p + 32);
}
