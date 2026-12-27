#!/usr/bin/env node
/**
 * 回响 Windows 客户端实测脚本（通过 WebView2 远程调试端口 CDP）。
 *
 * 用法：
 *   node scripts/verify-cdp.mjs [--exe <path>] [--port 9222] [--shot <png path>] [--skip-display] [--test-notification]
 *
 * 做的事：
 *   1. 以 HUIXIANG_DEBUG_PORT 启动打包后的 exe（Rust 侧会为 WebView2 打开远程调试端口）；
 *   2. 读取页面 location / title / body 文本，确认实际加载的是 ts.xinmouren.cn；
 *   3. 检查客户端注入标记 window.__HUIXIANG_CLIENT__、右键菜单拦截与 Ctrl+V 未被拦截；
 *   4. 检查桌面通知权限（--test-notification 时额外弹出并关闭一条测试通知）；
 *   5. 实测 navigator.mediaDevices.getUserMedia({audio:true})（麦克风权限）；
 *   6. 实测 navigator.mediaDevices.getDisplayMedia({video:true})（屏幕共享，默认带 8s 超时，--skip-display 跳过）；
 *   7. 用 Page.captureScreenshot 保存页面截图；
 *   8. 结束进程。
 */
import { spawn, spawnSync } from 'node:child_process'
import { mkdirSync, writeFileSync, existsSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

const args = process.argv.slice(2)
function arg(name, fallback) {
  const i = args.indexOf(`--${name}`)
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback
}
const port = Number(arg('port', '9222'))
const exe = resolve(arg('exe', 'src-tauri/target/release/huixiang-win.exe'))
const shot = resolve(arg('shot', 'docs/verification/app-home.png'))
const skipDisplay = args.includes('--skip-display')
const skipLaunch = args.includes('--no-launch')
const testNotification = args.includes('--test-notification')

if (!existsSync(exe)) {
  console.error(`找不到 exe: ${exe}`)
  process.exit(1)
}

let child = null
if (!skipLaunch) {
  child = spawn(exe, [], {
    env: {
      ...process.env,
      HUIXIANG_DEBUG_PORT: String(port),
    },
    stdio: 'ignore',
    detached: false,
  })
  child.on('exit', (code) => console.log(`[app] 进程退出 code=${code}`))
}

async function fetchJson(path, tries = 40) {
  let lastErr = null
  for (let i = 0; i < tries; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}${path}`)
      if (res.ok) return await res.json()
    } catch (e) {
      lastErr = e
    }
    await sleep(500)
  }
  throw new Error(`CDP ${path} 不可用: ${lastErr?.message ?? 'timeout'}`)
}

class Cdp {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl)
    this.id = 0
    this.pending = new Map()
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener('open', () => resolve())
      this.ws.addEventListener('error', (e) => reject(new Error(`CDP WebSocket 错误: ${e?.message ?? e}`)))
    })
    this.ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString('utf8'))
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id)
        this.pending.delete(msg.id)
        if (msg.error) reject(new Error(`${msg.error.message} (${msg.error.code})`))
        else resolve(msg.result)
      }
    })
  }
  async send(method, params = {}) {
    await this.ready
    const id = ++this.id
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.ws.send(JSON.stringify({ id, method, params }))
    })
  }
  async evaluate(expression, timeoutMs = 30000) {
    const result = await Promise.race([
      this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }),
      sleep(timeoutMs).then(() => { throw new Error(`evaluate 超时 ${timeoutMs}ms`) }),
    ])
    if (result.exceptionDetails) {
      throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text ?? 'evaluate 异常')
    }
    return result.result?.value
  }
  close() {
    try { this.ws.close() } catch {}
  }
}

let cdp = null
let exitCode = 0
try {
  await fetchJson('/json/version')
  let page = null
  for (let i = 0; i < 60 && !page; i++) {
    const targets = await fetchJson('/json/list')
    page = targets.find((t) => t.type === 'page' && /ts\.xinmouren\.cn/.test(t.url)) ?? null
    if (!page) await sleep(500)
  }
  if (!page) {
    const targets = await fetchJson('/json/list')
    console.error('未找到回响页面 target，当前 targets:')
    for (const t of targets) console.error(` - ${t.type} ${t.url}`)
    throw new Error('页面未加载到 ts.xinmouren.cn')
  }
  console.log(`[cdp] target url = ${page.url}`)

  cdp = new Cdp(page.webSocketDebuggerUrl)
  await cdp.send('Runtime.enable')
  await cdp.send('Page.enable')

  // 等 SPA 渲染出内容
  let info = null
  for (let i = 0; i < 40; i++) {
    info = await cdp.evaluate(`(() => ({
      href: location.href,
      origin: location.origin,
      title: document.title,
      readyState: document.readyState,
      bodyText: (document.body?.innerText ?? '').slice(0, 300),
      clientMarker: window.__HUIXIANG_CLIENT__ ?? null,
      tauriInternals: typeof window.__TAURI_INTERNALS__,
      hasGetUserMedia: !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia),
      hasGetDisplayMedia: !!(navigator.mediaDevices && navigator.mediaDevices.getDisplayMedia),
      ua: navigator.userAgent
    }))()`)
    if (info.readyState === 'complete' && info.bodyText.trim().length > 0) break
    await sleep(500)
  }
  console.log('[page]', JSON.stringify(info, null, 2))

  const contextMenu = await cdp.evaluate(`(() => {
    const ev = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, view: window });
    const target = document.body ?? document.documentElement;
    const dispatchResult = target.dispatchEvent(ev);
    const input = document.createElement('input');
    input.type = 'text';
    document.body.appendChild(input);
    const keyEv = new KeyboardEvent('keydown', { key: 'v', code: 'KeyV', ctrlKey: true, bubbles: true, cancelable: true });
    const keyDispatchResult = input.dispatchEvent(keyEv);
    input.remove();
    return {
      contextMenuDefaultPrevented: ev.defaultPrevented,
      contextMenuDispatchResult: dispatchResult,
      ctrlVDefaultPrevented: keyEv.defaultPrevented,
      ctrlVDispatchResult: keyDispatchResult
    };
  })()`)
  console.log('[contextmenu+paste]', JSON.stringify(contextMenu))

  const notify = await cdp.evaluate(`(async () => {
    if (!('Notification' in window)) return { supported: false };
    const before = Notification.permission;
    let requested = before;
    if (before === 'default') {
      try {
        requested = await Notification.requestPermission();
      } catch (e) {
        requested = 'error: ' + e.name + ': ' + e.message;
      }
    }
    return { supported: true, before, requested, after: Notification.permission };
  })()`)
  console.log('[notification]', JSON.stringify(notify))
  if (testNotification) {
    const shown = await cdp.evaluate(`(() => {
      if (!('Notification' in window) || Notification.permission !== 'granted') return { shown: false, reason: 'permission=' + (typeof Notification === 'undefined' ? 'unsupported' : Notification.permission) };
      try {
        const note = new Notification('回响客户端通知测试', { body: '如果你看到这条通知，说明桌面通知可用' });
        setTimeout(() => { try { note.close(); } catch {} }, 3000);
        return { shown: true };
      } catch (e) {
        return { shown: false, reason: e.name + ': ' + e.message };
      }
    })()`)
    console.log('[notification-test]', JSON.stringify(shown))
  }

  const devices = await cdp.evaluate(`navigator.mediaDevices.enumerateDevices().then(ds => ds.map(d => ({ kind: d.kind, label: d.label })))`)
  console.log('[devices]', JSON.stringify(devices))

  const mic = await cdp.evaluate(`Promise.race([
    navigator.mediaDevices.getUserMedia({ audio: true }).then(stream => {
      const track = stream.getAudioTracks()[0]
      const out = { ok: true, audioTracks: stream.getAudioTracks().length, label: track ? track.label : null, settings: track && track.getSettings ? track.getSettings() : null }
      stream.getTracks().forEach(t => t.stop())
      return out
    }).catch(e => ({ ok: false, name: e.name, message: e.message })),
    new Promise(r => setTimeout(() => r({ ok: false, timeout: true }), 12000))
  ])`)
  console.log('[microphone]', JSON.stringify(mic))

  if (!skipDisplay) {
    const display = await cdp.evaluate(`Promise.race([
      navigator.mediaDevices.getDisplayMedia({ video: true }).then(stream => {
        const track = stream.getVideoTracks()[0]
        const out = { ok: true, videoTracks: stream.getVideoTracks().length, label: track ? track.label : null, settings: track && track.getSettings ? track.getSettings() : null }
        stream.getTracks().forEach(t => t.stop())
        return out
      }).catch(e => ({ ok: false, name: e.name, message: e.message })),
      new Promise(r => setTimeout(() => r({ ok: false, timeout: true, note: '8 秒内未返回，可能弹出了选择器或挂起' }), 8000))
    ])`)
    console.log('[displayCapture]', JSON.stringify(display))
    const afterDisplay = await cdp
      .evaluate(`({ href: location.href, title: document.title, readyState: document.readyState })`, 5000)
      .catch((e) => ({ error: String(e) }))
    console.log('[after-display-liveness]', JSON.stringify(afterDisplay))
  }

  // 截图
  const shotRes = await cdp.send('Page.captureScreenshot', { format: 'png' })
  mkdirSync(dirname(shot), { recursive: true })
  writeFileSync(shot, Buffer.from(shotRes.data, 'base64'))
  console.log(`[shot] ${shot} (${Buffer.byteLength(Buffer.from(shotRes.data, 'base64'))} bytes)`)
} catch (e) {
  console.error('[error]', e?.stack ?? e)
  exitCode = 1
} finally {
  if (cdp) cdp.close()
  if (child && child.pid) {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' })
  }
  process.exit(exitCode)
}
