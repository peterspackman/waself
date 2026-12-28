// Version comparison of web/conda.js.
import fs from 'node:fs';
const { compareVersions, versionFits } = (0, eval)(`(() => { ${fs.readFileSync(new URL('../web/conda.js', import.meta.url), 'utf8')}; return { compareVersions, versionFits }; })()`);
let bad = 0;
const check = (what, is, want) => { if (is !== want) { bad++; console.log(what, 'gives', is); } };
const order = ['0.4', '0.4.1.rc', '0.4.1', '0.5a1', '0.5b3', '0.5', '0.9.6', '0.960923', '1.0dev', '1.0a1', '1.0', '1.0.post1', '1.1dev1', '1.1a1', '1.1', '1.9', '1.10', '2024.7.4', '2024.12.1', '1!0.1'];
order.forEach((a, i) => order.forEach((b, j) => check(`${a} and ${b}`, Math.sign(compareVersions(a, b)), Math.sign(i - j))));
check('1.1 and 1.1.0', compareVersions('1.1', '1.1.0'), 0);
for (const [v, spec, want] of [['14.1', '>=14', true], ['3.4.0', '>=3.4.0,<4.0a0', true], ['4.0', '<4.0a0', false], ['6.5.1', '6.5.*', true], ['6.50', '6.5.*', false], ['1.2.3', '=1.2', true],
  ['1.2.3', '==1.2', false], ['8', '7|8', true], ['2.1', '!=2.1', false], ['2.1.4', '!=2.1.*', false], ['1.4.9', '~=1.4.2', true], ['1.5', '~=1.4.2', false], ['5', '*', true]]) check(`${v} for ${spec}`, versionFits(v, spec), want);
console.log(bad ? `${bad} wrong` : 'all right');
process.exitCode = bad ? 1 : 0;
