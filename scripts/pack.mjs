// 零依赖构建与打包：node scripts/pack.mjs
// 产物：dist/<pack.id>-<pack.version>-wasm32-unknown-unknown.zip（及同名 .sha256）
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, extname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { zip } from './zip.mjs'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const manifest = JSON.parse(readFileSync(join(root, 'pack.json'), 'utf8'))
const wasmJson = readFileSync(join(root, 'wasm.json'))
const target = 'wasm32-unknown-unknown'
const entry = manifest.entry?.[target]

if (!entry || entry !== 'astudio.wasm') throw new Error('pack.json entry 必须是 astudio.wasm')
if (manifest.providers?.length !== 1) throw new Error('pack.json 只能声明一个提供商')

execFileSync('cargo', ['build', '--release', '--target', target, '--locked'], { cwd: root, stdio: 'inherit' })

const crateWasm = join(root, 'target', target, 'release', 'astudio.wasm')
if (!existsSync(crateWasm)) throw new Error(`找不到编译产物：${crateWasm}`)
const wasm = readFileSync(crateWasm)
if (!wasm.subarray(0, 8).equals(Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]))) {
  throw new Error('入口不是有效的 Wasm 模块')
}

// 沙箱导入自检：禁止 WASI，必须具备 provider ABI 导出。
const compiled = new WebAssembly.Module(wasm)
const imports = WebAssembly.Module.imports(compiled)
if (imports.some(item => item.module !== 'agent2api')) {
  throw new Error(`发现非 agent2api 宿主导入：${JSON.stringify(imports)}`)
}
const exported = new Set(WebAssembly.Module.exports(compiled).map(item => item.name))
for (const name of ['memory', 'a2a_abi_version', 'a2a_alloc', 'a2a_call', 'a2a_message_limit']) {
  if (!exported.has(name)) throw new Error(`Wasm 缺少导出符号 ${name}`)
}

const entries = [
  ['pack.json', Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`)],
  ['wasm.json', wasmJson],
  [entry, wasm],
]

const iconDir = join(root, manifest.icons || 'assets')
for (const name of readdirSync(iconDir).sort()) {
  const path = join(iconDir, name)
  if (lstatSync(path).isFile() && ['.png', '.svg', '.webp', '.jpg', '.jpeg'].includes(extname(name).toLowerCase())) {
    entries.push([`${manifest.icons}/${name}`, readFileSync(path)])
  }
}

const licenseDir = join(root, 'licenses')
if (existsSync(licenseDir)) {
  for (const name of readdirSync(licenseDir).sort()) {
    const path = join(licenseDir, name)
    if (lstatSync(path).isFile()) entries.push([`licenses/${name}`, readFileSync(path)])
  }
}

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex')
const bytes = zip(entries)
const name = `${manifest.id}-${manifest.version}-${target}.zip`
const outDir = join(root, 'dist')
mkdirSync(outDir, { recursive: true })
for (const old of readdirSync(outDir)) {
  if (old.endsWith('-wasm32-unknown-unknown.zip') || old.endsWith('.zip.sha256')) rmSync(join(outDir, old))
}
const file = join(outDir, name)
writeFileSync(file, bytes)
writeFileSync(`${file}.sha256`, `${sha256(bytes)}  ${name}\n`)
console.log(`已生成：${relative(root, file)}（${bytes.length} 字节）`)
