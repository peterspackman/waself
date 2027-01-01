// front.mjs DIRECTORY: front.html with the examples in it.
import fs from 'node:fs';
import path from 'node:path';

const dir = process.argv[2], read = f => fs.readFileSync(path.join(dir, f), 'utf8');
const examples = Object.fromEntries(['spiral', 'curve', 'gpt', 'write', 'autograd'].map(n => [n, read(`examples/${n}.py`)]));
process.stdout.write(read('front.html').replace('/*EXAMPLES*/null', () => JSON.stringify(examples).replace(/</g, '\\u003c')));
