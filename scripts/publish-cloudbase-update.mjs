#!/usr/bin/env node
/**
 * 把 Tauri updater 的 latest.json 与安装包上传到 CloudBase 云存储（第二个更新源，下载优先走它）。
 *
 * 背景：客户端 updater 的 endpoints 数组把 CloudBase 的 latest.json 放在第一位，
 * GitHub Release 的 latest.json 作为兜底。这里把“CloudBase 版”的 latest.json 里
 * 每个平台的 url 改写成 CloudBase 的公开对象 URL，再和安装包一起上传。
 *
 * 用法：node scripts/publish-cloudbase-update.mjs <latest.json> <安装包 exe 路径> <版本号>
 * 环境变量：CLOUDBASE_ENV_ID（必填）、CLOUDBASE_API_KEY（必填，GitHub Secrets 注入）、
 *           CLOUDBASE_BUCKET（默认 huixiang-updates）
 * 公开 URL 格式：https://<envId>.api.tcloudbasegateway.com/v1/storages/object/<bucket>/<objectName>
 */
import fs from 'node:fs'
import path from 'node:path'

const [file, exePath, version] = process.argv.slice(2)
const envId = process.env.CLOUDBASE_ENV_ID
const apiKey = process.env.CLOUDBASE_API_KEY
const bucket = process.env.CLOUDBASE_BUCKET || 'huixiang-updates'

function fail(message) {
  console.error(`[publish-cloudbase-update] ${message}`)
  process.exit(1)
}

if (!file || !exePath || !version) {
  fail('用法: node scripts/publish-cloudbase-update.mjs <latest.json> <exe路径> <版本号>')
}
if (!envId) fail('缺少环境变量 CLOUDBASE_ENV_ID')
if (!apiKey) fail('缺少环境变量 CLOUDBASE_API_KEY')

const exeName = path.basename(exePath)
const exeObject = `updates/v${version}/${exeName}`
const latestObject = 'updates/latest.json'
const origin = `https://${envId}.api.tcloudbasegateway.com`
const objectUrl = (name) => `${origin}/v1/storages/object/${bucket}/${name}`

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
if (String(data.version) !== String(version)) {
  fail(`latest.json version=${data.version} 与参数 ${version} 不一致`)
}

const exeUrl = objectUrl(exeObject)
for (const key of Object.keys(data.platforms)) {
  const platform = data.platforms[key]
  if (!platform || typeof platform !== 'object') fail(`platforms.${key} 不是对象`)
  if (typeof platform.signature !== 'string' || platform.signature.length === 0) {
    fail(`platforms.${key}.signature 缺失，拒绝改写`)
  }
  platform.url = exeUrl
}
fs.writeFileSync(file, `${JSON.stringify(data, null, 2)}\n`, 'utf8')

async function putObject(name, body, contentType) {
  const res = await fetch(objectUrl(name), {
    method: 'PUT',
    headers: { Authorization: `Bearer ${apiKey}`, 'Content-Type': contentType },
    body,
  })
  if (!res.ok) {
    fail(`上传 ${name} 失败: HTTP ${res.status} ${await res.text()}`)
  }
  console.log(`[publish-cloudbase-update] 已上传 ${name}`)
}

await putObject(exeObject, fs.readFileSync(exePath), 'application/octet-stream')
await putObject(latestObject, fs.readFileSync(file), 'application/json')

// 公开 URL 匿名可读校验（bucket 为 public）。
const verify = await fetch(objectUrl(latestObject))
if (!verify.ok) fail(`公开校验失败: latest.json HTTP ${verify.status}`)
const verified = await verify.json()
if (String(verified.version) !== String(version)) fail('公开校验失败: version 不一致')
console.log(`[publish-cloudbase-update] 公开校验通过: ${exeUrl}`)
