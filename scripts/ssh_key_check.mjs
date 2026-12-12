#!/usr/bin/env node
// SSH 密钥编码器校验：从 src/html.rs 抽出前端编码函数，
// 实际生成 Ed25519 / RSA 密钥，再用系统 ssh-keygen 验证私钥可读、公钥匹配、指纹一致。
//
// 用法：node scripts/ssh_key_check.mjs
// 依赖：ssh-keygen（macOS/Linux 自带；缺失时跳过并退出 0）

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const root = new URL("..", import.meta.url);
const html = fs.readFileSync(new URL("src/html.rs", root), "utf8");

const begin = "// <ssh-encoder>";
const end = "// </ssh-encoder>";
const i = html.indexOf(begin);
const j = html.indexOf(end);
if (i < 0 || j < 0) {
  console.error("❌ 找不到 // <ssh-encoder> ... // </ssh-encoder> 标记");
  process.exit(1);
}

// 在全局作用域执行编码器代码（Node 自带 crypto.subtle / btoa / TextEncoder）
const { generateEd25519, generateRsa } = new Function(
  `${html.slice(i + begin.length, j)}; return { generateEd25519, generateRsa };`,
)();

const hasSshKeygen = spawnSync("ssh-keygen", ["-?"], { stdio: "ignore" }).status !== null;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-key-check-"));
let failed = 0;

function fingerprintToken(arg) {
  const out = execFileSync("ssh-keygen", ["-l", "-f", arg], { encoding: "utf8" });
  const m = out.match(/SHA256:[A-Za-z0-9+/=]+/);
  if (!m) throw new Error(`无法解析指纹输出: ${out}`);
  return m[0].replace(/=+$/, "");
}

function check(name, pair, expectType) {
  const privPath = path.join(tmp, `${name}_key`);
  fs.writeFileSync(privPath, pair.privateKey, { mode: 0o600 });

  const [type, body] = pair.publicKey.split(" ");
  if (type !== expectType) throw new Error(`${name}: 公钥类型 ${type} != ${expectType}`);
  if (!pair.fingerprint.startsWith("SHA256:")) throw new Error(`${name}: 指纹格式错误`);

  if (!hasSshKeygen) {
    console.log(`⚠️  未安装 ssh-keygen，仅检查结构: ${name} (${type}, ${pair.fingerprint})`);
    return;
  }

  // 1) ssh-keygen 能读取私钥，并由私钥推导出公钥
  const derived = execFileSync("ssh-keygen", ["-y", "-f", privPath], { encoding: "utf8" }).trim();
  if (derived.split(" ")[1] !== body) {
    throw new Error(`${name}: 私钥推导出的公钥与输出不一致\n  ours=${body.slice(0, 40)}…\n  dev =${derived.split(" ")[1].slice(0, 40)}…`);
  }

  // 2) 指纹一致
  const fp = fingerprintToken(privPath);
  if (fp !== pair.fingerprint.replace(/=+$/, "")) {
    throw new Error(`${name}: 指纹不一致 ours=${pair.fingerprint} ssh-keygen=${fp}`);
  }

  // 3) 公钥文件也能被识别
  const pubPath = path.join(tmp, `${name}_key.pub`);
  fs.writeFileSync(pubPath, pair.publicKey + "\n");
  fingerprintToken(pubPath);

  console.log(`✅ ${name}: ${type} · ${pair.fingerprint}`);
}

const cases = [
  ["Ed25519", await generateEd25519("user@example.com"), "ssh-ed25519"],
  ["RSA-2048", await generateRsa(2048, "user@example.com"), "ssh-rsa"],
];

for (const [name, pair, type] of cases) {
  try {
    check(name, pair, type);
  } catch (e) {
    failed++;
    console.error(`❌ ${name}: ${e.message}`);
  }
}

fs.rmSync(tmp, { recursive: true, force: true });
if (failed) {
  console.error(`\n${failed} 个用例失败`);
  process.exit(1);
}
console.log("\n✅ SSH 密钥编码器校验通过");
