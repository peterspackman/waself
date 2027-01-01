// front.mjs DIRECTORY: front.html with the disassembler and the examples in it.
import fs from 'node:fs';
import path from 'node:path';

const dir = process.argv[2], read = f => fs.readFileSync(path.join(dir, f), 'utf8');
const examples = Object.fromEntries(['mandelbrot', 'argon', 'julia', 'life'].map(n => [n, read(`examples/${n}.lua`)]));
process.stdout.write(read('front.html').replace('/*WAT*/', () => read('wat.js')).replace('/*EXAMPLES*/null', () => JSON.stringify(examples).replace(/</g, '\\u003c')));
