// 在本机打安装包：pnpm package
// 产物复制到 release/，文件名统一为 aistack-v<版本>-<系统>。
// 本机打的包不生成自动更新文件，所以不需要更新签名密钥。
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const arm = process.arch === "arm64";
const target = {
  win32: { bundle: "msi", suffix: arm ? "Windows-arm64" : "Windows" },
  darwin: { bundle: "dmg", suffix: arm ? "macOS-arm64" : "macOS-x86_64" },
  linux: { bundle: "deb", suffix: arm ? "Linux-arm64" : "Linux-x86_64" },
}[process.platform];
if (!target) throw new Error(`不支持在 ${process.platform} 上打包`);

const startedAt = Date.now();
const temp = mkdtempSync(join(tmpdir(), "aistack-package-"));
try {
  const config = join(temp, "tauri.json");
  writeFileSync(
    config,
    JSON.stringify({ bundle: { createUpdaterArtifacts: false } }),
  );
  // 直接用 node 跑 CLI：Windows 上不经过 .cmd，不受 PowerShell 脚本策略影响
  const cli = createRequire(import.meta.url).resolve(
    "@tauri-apps/cli/tauri.js",
  );
  const { status, error } = spawnSync(
    process.execPath,
    [cli, "build", "--bundles", target.bundle, "--config", config],
    { cwd: root, stdio: "inherit" },
  );
  if (error) throw error;
  if (status !== 0) process.exitCode = status ?? 1;
} finally {
  rmSync(temp, { recursive: true, force: true });
}

if (!process.exitCode) {
  const targetDir =
    process.env.CARGO_TARGET_DIR ?? join(root, "src-tauri", "target");
  const dir = join(targetDir, "release", "bundle", target.bundle);
  // 目录里可能留着以前版本的安装包，只要这次生成的
  const built = readdirSync(dir)
    .filter((name) => name.endsWith(`.${target.bundle}`))
    .map((name) => join(dir, name))
    .find((path) => statSync(path).mtimeMs >= startedAt - 2000);
  if (!built) throw new Error(`没有在 ${dir} 找到这次生成的安装包`);

  const { version } = JSON.parse(
    readFileSync(join(root, "package.json"), "utf8"),
  );
  const output = join(
    root,
    "release",
    `aistack-v${version}-${target.suffix}.${target.bundle}`,
  );
  mkdirSync(dirname(output), { recursive: true });
  copyFileSync(built, output);
  console.log(`\n安装包：${output}`);
}
