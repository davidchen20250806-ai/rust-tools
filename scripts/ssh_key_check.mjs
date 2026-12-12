#!/usr/bin/env node
// SSH 密钥编码器校验：从 src/html.rs 抽出前端编码函数，
// 实际生成 Ed25519 / RSA 密钥（含密码加密），再用系统 ssh-keygen 验证：
//   私钥可读、私钥推导的公钥与输出一致、指纹一致、错误密码必须解不开。
//
// 用法：node scripts/ssh_key_check.mjs
// 依赖：ssh-keygen（macOS/Linux 自带；缺失时只做结构检查）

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

const { generateEd25519, generateRsa } = new Function(
  `${html.slice(i + begin.length, j)}; return { generateEd25519, generateRsa };`,
)();

const hasSshKeygen = spawnSync("ssh-keygen", ["-?"], { stdio: "ignore" }).status !== null;
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-key-check-"));
let failed = 0;

function run(args) {
  return execFileSync("ssh-keygen", args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
}

function fingerprintOf(pubPath) {
  const out = run(["-l", "-f", pubPath]);
  const m = out.match(/SHA256:[A-Za-z0-9+/=]+/);
  if (!m) throw new Error(`无法解析指纹输出: ${out}`);
  return m[0].replace(/=+$/, "");
}

function check(name, pair, expectType, passphrase = "") {
  const privPath = path.join(tmp, `${name}_key`);
  const pubPath = path.join(tmp, `${name}_key.pub`);
  fs.writeFileSync(privPath, pair.privateKey, { mode: 0o600 });
  fs.writeFileSync(pubPath, pair.publicKey + "\n");

  const [type, body] = pair.publicKey.split(" ");
  if (type !== expectType) throw new Error(`${name}: 公钥类型 ${type} != ${expectType}`);
  if (!pair.fingerprint.startsWith("SHA256:")) throw new Error(`${name}: 指纹格式错误`);
  if (passphrase && !pair.privateKey.includes("OPENSSH PRIVATE KEY")) {
    throw new Error(`${name}: 加密私钥不是 OpenSSH 格式`);
  }

  if (!hasSshKeygen) {
    console.log(`⚠️  未安装 ssh-keygen，仅检查结构: ${name} (${type}, ${pair.fingerprint})`);
    return;
  }

  const passArgs = passphrase ? ["-P", passphrase] : [];
  const derived = run(["-y", "-f", privPath, ...passArgs]).trim();
  if (derived.split(" ")[1] !== body) {
    throw new Error(`${name}: 私钥推导出的公钥与输出不一致`);
  }

  const fp = fingerprintOf(pubPath);
  if (fp !== pair.fingerprint.replace(/=+$/, "")) {
    throw new Error(`${name}: 指纹不一致 ours=${pair.fingerprint} ssh-keygen=${fp}`);
  }

  if (passphrase) {
    const wrong = spawnSync("ssh-keygen", ["-P", passphrase + "x", "-y", "-f", privPath], {
      stdio: "ignore",
    });
    if (wrong.status === 0) throw new Error(`${name}: 错误密码竟然也能解密`);
  }

  console.log(`✅ ${name}: ${type} · ${pair.fingerprint}${passphrase ? " · 已加密" : ""}`);
}

const cases = [
  ["Ed25519", await generateEd25519("user@example.com"), "ssh-ed25519", ""],
  ["Ed25519+pass", await generateEd25519("user@example.com", "correct horse battery staple"), "ssh-ed25519", "correct horse battery staple"],
  ["RSA-2048", await generateRsa(2048, "user@example.com"), "ssh-rsa", ""],
  ["RSA-2048+pass", await generateRsa(2048, "user@example.com", "p@ssw0rd-测试"), "ssh-rsa", "p@ssw0rd-测试"],
];

for (const [name, pair, type, pass] of cases) {
  try {
    check(name, pair, type, pass);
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
console.log("\n✅ SSH 密钥编码器校验通过（含密码加密）");
