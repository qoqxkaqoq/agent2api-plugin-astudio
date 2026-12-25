// 端到端测试：直接加载 release Wasm 二进制，在 Node 中模拟 agent2api 宿主能力。
// 运行：cargo build --release --target wasm32-unknown-unknown && node scripts/test-wasm.mjs
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const wasmBytes = readFileSync(join(root, 'target/wasm32-unknown-unknown/release/astudio.wasm'))

const b64 = buf => Buffer.from(buf).toString('base64')
const unb64 = text => Buffer.from(text || '', 'base64')
const sse = (name, obj) => Buffer.from(`event: ${name}\ndata: ${JSON.stringify(obj)}\n\n`, 'utf8')
const jsonReply = (status, obj, headers = {}) => ({
  status,
  headers: { 'content-type': 'application/json', ...headers },
  chunks: [Buffer.from(JSON.stringify(obj), 'utf8')],
})
const streamReply = chunks => ({
  status: 200,
  headers: { 'content-type': 'text/event-stream' },
  chunks: chunks.map(c => (Buffer.isBuffer(c) ? c : Buffer.from(c, 'utf8'))),
})

function jwtFor(uid) {
  const header = Buffer.from(JSON.stringify({ alg: 'HS256', typ: 'JWT' })).toString('base64url')
  const payload = Buffer.from(JSON.stringify({ uid, sub: uid, iat: 1700000000, exp: 1900000000 })).toString('base64url')
  return `${header}.${payload}.sigpart`
}

// 固定时刻：2026-12-24 08:00:00 北京时间（UTC 00:00）。
const FIXED_NOW = Date.parse('2026-12-24T08:00:00+08:00')

async function makeHost(options = {}) {
  const platform = options.platform || 'win'
  const record = options.record || null
  const states = new Map()
  const handles = new Map()
  const hostCalls = []
  const requests = []
  const streamChunks = []
  let streamHeadStatus = null
  let handleSeq = 0
  let randomSeq = 1
  let converterSeq = 0
  const nowRef = { value: FIXED_NOW }
  const httpRouter = options.http

  const replyBox = { data: Buffer.alloc(0) }

  function stateKey(p) {
    return `${p.scope || 'account'}:${p.key}`
  }

  function onHost(method, p) {
    hostCalls.push({ method, params: p })
    switch (method) {
      case 'clock.now': return nowRef.value
      case 'clock.sleep': return null
      case 'random.bytes': {
        const len = p.length || 24
        const buf = Buffer.alloc(len)
        for (let i = 0; i < len; i++) buf[i] = (randomSeq * 31 + i * 17) & 0xff
        randomSeq += 1
        return b64(buf)
      }
      case 'runtime.platform': return platform
      case 'account.get':
        if (!record) throw Object.assign(new Error('无当前账号'), { code: 'no_account' })
        return JSON.parse(JSON.stringify(record))
      case 'lock.acquire': return `lock-${hostCalls.length}`
      case 'lock.release': return null
      case 'state.get': {
        const entry = states.get(stateKey(p))
        if (!entry) return { revision: 0, schema: p.schema || 1, value: null, compatible: true }
        return { revision: entry.revision, schema: p.schema || 1, value: entry.value, compatible: true }
      }
      case 'state.compare_exchange': {
        const key = stateKey(p)
        const cur = states.get(key) || { revision: 0, value: null }
        if (cur.revision !== p.revision) return { updated: false }
        states.set(key, { revision: cur.revision + 1, value: p.value })
        return { updated: true }
      }
      case 'catalog.get': return options.catalog || { models: [], meta: { remote: false, refreshed_at: 0 } }
      case 'native.call': {
        assert.equal(p.helper, 'desktop.credentials.astudio.v1')
        assert.equal(p.operation, 'read')
        return options.nativeCredentials || { credentials: {} }
      }
      case 'protocol.request': {
        const tools = Array.isArray(p.body.tools)
          ? p.body.tools.map(t => {
              if (t && t.function) {
                const f = { type: 'function', name: t.function.name, parameters: t.function.parameters || { type: 'object', properties: {} } }
                if (t.function.strict !== undefined) f.strict = t.function.strict
                return f
              }
              return t
            })
          : undefined
        return { ...p.body, ...(tools ? { tools } : {}), model: p.model, stream: true }
      }
      case 'protocol.open': return { id: `conv-${++converterSeq}` }
      case 'protocol.close': return null
      case 'protocol.push': {
        const incoming = unb64(p.data).toString('utf8')
        let out = ''
        for (const block of incoming.split(/\r?\n\r?\n/)) {
          const line = block.split(/\r?\n/).find(l => l.startsWith('data:'))
          if (!line) continue
          const payload = line.slice(5).trim()
          if (payload === '[DONE]') continue
          let ev
          try { ev = JSON.parse(payload) } catch { continue }
          if (ev.type === 'response.output_text.delta' && ev.delta) {
            out += `data: ${JSON.stringify({ id: 'c1', object: 'chat.completion.chunk', choices: [{ index: 0, delta: { content: ev.delta } }] })}\n\n`
          } else if (ev.type === 'response.reasoning_text.delta' && ev.delta) {
            out += `data: ${JSON.stringify({ id: 'c1', object: 'chat.completion.chunk', choices: [{ index: 0, delta: { reasoning_content: ev.delta } }] })}\n\n`
          } else if (ev.type === 'response.completed') {
            out += `data: ${JSON.stringify({ id: 'c1', object: 'chat.completion.chunk', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`
          }
        }
        if (p.finish) out += 'data: [DONE]\n\n'
        return { data: b64(Buffer.from(out, 'utf8')) }
      }
      case 'stream.head': streamHeadStatus = p.status; return null
      case 'stream.chunk': streamChunks.push(unb64(p.data)); return null
      case 'stream.event': streamChunks.push(Buffer.from(`data: ${JSON.stringify(p.data)}\n\n`)); return null
      case 'http.open': {
        const bodyText = p.body ? unb64(p.body).toString('utf8') : null
        const parsedBody = bodyText && (() => { try { return JSON.parse(bodyText) } catch { return null } })()
        const req = { method: p.method, url: p.url, headers: p.headers || {}, rawBody: bodyText, body: parsedBody, timeoutMs: p.timeout_ms, seq: requests.length }
        requests.push(req)
        const result = httpRouter ? awaitableHttp(httpRouter, req) : { status: 599, headers: {}, chunks: [] }
        const id = `http-${++handleSeq}`
        handles.set(id, { status: result.status, headers: result.headers || {}, chunks: [...(result.chunks || [])] })
        return { id, status: result.status, headers: result.headers || {} }
      }
      case 'http.read': {
        const handle = handles.get(p.id)
        if (!handle || handle.chunks.length === 0) return { done: true, data: '' }
        return { done: false, data: b64(handle.chunks.shift()) }
      }
      default:
        throw new Error(`测试宿主未实现的调用：${method}`)
    }
  }

  function awaitableHttp(fn, req) {
    return fn(req)
  }

  let exportsRef = null
  const imports = {
    agent2api: {
      call(ptr, len) {
        try {
          const mem = new Uint8Array(exportsRef.memory.buffer)
          const input = JSON.parse(new TextDecoder().decode(mem.subarray(ptr, ptr + len)))
          let out
          try {
            out = { result: onHost(input.method, input.params || {}) }
          } catch (err) {
            out = { error: { message: err.message || String(err), code: err.code || 'mock_error' } }
          }
          replyBox.data = Buffer.from(JSON.stringify(out), 'utf8')
          return replyBox.data.length
        } catch (err) {
          replyBox.data = Buffer.from(JSON.stringify({ error: { message: `宿主模拟异常: ${err.message}` } }), 'utf8')
          return replyBox.data.length
        }
      },
      read(ptr, cap) {
        const bytes = replyBox.data
        assert.ok(bytes.length <= cap, `host read capacity ${cap} < ${bytes.length}`)
        new Uint8Array(exportsRef.memory.buffer, ptr, bytes.length).set(bytes)
        return bytes.length
      },
    },
  }

  const instance = new WebAssembly.Instance(new WebAssembly.Module(wasmBytes), imports)
  exportsRef = instance.exports
  const enc = new TextEncoder()
  const dec = new TextDecoder()

  function rawCall(method, params) {
    const payload = enc.encode(JSON.stringify({ method, params }))
    const ptr = exportsRef.a2a_alloc(payload.length)
    new Uint8Array(exportsRef.memory.buffer, ptr, payload.length).set(payload)
    const packed = BigInt.asUintN(64, exportsRef.a2a_call(ptr, payload.length))
    const len = Number(packed >> 32n)
    const outPtr = Number(packed & 0xffffffffn)
    const text = dec.decode(new Uint8Array(exportsRef.memory.buffer, outPtr, len))
    return JSON.parse(text)
  }

  return {
    exports: exportsRef,
    nowRef,
    requests,
    hostCalls,
    streamChunks,
    get streamHeadStatus() { return streamHeadStatus },
    resetStream() { streamChunks.length = 0; streamHeadStatus = null },
    ok(method, params = {}) {
      const reply = rawCall(method, params)
      if (reply.error) throw new Error(`${method} 失败：${JSON.stringify(reply.error)}`)
      return reply.result
    },
    err(method, params = {}) {
      const reply = rawCall(method, params)
      if (!reply.error) throw new Error(`${method} 预期失败，实际成功：${JSON.stringify(reply.result)}`)
      return reply.error
    },
  }
}

function manualInputs(key, extra = {}) {
  return {
    source: {
      kind: 'manual',
      payload: {
        inputs: {
          modelBearerToken: key,
          uid: 'u-12345',
          sessionToken: 'web-sess-value-a1',
          accountId: 'u-12345',
          ssoSessionId: 'sso-cookie-val-b2',
          ...extra,
        },
      },
    },
  }
}

function makeRecord(host, params = manualInputs(jwtFor('u-12345'))) {
  const norm = host.ok('account.normalize', params)
  return {
    id: 'acc-1',
    provider: 'astudio',
    identity: norm.identity,
    desktop: norm.desktop,
    secret: norm.secret,
    public: { ...norm.public, enabled: true },
  }
}

const tests = []
const test = (name, fn) => tests.push([name, fn])

test('Wasm ABI、导出与无 WASI 导入检查', async () => {
  const mod = new WebAssembly.Module(wasmBytes)
  for (const imp of WebAssembly.Module.imports(mod)) assert.equal(imp.module, 'agent2api')
  const host = await makeHost()
  assert.equal(host.exports.a2a_abi_version(), 1)
  assert.equal(host.exports.a2a_message_limit(), 128 * 1024 * 1024)
  assert.equal(host.ok('ping'), true)
  const info = host.ok('provider.info')
  assert.equal(info.id, 'astudio')
  assert.equal(info.default_models.length, 12)
  const init = host.ok('init')
  assert.equal(init.length, 1)

  const methods = host.ok('admin.action', { action: 'auth.methods', payload: { locale: 'zh-CN' }, provider: 'astudio' })
  assert.equal(methods.methods.length, 5)
  const paste = methods.methods.find(m => m.methodIndex === 2)
  assert.ok(paste.prompts.some(p => p.key === 'modelBearerToken'))
  const jsonImport = methods.methods.find(m => m.methodIndex === 4)
  assert.ok(jsonImport.file, 'SDK dispatch 应为 credentialJson 自动附加文件导入声明')
})

test('本机桌面凭据经受控 helper 导入', async () => {
  const host = await makeHost({
    nativeCredentials: {
      credentials: {
        modelBearerToken: jwtFor('u-777'),
        key: jwtFor('u-777'),
        uid: 'u-777',
        token: 'desk-web-val-123',
        accountId: 'u-777',
        ssoSessionId: 'desk-sso-val-456',
      },
    },
  })
  const norm = host.ok('account.normalize', { source: { kind: 'desktop' }, name: '桌面账号' })
  assert.equal(norm.desktop, true)
  assert.equal(norm.secret.source, 'desktop')
  assert.equal(norm.public.desktop, true)
})

test('模型目录实时合并：补位不在原始目录出现的模型，下架/禁用 slug 不复活', async () => {
  const key = jwtFor('u-12345')
  const catalogModels = [
    { slug: 'astronclaw-auto', display_name: 'Auto', context_window: 262144, max_output_tokens: 32768 },
    { slug: 'spark-x2.6-4b', display_name: 'Spark-X2.6-Lite', context_window: 1048576, max_output_tokens: 110000, badge: { text: { en: 'Free' } } },
    { slug: 'zhipu/glm-5.4', display_name: 'GLM-5.4', supported_in_api: false },
    { slug: 'retired-model', visibility: 'hidden' },
  ]
  const bootstrapHttp = (req) => {
    const url = req.url;
    if (url.endsWith('/api/v1/model-manager/models')) {
      assert.equal(url, 'https://astudio-api.xf-yun.com/api/v1/model-manager/models')
      assert.equal(req.headers.clientVersion, '3.8.6')
      assert.equal(req.headers.studioVersion, '3.8.6')
      assert.equal(req.headers.clientType, '21')
      return jsonReply(200, { flag: true, code: 0, data: { models: catalogModels } })
    }
    throw new Error(`unexpected url ${url}`)
  }
  const base = await makeHost({ http: bootstrapHttp })
  const record = makeRecord(base, manualInputs(key, { modelBearerToken: key, accountId: '', sessionToken: '' }))
  const host = await makeHost({ record, http: bootstrapHttp })
  const res = host.ok('models.refresh', { force: true })
  assert.equal(res.refreshed, true, JSON.stringify(res))
  const ids = res.models.map(m => m.id)
  assert.ok(ids.includes('astronclaw-auto') && ids.includes('spark-x2.6-4b'))
  assert.ok(!ids.includes('zhipu/glm-5.4') && !ids.includes('retired-model'))
  assert.ok(ids.includes('xdeepseek-flash-in') && ids.includes('zhipu/glm-5.3') && ids.includes('moonshot/kimi-k2.8-preview'))
})

test('模型目录 401 报凭据失效，5xx 保留原目录不覆盖', async () => {
  const key = jwtFor('u-12345')
  const prevCatalog = { models: [{ id: 'keep-me', name: 'keep' }], meta: { remote: true, refreshed_at: 1 } }
  const base = await makeHost({ http: () => jsonReply(401, { error: 'bad' }) })
  const record = makeRecord(base, manualInputs(key, { accountId: '', sessionToken: '' }))
  const host401 = await makeHost({ record, catalog: prevCatalog, http: () => jsonReply(401, { error: 'bad' }) })
  assert.equal(host401.err('models.refresh', { force: true }).code, 'astudio_model_expired')

  const host500 = await makeHost({ record, catalog: prevCatalog, http: () => jsonReply(503, { desc: 'busy' }) })
  const out = host500.ok('models.refresh', { force: true })
  assert.equal(out.refreshed, false)
  assert.equal(out.models[0].id, 'keep-me')
})

test('签到：当日已有 GRANT 流水时零写请求，直接 done 并附流水实证', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  let writes = 0
  const host = await makeHost({
    record,
    http(req) {
      if (req.method !== 'GET') writes += 1
      if (req.url.includes('membership/plan-config')) return jsonReply(200, { flag: true, code: 0, data: { dailyLoginEnabled: true } })
      if (req.url.includes('points/details')) return jsonReply(200, { flag: true, code: 0, data: { items: [{ direction: 'CREDIT', operation: 'GRANT', reason: '每日登录赠送', amount: 100 }] } })
      if (req.url.includes('points/balance')) return jsonReply(200, { flag: true, code: 0, data: { sparkTotalBalance: 0 } })
      throw new Error(`意外请求：${req.method} ${req.url}`)
    },
  })
  const result = host.ok('checkin.claim')
  assert.equal(result.outcome, 'done')
  assert.equal(result.credit, '100')
  assert.match(result.message, /已发放，流水实证/)
  assert.equal(writes, 0)
  // 时间参数必须是北京 00:00:00 起的 URL 编码墙上时间
  const detailUrl = host.requests.find(r => r.url.includes('points/details')).url
  assert.match(detailUrl, /startTime=2026-12-24%2000%3A00%3A00/)
})

test('签到：仅 complete 精确的 DAILY_REWARD_DIALOG，并以随后出现的 GRANT 流水认定 claimed', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  let ledgerReads = 0
  const completes = []
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.includes('membership/plan-config')) return jsonReply(200, { flag: true, code: 0, data: { dailyLoginEnabled: true } })
      if (req.url.includes('client-popups/pending')) {
        return jsonReply(200, { flag: true, code: 0, data: [
          { componentType: 'DOWNLOAD_REWARD_DIALOG', popupId: 88, instanceKey: 'other-popup' },
          { componentType: 'DAILY_REWARD_DIALOG', popupId: 42, instanceKey: 'daily-inst-1' },
        ] })
      }
      if (req.url.includes('client-popups/complete')) {
        completes.push(req.body)
        assert.equal(req.headers.clientType, '21')
        assert.equal(req.headers.studioVersion, '3.8.6')
        assert.match(req.headers.cookie, /account_id=u-12345/)
        return jsonReply(200, { flag: true, code: 0, data: null })
      }
      if (req.url.includes('points/details')) {
        ledgerReads += 1
        // 前两次（首次判断 + 第1次轮询）为空，第三次轮询出现 GRANT
        const items = ledgerReads >= 3 ? [{ direction: 'CREDIT', operation: 'GRANT', reason: '每日登录赠送', amount: 200 }] : []
        return jsonReply(200, { flag: true, code: 0, data: { items } })
      }
      if (req.url.includes('points/balance')) return jsonReply(200, { flag: true, code: 0, data: { sparkTotalBalance: 0 } })
      throw new Error(`意外请求：${req.url}`)
    },
  })
  const result = host.ok('checkin.claim')
  assert.equal(result.outcome, 'claimed')
  assert.match(result.message, /本次领取，流水实证/)
  assert.equal(completes.length, 1)
  assert.deepEqual(Object.keys(completes[0]).sort(), ['instanceKey', 'popupId'])
  assert.deepEqual(completes[0], { popupId: 42, instanceKey: 'daily-inst-1' })
})

test('签到：complete 返回成功但流水未出现且弹窗已关时如实 failed，不冒充已签到', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  // 让 pending 首次返回每日弹窗、复核时返回空（模拟弹窗已消费但流水没记上）。
  let pendingCalls = 0
  const host2 = await makeHost({
    record,
    http(req) {
      if (req.url.includes('membership/plan-config')) return jsonReply(200, { flag: true, code: 0, data: { dailyLoginEnabled: true } })
      if (req.url.includes('client-popups/pending')) {
        pendingCalls += 1
        const data = pendingCalls === 1 ? [{ componentType: 'DAILY_REWARD_DIALOG', popupId: 7, instanceKey: 'inst-x' }] : []
        return jsonReply(200, { flag: true, code: 0, data })
      }
      if (req.url.includes('client-popups/complete')) return jsonReply(200, { flag: true, code: 0 })
      if (req.url.includes('points/details')) return jsonReply(200, { flag: true, code: 0, data: { items: [] } })
      throw new Error(`意外请求：${req.url}`)
    },
  })
  const result = host2.ok('checkin.claim')
  assert.equal(result.outcome, 'failed')
  assert.equal(result.credit, null)
  assert.match(result.message, /弹窗已关闭，但当日获得流水未出现/)
})

test('签到：无网页会话判 ineligible 且完全不发请求；会话失效错误透传给宿主', async () => {
  const key = jwtFor('u-12345')
  const base = await makeHost()
  const bareRecord = makeRecord(base, manualInputs(key, { sessionToken: '', accountId: '', ssoSessionId: '' }))
  let calls = 0
  const bareHost = await makeHost({ record: bareRecord, http() { calls += 1; return jsonReply(200, {}) } })
  const ineligible = bareHost.ok('checkin.claim')
  assert.equal(ineligible.outcome, 'ineligible')
  assert.equal(calls, 0)

  const sessionRecord = makeRecord(base)
  const expiredHost = await makeHost({
    record: sessionRecord,
    http: req => req.url.includes('plan-config')
      ? jsonReply(200, { flag: true, code: 0, data: { dailyLoginEnabled: true } })
      : jsonReply(401, { flag: false, code: 80000, desc: '请重新登录' }),
  })
  assert.equal(expiredHost.err('checkin.claim').code, 'astudio_session_expired')
})

test('用量：双积分池、星火到期剩余量推算、限免模型不圈入星火池；粘贴手填 uid 作为显示名', async () => {
  const base = await makeHost()
  const record = makeRecord(base, manualInputs(jwtFor('u-12345'), { uid: '我的备注名' }))
  const dayMs = 86_400_000
  const fmtCst = ms => {
    const d = new Date(ms + 8 * 3600 * 1000)
    return d.toISOString().slice(0, 19).replace('T', ' ')
  }
  const expireStr = fmtCst(FIXED_NOW + 3 * dayMs)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.includes('points/balance')) {
        return jsonReply(200, { flag: true, code: 0, data: { totalBalance: 1000, sparkTotalBalance: 80, activityBalance: 200, activityNextExpireTime: '2026-12-30 00:00:00' } })
      }
      if (req.url.includes('membership/me')) return jsonReply(200, { flag: true, code: 0, data: { planName: '标准版', uid: 'u-12345' } })
      if (req.url.includes('points/details')) {
        return jsonReply(200, { flag: true, code: 0, data: { items: [{ assetCode: 'SPARK_POINTS', amount: 200, expireTime: expireStr }] } })
      }
      throw new Error(`意外请求：${req.url}`)
    },
  })
  const report = host.ok('usage.query')
  assert.equal(report.plan, '标准版')
  assert.equal(report.user, '我的备注名')
  assert.equal(report.windows.length, 2)
  const general = report.windows.find(w => w.name === '通用积分')
  const spark = report.windows.find(w => w.name === '星火积分')
  assert.equal(general.balance, 1000)
  assert.equal(general.runsOut, 200)
  assert.equal(spark.balance, 80)
  assert.equal(spark.runsOut, 80)
  assert.ok(spark.models.includes('spark-x2.6'))
  assert.ok(!spark.models.includes('spark-x2.6-4b'))
  assert.equal(report.quotaSources.length, 2)
  assert.equal(report.available, 1000)
  assert.equal(report.wallets.length, 2)
  assert.ok(!('error' in report))
  assert.ok(general.expiresAt > 0 && general.expiresAmount === 200)
  assert.ok(spark.expiresAt > 0 && spark.expiresAmount === 80)
  assert.equal(report.subscription.planName, '标准版')
})

test('对话：计费迁移先行且失败不阻塞、带头与 uid 发 Responses、流内 NO_ORDER 转 429 且不提前发响应头', async () => {
  const key = jwtFor('u-99999')
  const base = await makeHost()
  const record = makeRecord(base, manualInputs(key, { accountId: '', sessionToken: '', ssoSessionId: '' }))
  let migrationCalls = 0
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) {
        assert.ok(req.url.startsWith('https://astudio-api.xf-yun.com/'), req.url)
        assert.equal(req.headers.clientVersion, '3.8.6')
        migrationCalls += 1
        assert.equal(req.body.user_id, 'u-99999')
        assert.ok(req.headers['Idempotency-Key'])
        assert.equal(req.headers.Authorization, `Bearer ${key}`)
        return jsonReply(503, { error: 'temporary' }) // 迁移失败也不能挡对话
      }
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        assert.equal(req.url, 'https://astudio-api.xf-yun.com/model-gateway/v1/responses')
        assert.equal(req.headers['clientType'], '21')
        assert.equal(req.headers['studioVersion'], '3.8.6')
        assert.equal(req.headers['clientVersion'], '3.8.6')
        assert.equal(req.body.user, 'u-99999')
        return streamReply([
          sse('response.created', { type: 'response.created', response: { id: 'r1', status: 'in_progress' } }),
          sse('response.failed', { type: 'response.failed', response: { id: 'r1', status: 'failed', error: { code: 'insufficient_quota', message: 'no valid authorization: the account lacks an active order, has insufficient quota, or the order is invalid' } } }),
        ])
      }
      throw new Error(`意外请求：${req.url}`)
    },
  })
  const error = host.err('conversation', { model: 'spark-x2.6', wire_model: 'spark-x2.6', body: { model: 'spark-x2.6', messages: [{ role: 'user', content: 'hi' }], user: 'wrong-uid' } })
  assert.equal(error.status, 429)
  assert.equal(error.code, 'insufficient_quota')
  assert.match(error.message, /no valid authorization/)
  assert.match(error.message, /Spark-X2.6-Lite/)
  assert.equal(host.streamHeadStatus, null)
  assert.equal(migrationCalls, 5) // 503 属于可重试状态，5s 预算内最多 5 次
  // 迁移失败已记录指纹：第二次对话不再重复跑迁移
  host.err('conversation', { model: 'spark-x2.6', wire_model: 'spark-x2.6', body: { model: 'spark-x2.6', messages: [] } })
  assert.equal(migrationCalls, 5)
  const modelPosts = host.requests.filter(r => r.url.endsWith('/model-gateway/v1/responses'))
  assert.equal(modelPosts.length, 2)
})

test('对话：正常 Responses 流转为 OpenAI Chat SSE 并完整收尾', async () => {
  const key = jwtFor('u-12345')
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) return jsonReply(200, { ok: true })
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        return streamReply([
          sse('response.created', { type: 'response.created', response: { id: 'r1', status: 'in_progress' } }),
          sse('response.output_text.delta', { type: 'response.output_text.delta', delta: '你好，' }),
          sse('response.output_text.delta', { type: 'response.output_text.delta', delta: 'AStudio' }),
          sse('response.completed', { type: 'response.completed', response: { id: 'r1', status: 'completed' } }),
        ])
      }
      throw new Error(`意外请求：${req.url}`)
    },
  })
  const result = host.ok('conversation', { wire_model: 'astronclaw-auto', body: { model: 'astronclaw-auto', messages: [{ role: 'user', content: 'hello' }] } })
  assert.equal(result, null)
  assert.equal(host.streamHeadStatus, 200)
  const outText = Buffer.concat(host.streamChunks).toString('utf8')
  assert.match(outText, /你好，/)
  assert.match(outText, /AStudio/)
  assert.match(outText, /data: \[DONE\]/)
})

test('用量：仅有模型凭据无网页会话时返回 usage_not_configured 错误，不再返回空 windows 冒充无数据', async () => {
  const key = jwtFor('u-12345')
  const base = await makeHost()
  const record = makeRecord(base, manualInputs(key, { accountId: '', sessionToken: '', ssoSessionId: '' }))
  const host = await makeHost({
    record,
    http: req => req.url.endsWith('/api/v1/model-manager/models')
      ? jsonReply(200, { flag: true, code: 0, data: { models: [{ slug: 'astronclaw-auto' }] } })
      : jsonReply(404, {})
  })
  const error = host.err('usage.query')
  assert.equal(error.code, 'usage_not_configured')
  assert.equal(error.status, 400)
  assert.match(error.message, /网页会话/)
})

test('用量：points/balance 业务失败时返回具体原因 Err，不返回空 windows', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.includes('points/balance')) return jsonReply(200, { flag: false, code: 12345, desc: '参数错误示例' })
      if (req.url.includes('membership/me')) return jsonReply(200, { flag: true, code: 0, data: { planName: '体验版' } })
      throw new Error('unexpected ' + req.url)
    },
  })
  const error = host.err('usage.query')
  assert.match(error.message, /积分余额读取失败/)
  assert.match(error.message, /参数错误示例/)
})

test('用量：membership 非失效失败不塌方，写入 warnings 而不写顶层 error', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.includes('points/balance')) return jsonReply(200, { flag: true, code: 0, data: { totalBalance: 520 } })
      if (req.url.includes('membership/me')) return jsonReply(503, { flag: false, code: 50300, desc: '服务繁忙' })
      if (req.url.includes('points/details')) return jsonReply(200, { flag: true, code: 0, data: { items: [] } })
      throw new Error('unexpected ' + req.url)
    },
  })
  const report = host.ok('usage.query')
  assert.equal(report.available, 520)
  assert.equal(report.windows.length, 1)
  assert.ok(!('error' in report))
  assert.equal(report.warnings.length, 1)
})

test('对话：上游 HTTP 400 返回真实错误说明时透传给宿主，不被固定兜底文案盖掉', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) return jsonReply(200, { ok: true })
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        return jsonReply(400, { error: { message: 'Unsupported value for reasoning.effort on target model', type: 'invalid_request_error' } })
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  const error = host.err('conversation', { wire_model: 'zhipu/glm-5.3-flash', body: { model: 'zhipu/glm-5.3-flash', messages: [{ role: 'user', content: 'hi' }], reasoning_effort: 'max' } })
  assert.equal(error.status, 400)
  assert.match(error.message, /Unsupported value for reasoning\.effort/)
  assert.notEqual(error.message, 'AStudio 未接受本次请求，请检查账号或请求参数')
})

test('对话：客户端未指定 strict 时出站工具不被强塞 strict:false', async () => {
  const base = await makeHost()
  const record = makeRecord(base)
  let upstreamTools = null
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) return jsonReply(200, { ok: true })
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        upstreamTools = req.body.tools
        return streamReply([
          sse('response.completed', { type: 'response.completed', response: { id: 'r1', status: 'completed' } }),
        ])
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  host.ok('conversation', {
    wire_model: 'zhipu/glm-5.3-flash',
    body: {
      model: 'zhipu/glm-5.3-flash',
      messages: [{ role: 'user', content: 'hi' }],
      tools: [{ type: 'function', function: { name: 'get_weather', parameters: { type: 'object' } } }],
    },
  })
  assert.ok(Array.isArray(upstreamTools) && upstreamTools.length === 1)
  assert.equal(upstreamTools[0].type, 'function')
  assert.ok(!('strict' in upstreamTools[0]), JSON.stringify(upstreamTools[0]))
})

test('模型凭据签发：纯网页会话走 3.8.6 auth/bearer-token 换模型 JWT（401 不回退，非会话错误回退旧配置）', async () => {
  const freshJwt = jwtFor('u-bearer-1')
  let bearerCalls = 0
  let legacyCalls = 0
  const base = await makeHost()
  const sessionOnly = manualInputs('', { modelBearerToken: '', sessionToken: 'web-tok-1', accountId: 'acc-web-1' })

  const okHost = await makeHost({
    http(req) {
      if (req.url === 'https://agent.xfyun.cn/xingchen-studio/auth/bearer-token') {
        bearerCalls += 1
        assert.equal(req.method, 'POST')
        assert.equal(req.headers.studioVersion, '3.8.6')
        assert.equal(req.headers.clientVersion, '3.8.6')
        assert.equal(req.headers.clientType, '21')
        assert.ok(req.headers.cookie && req.headers.cookie.length > 0)
        return jsonReply(200, { flag: true, code: 0, data: { modelBearerToken: freshJwt } })
      }
      if (req.url.includes('bot/models/configs')) {
        legacyCalls += 1
        return jsonReply(200, { flag: true, code: 0, data: [{ api_key: 'legacy-api-key', is_current: true }] })
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  const norm = okHost.ok('account.normalize', sessionOnly)
  assert.equal(norm.secret.key, freshJwt)
  assert.equal(bearerCalls, 1)
  assert.equal(legacyCalls, 0)

  // 会话失效（401）必须直接报错，不能回退拿旧 api_key
  const authHost = await makeHost({
    http(req) {
      if (req.url.includes('auth/bearer-token')) return jsonReply(401, { flag: false, code: 80000, desc: '请重新登录' })
      if (req.url.includes('bot/models/configs')) legacyCalls += 1
      return jsonReply(500, {})
    },
  })
  const err401 = authHost.err('account.normalize', sessionOnly)
  assert.equal(err401.status, 401)
  assert.equal(legacyCalls, 0)

  // 非会话类失败（如 503）回退到官方旧 bot/models/configs 兜底
  const fallbackHost = await makeHost({
    http(req) {
      if (req.url.includes('auth/bearer-token')) return jsonReply(503, { flag: false, code: 50300, desc: 'busy' })
      if (req.url.includes('bot/models/configs')) {
        legacyCalls += 1
        return jsonReply(200, { flag: true, code: 0, data: [{ api_key: 'legacy-api-key-fallback', is_current: true }] })
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  const fb = fallbackHost.ok('account.normalize', sessionOnly)
  assert.equal(fb.secret.key, 'legacy-api-key-fallback')
  assert.equal(legacyCalls, 1)
})

test('对话：存量非 JWT 老 api_key 自动用网页会话换发模型 JWT 并缓存，网关请求发往新域名', async () => {
  const base = await makeHost()
  const record = makeRecord(base, manualInputs('legacy-non-jwt-api-key'))
  const freshJwt = jwtFor('u-legacy-heal')
  let bearerCalls = 0
  const chatAuths = []
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.includes('auth/bearer-token')) {
        bearerCalls += 1
        return jsonReply(200, { flag: true, code: 0, data: { modelBearerToken: freshJwt } })
      }
      if (req.url.endsWith('/billing-migration/api/migration/start')) {
        assert.ok(req.url.startsWith('https://astudio-api.xf-yun.com/'))
        return jsonReply(200, { ok: true })
      }
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        assert.equal(req.url, 'https://astudio-api.xf-yun.com/model-gateway/v1/responses')
        assert.equal(req.headers['clientVersion'], '3.8.6')
        chatAuths.push(req.headers.authorization)
        return streamReply([
          sse('response.created', { type: 'response.created', response: { id: 'r1', status: 'in_progress' } }),
          sse('response.output_text.delta', { type: 'response.output_text.delta', delta: 'ok' }),
          sse('response.completed', { type: 'response.completed', response: { id: 'r1', status: 'completed' } }),
        ])
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  for (let i = 0; i < 2; i += 1) {
    host.resetStream()
    host.ok('conversation', { wire_model: 'astronclaw-auto', body: { model: 'astronclaw-auto', messages: [{ role: 'user', content: 'hi' }] } })
    assert.match(Buffer.concat(host.streamChunks).toString('utf8'), /ok/)
  }
  assert.equal(bearerCalls, 1, '第二次对话应命中 state.v1 缓存的模型 JWT')
  assert.deepEqual(chatAuths, [`Bearer ${freshJwt}`, `Bearer ${freshJwt}`])
})


test('对话：SSE event 行携带类型 + 流中无类型控制帧/ping 心跳不中断，正常完成输出', async () => {
  const key = jwtFor('u-12345')
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) return jsonReply(200, { ok: true })
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        const raw = [
          'event: response.created\ndata: {"response":{"id":"r1","status":"in_progress"}}\n\n',
          'data: {"type":"response.in_progress"}\n\n',
          'event: response.output_text.delta\ndata: {"delta":"前半段"}\n\n',
          'data: {"heartbeat":true}\n\n',
          'data: ping\n\n',
          'data: {}\n\n',
          'data: {"type":"response.output_text.delta","delta":"后半段","item_id":"it-1","output_index":0}\n\n',
          'event: response.completed\ndata: {"response":{"id":"r1","status":"completed","output":[]}}\n\n',
        ].join('')
        return streamReply([Buffer.from(raw, 'utf8')])
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  host.ok('conversation', { wire_model: 'astronclaw-auto', body: { model: 'astronclaw-auto', messages: [{ role: 'user', content: 'hi' }] } })
  const text = Buffer.concat(host.streamChunks).toString('utf8')
  assert.match(text, /前半段/)
  assert.match(text, /后半段/)
  assert.match(text, /data: \[DONE\]/)
})

test('对话：流里全是无法识别的无类型帧且无终态时，EOF 如实报错并附跳过帧字段摘要', async () => {
  const key = jwtFor('u-12345')
  const base = await makeHost()
  const record = makeRecord(base)
  const host = await makeHost({
    record,
    http(req) {
      if (req.url.endsWith('/billing-migration/api/migration/start')) return jsonReply(200, { ok: true })
      if (req.url.endsWith('/model-gateway/v1/responses')) {
        return streamReply([
          'data: {"type":"response.created","response":{"id":"r1"}}\n\n',
          'data: {"weird_control":1}\n\n',
          'data: {"weird_control":2}\n\n',
        ].map(x => Buffer.from(x, 'utf8')))
      }
      throw new Error('unexpected ' + req.url)
    },
  })
  const err = host.err('conversation', { wire_model: 'astronclaw-auto', body: { model: 'astronclaw-auto', messages: [{ role: 'user', content: 'hi' }] } })
  assert.equal(err.status, 502)
  assert.match(err.message, /完整Responses结束事件前中断/)
  assert.match(err.message, /weird_control/)
})

let failed = 0
for (const [name, fn] of tests) {
  try {
    await fn()
    console.log(`✓ ${name}`)
  } catch (err) {
    failed += 1
    console.error(`✗ ${name}\n  ${err.stack || err.message}`)
  }
}
console.log(`\nWasm 端到端测试：${tests.length - failed}/${tests.length} 通过`)
process.exit(failed ? 1 : 0)
