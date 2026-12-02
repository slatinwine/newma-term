#!/usr/bin/env node
/**
 * 把 xterm.js 相关文件从 node_modules 拷到 ui/vendor/（本地打包，离线可用，
 * 不走 CDN）。ui/vendor 在 .gitignore 里，构建机跑 npm install + npm run vendor。
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const dest = path.join(root, 'ui', 'vendor');

const copies = [
  ['node_modules/@xterm/xterm/lib/xterm.js', 'xterm.js'],
  ['node_modules/@xterm/xterm/css/xterm.css', 'xterm.css'],
  ['node_modules/@xterm/addon-fit/lib/addon-fit.js', 'addon-fit.js'],
];

fs.mkdirSync(dest, { recursive: true });
for (const [src, name] of copies) {
  const from = path.join(root, src);
  if (!fs.existsSync(from)) {
    console.error(`[vendor] 缺少 ${src}，请先 npm install`);
    process.exit(1);
  }
  fs.copyFileSync(from, path.join(dest, name));
  console.log(`[vendor] ${name} ← ${src}`);
}
