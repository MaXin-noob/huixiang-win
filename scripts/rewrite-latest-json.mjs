#!/usr/bin/env node
/**
 * 把 Tauri updater 的 latest.json 中各平台 url 改写成 GitHub Release 的浏览器下载直链。
 *
 * 背景：tauri-action 生成的 latest.json 使用
 *   https://api.github.com/repos/<owner>/<repo>/releases/assets/<id>
 * 匿名访问 GitHub API 资产端点会受限流（60 次/小时，超限返回 403 rate limit exceeded），
 * 导致客户端更新下载失败。改为
 *   https://github.com/<owner>/<repo>/releases/download/<tag>/<asset>
 * 后匿名下载走 302 跳转，不受 API 限流影响。
 *
 * 用法：node scripts/rewrite-latest-json.mjs <latest.json 路径> <exe 直链 URL>
 * 仅改写每个平台的 url 字段，version / notes / pub_date / signature 等保持不变。
 */
import fs from 'node:fs'

const [file, directUrl] = process.argv.slice(2)

function fail(message) {
  console.error(`[rewrite-latest-json] ${message}`)
  process.exit(1)
}

if (!file || !directUrl) {
  fail('用法: node scripts/rewrite-latest-json.mjs <latest.json> <exe直链URL>')
}

let parsed
try {
  parsed = new URL(directUrl)
} catch {
  fail(`直链 URL 无法解析: ${directUrl}`)
}
if (parsed.protocol !== 'https:' || parsed.hostname !== 'github.com') {
  fail(`直链必须是 https://github.com/... 的 Release 下载地址: ${directUrl}`)
}
if (!/\/releases\/download\//.test(parsed.pathname)) {
  fail(`直链必须形如 https://github.com/<owner>/<repo>/releases/download/<tag>/<asset>: ${directUrl}`)
}
if (/\/releases\/assets\//.test(directUrl) || parsed.hostname.endsWith('api.github.com')) {
  fail(`不允许使用 api.github.com 的资产 API 地址: ${directUrl}`)
}

const raw = fs.readFileSync(file, 'utf8')
let data
try {
  data = JSON.parse(raw)
} catch (err) {
  fail(`latest.json 不是合法 JSON: ${err.message}`)
}
if (!data || typeof data !== 'object' || !data.platforms || typeof data.platforms !== 'object') {
  fail('latest.json 缺少 platforms 对象')
}
const platformKeys = Object.keys(data.platforms)
if (platformKeys.length === 0) {
  fail('latest.json 的 platforms 为空')
}

const changed = []
for (const key of platformKeys) {
  const platform = data.platforms[key]
  if (!platform || typeof platform !== 'object') {
    fail(`platforms.${key} 不是对象`)
  }
  if (typeof platform.signature !== 'string' || platform.signature.length === 0) {
    fail(`platforms.${key}.signature 缺失，拒绝改写`)
  }
  platform.url = directUrl
  changed.push(key)
}

fs.writeFileSync(file, `${JSON.stringify(data, null, 2)}\n`, 'utf8')
console.log(`[rewrite-latest-json] 已改写 ${changed.join(', ')} 的 url -> ${directUrl}`)
