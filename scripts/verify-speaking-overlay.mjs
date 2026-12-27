#!/usr/bin/env node
/**
 * 回响 Windows 客户端「说话头像浮窗」实测脚本。
 *
 * 用法：
 *   node scripts/verify-speaking-overlay.mjs [--exe <path>] [--port 9222] [--no-launch]
 *
 * 做的事：
 *   1. 以 HUIXIANG_DEBUG_PORT 启动打包后的 exe，通过 CDP 确认主页面加载的是 ts.xinmouren.cn；
 *   2. 在真实网页 DOM 中注入 `.sh-member.talking`（`.sh-member-name` + 头像 img），
 *      让网页侧的注入脚本 → IPC `set_speaking_users` → 浮窗显示全链路真实跑通；
 *   3. 用 Win32 探针确认浮窗窗口：可见/隐藏、左侧边缘垂直居中、置顶、跳过任务栏、
 *      不抢焦点、分层透明、鼠标穿透（WS_EX_TRANSPARENT），并抓取浮窗截图；
 *   4. 注入 7 个说话人（应只显示 5 个），再移除说话类（浮窗应隐藏）；
 *   5. 结束进程。
 *
 * 不会移动鼠标/键盘；测试窗口会短暂出现在桌面上，请在无人值守的验证环境运行。
 */
import { spawn, spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, rmSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { setTimeout as sleep } from 'node:timers/promises'

const here = dirname(fileURLToPath(import.meta.url))
const clientRoot = resolve(here, '..')
const args = process.argv.slice(2)
function arg(name, fallback) {
  const i = args.indexOf(`--${name}`)
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback
}
const port = Number(arg('port', '9222'))
const exe = resolve(arg('exe', resolve(clientRoot, 'src-tauri/target/release/huixiang.exe')))
const shotTwo = resolve(arg('shot', resolve(clientRoot, 'docs/verification/speaking-overlay.png')))
const shotFive = resolve(arg('shot5', resolve(clientRoot, 'docs/verification/speaking-overlay-5.png')))
const dataDir = resolve(arg('data-dir', resolve(clientRoot, '.tmp/webview-speaking-profile')))
const skipLaunch = args.includes('--no-launch')
const probePs1 = resolve(here, 'win-overlay-probe.ps1')
const OVERLAY_TITLE_B64 = Buffer.from('回响说话浮窗', 'utf8').toString('base64')

if (!existsSync(exe)) {
  console.error(`找不到 exe: ${exe}`)
  process.exit(1)
}

let child = null
let pid = arg('pid', '')
if (!skipLaunch) {
  // 独立 WebView2 用户数据目录：不触碰已安装实例的登录态/数据，也避免与正在运行的实例共用同一份目录。
  rmSync(dataDir, { recursive: true, force: true })
  child = spawn(exe, [], {
    env: {
      ...process.env,
      HUIXIANG_DEBUG_PORT: String(port),
      HUIXIANG_WEBVIEW_DATA_DIR: dataDir,
    },
    stdio: 'ignore',
    detached: false,
  })
  pid = String(child.pid)
  child.on('exit', (code) => console.log(`[app] 进程退出 code=${code}`))
}
if (!pid) {
  console.error('缺少 --pid 或 --exe 启动')
  process.exit(1)
}

const checks = []
function check(name, ok, detail) {
  checks.push({ name, ok: !!ok, detail })
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${name}${detail === undefined ? '' : `: ${JSON.stringify(detail)}`}`)
}

function probe(outFile = '') {
  const psArgs = [
    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', probePs1,
    '-ProcessId', String(pid), '-TitleB64', OVERLAY_TITLE_B64,
  ]
  if (outFile) psArgs.push('-OutFile', outFile)
  const res = spawnSync('powershell.exe', psArgs, { encoding: 'utf8', timeout: 30000 })
  if (res.error) throw res.error
  if (res.status !== 0) throw new Error(`win-overlay-probe 失败: ${res.stderr || res.stdout}`)
  const lines = res.stdout.trim().split(/\r?\n/).filter(Boolean)
  return JSON.parse(lines[lines.length - 1])
}

async function waitFor(label, predicate, timeoutMs = 10000) {
  const started = Date.now()
  let last = null
  while (Date.now() - started < timeoutMs) {
    last = probe()
    if (predicate(last)) return last
    await sleep(250)
  }
  throw new Error(`等待超时 ${label}: ${JSON.stringify(last)}`)
}

async function fetchJson(path, tries = 60) {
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
    this.ready = new Promise((resolveReady, rejectReady) => {
      this.ws.addEventListener('open', () => resolveReady())
      this.ws.addEventListener('error', (e) => rejectReady(new Error(`CDP WebSocket 错误: ${e?.message ?? e}`)))
    })
    this.ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString('utf8'))
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve: res, reject: rej } = this.pending.get(msg.id)
        this.pending.delete(msg.id)
        if (msg.error) rej(new Error(`${msg.error.message} (${msg.error.code})`))
        else res(msg.result)
      }
    })
  }
  async send(method, params = {}) {
    await this.ready
    const id = ++this.id
    return new Promise((resolveRes, rejectRej) => {
      this.pending.set(id, { resolve: resolveRes, reject: rejectRej })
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

function injectMembers(count) {
  return `(() => {
    let host = document.getElementById('__hx_test_speaking_host');
    if (!host) {
      host = document.createElement('div');
      host.id = '__hx_test_speaking_host';
      host.style.cssText = 'position:fixed;left:-9999px;top:0;width:1px;height:1px;overflow:hidden';
      document.body.appendChild(host);
    }
    host.textContent = '';
    for (let i = 0; i < ${count}; i++) {
      const row = document.createElement('div');
      row.className = 'sh-member talking';
      if (i % 2 === 0) {
        const img = document.createElement('img');
        img.src = 'https://ts.xinmouren.cn/icons/icon-192.png';
        row.appendChild(img);
      } else {
        const img = document.createElement('img');
        row.appendChild(img);
      }
      const name = document.createElement('span');
      name.className = 'sh-member-name';
      name.textContent = '头像浮窗功能测试' + (i + 1);
      row.appendChild(name);
      host.appendChild(row);
    }
    return document.querySelectorAll('.sh-member.talking').length;
  })()`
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
  if (!page) throw new Error('页面未加载到 ts.xinmouren.cn')
  console.log(`[cdp] target url = ${page.url}`)

  cdp = new Cdp(page.webSocketDebuggerUrl)
  await cdp.send('Runtime.enable')

  let info = null
  for (let i = 0; i < 40; i++) {
    info = await cdp.evaluate(`(() => ({
      href: location.href,
      origin: location.origin,
      title: document.title,
      readyState: document.readyState,
      hasInternals: typeof window.__TAURI_INTERNALS__,
      hasBridge: !!window.__huixiangSpeakingBridgeStarted,
      bodyText: (document.body?.innerText ?? '').slice(0, 120)
    }))()`)
    if (info.readyState === 'complete' && info.hasBridge) break
    await sleep(500)
  }
  console.log('[page]', JSON.stringify(info))
  check('页面为 ts.xinmouren.cn 且注入脚本已运行', /^https:\/\/ts\.xinmouren\.cn/.test(info.href) && info.hasBridge, info.href)

  // 初始状态：浮窗窗口已创建但隐藏。
  const initial = await waitFor('浮窗窗口创建', (s) => s.found, 20000)
  check('初始无说话人时浮窗隐藏', initial.visible === false, { visible: initial.visible, rect: initial.rect, flags: initial.flags })

  // 直接调用一次 IPC，确认远程能力允许（返回 ok）。
  const invokeResult = await cdp.evaluate(
    `window.__TAURI_INTERNALS__.invoke('set_speaking_users', { users: [] }).then(() => 'ok', (e) => 'err:' + String(e))`
  )
  check('远程网站在白名单内可调用 set_speaking_users', invokeResult === 'ok', invokeResult)

  const foregroundBefore = probe().foreground

  // 注入 2 个说话人（1 个真实头像 + 1 个无头像走首字母色块）。
  const talking2 = await cdp.evaluate(injectMembers(2))
  const shown2 = await waitFor('浮窗显示 2 个说话人', (s) => s.visible === true, 10000)
  mkdirSync(dirname(shotTwo), { recursive: true })
  const shotState2 = probe(shotTwo)
  console.log('[overlay-2]', JSON.stringify(shotState2))
  check('注入说话类后浮窗显示', shown2.visible === true)
  check('浮窗置顶 + 跳过任务栏 + 不抢焦点 + 分层透明 + 鼠标穿透',
    !!shotState2.flags &&
      shotState2.flags.topmost === true &&
      shotState2.flags.toolwindow === true &&
      shotState2.flags.noactivate === true &&
      shotState2.flags.layered === true &&
      shotState2.flags.transparent === true,
    shotState2.flags)
  // 用户可能同时在切换窗口，所以断言「前台不是浮窗」而不是「前台句柄完全不变」；
  // probe 读到的 foreground 若是覆盖我们自有窗口之外的任何窗口都说明浮窗没抢焦点。
  check('浮窗不抢焦点（前台不是浮窗窗口）', shotState2.foreground !== shotState2.hwnd, {
    foreground: shotState2.foreground, overlay: shotState2.hwnd, before: foregroundBefore,
  })
  const r = shotState2.rect
  const m = shotState2.monitor
  if (r && m) {
    const leftGap = r.left - m.left
    const centerY = r.top + r.height / 2
    const monitorCenterY = m.top + m.height / 2
    const scale = Math.round((r.width / 208) * 4) / 4 || 1
    check('浮窗贴屏幕左侧边缘（约 10px 逻辑间距，随 DPI 缩放）', Math.abs(leftGap - 10 * scale) <= 1, {
      leftGap, scale, rect: r, monitor: m,
    })
    check('浮窗垂直居中', Math.abs(centerY - monitorCenterY) <= 2, {
      centerY, monitorCenterY,
    })
    check('浮窗尺寸 208x380（逻辑，随 DPI 缩放）', r.width === Math.round(208 * scale) && r.height === Math.round(380 * scale), {
      width: r.width, height: r.height, scale,
    })
  }
  check('浮窗截图已保存（2 人）', shotState2.shotSaved === true, shotState2.shotError ?? undefined)
  if (shotState2.windowFromPoint) {
    check('鼠标穿透：浮窗中心点命中不是浮窗自身', shotState2.windowFromPoint.isOverlay === false, shotState2.windowFromPoint)
  }

  // 注入 7 个说话人：脚本最多上报 5 个。
  const talking7 = await cdp.evaluate(injectMembers(7))
  await sleep(1200)
  const shotState7 = probe(shotFive)
  console.log('[overlay-7]', JSON.stringify(shotState7))
  check('页面存在 7 个 talking 成员', talking7 === 7, talking7)
  check('浮窗截图已保存（应只显示 5 人）', shotState7.shotSaved === true, shotState7.shotError ?? undefined)

  // 移除说话类：浮窗应隐藏。
  await cdp.evaluate(`(() => { const host = document.getElementById('__hx_test_speaking_host'); if (host) host.remove(); return document.querySelectorAll('.sh-member.talking').length; })()`)
  const hidden = await waitFor('无人说话后浮窗隐藏', (s) => s.visible === false, 10000)
  check('移除说话类后浮窗隐藏', hidden.visible === false)
  const finalState = probe()
  check('全程未抢焦点（前台不是浮窗窗口）', finalState.foreground !== finalState.hwnd, {
    foreground: finalState.foreground, overlay: finalState.hwnd, before: foregroundBefore,
  })

  const failed = checks.filter((c) => !c.ok)
  console.log(`\n[summary] ${checks.length - failed.length}/${checks.length} 项通过`)
  if (failed.length) exitCode = 1
} catch (e) {
  console.error('[error]', e?.stack ?? e)
  exitCode = 1
} finally {
  if (cdp) cdp.close()
  if (child && child.pid) {
    spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' })
  } else if (skipLaunch && pid) {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' })
  }
}
process.exit(exitCode)
