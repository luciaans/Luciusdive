const { app } = require('electron')
const assert = require('node:assert/strict')
const { PassThrough } = require('node:stream')
const { EventEmitter, once } = require('node:events')
const { setTimeout: wait } = require('node:timers/promises')
const fs = require('node:fs')
const path = require('node:path')
const childProcess = require('node:child_process')

app.commandLine.appendSwitch('use-fake-device-for-media-stream')
app.commandLine.appendSwitch('use-fake-ui-for-media-stream')
app.setPath('userData', fs.mkdtempSync(path.join(app.getPath('temp'), 'lucius-test-')))

let daemonRunning = false
let daemonStarts = 0
let daemonStops = 0
let sessionStops = 0
let sessionResumes = 0
let sessionState = 'ready'
let prompts = []
let activePhase = 'idle'
let transcript = 'Halo Lucius'
let speechStarts = 0
let replyMap = {
  'Halo Lucius': 'Halo juga dari DeskDive!',
  'buka kalkulator': 'Application opened',
  'lanjut': 'Siap.'
}

function makeChild() {
  return Object.assign(new EventEmitter(), {
    stdin: new PassThrough(),
    stdout: new PassThrough(),
    stderr: new PassThrough(),
    kill() { this.emit('close', 1) }
  })
}

const origExecFile = childProcess.execFile
childProcess.execFile = (bin, args, opts, done) => {
  if (typeof opts === 'function') done = opts
  if (args[0] === 'daemon' && args[1] === 'status') {
    if (!daemonRunning) return setImmediate(() => done(Object.assign(new Error('offline'), { code: 4 }), '', ''))
    const payload = JSON.stringify({
      status: {
        active_jobs: activePhase === 'idle' ? 0 : 1,
        settings: { mode: 'standard' },
        session: { state: activePhase === 'idle' || sessionState === 'paused' ? sessionState : 'running' },
        shell: { selected: 'agy', phase: activePhase }
      }
    })
    return setImmediate(() => done(null, payload, ''))
  }
  if (args[0] === 'daemon' && args[1] === 'stop') {
    daemonStops++
    daemonRunning = false
    return setImmediate(() => done(null, '', ''))
  }
  if (args[0] === 'session' && args[1] === 'stop') {
    sessionStops++
    return setTimeout(() => {
      sessionState = 'terminated'
      activePhase = 'idle'
      done(null, '', '')
    }, 120)
  }
  if (args[0] === 'session' && args[1] === 'resume') {
    sessionResumes++
    sessionState = 'ready'
    return setImmediate(() => done(null, '', ''))
  }
  return origExecFile(bin, args, opts, done)
}

childProcess.spawn = (bin, args, opts) => {
  const child = makeChild()
  if (args[0] === '-I' && args[1]?.endsWith('speech.py')) {
    speechStarts++
    setImmediate(() => child.stdout.write('ready\n'))
    child.stdin.on('data', () => {
      if (transcript === null) return setImmediate(() => child.emit('close', 1))
      setImmediate(() => child.stdout.write(JSON.stringify(transcript) + '\n'))
    })
    return child
  }
  if (args[0] === 'daemon' && args[1] === 'run') {
    daemonStarts++
    assert.ok(args.includes('--config'))
    assert.equal(opts.env.LUCIUS_WIDGET, '1')
    assert.equal(opts.env.LUCIUS_AGY_MODEL, process.env.LUCIUS_AGY_MODEL || 'gemini-4-neon-xhigh')
    setTimeout(() => { daemonRunning = true }, 50)
    return child
  }
  if (args[0] === 'run' && args[1] === '--text-only') {
    const promptIndex = args.indexOf('--prompt')
    assert.notEqual(promptIndex, -1)
    const prompt = args[promptIndex + 1]
    prompts.push(prompt)
    activePhase = 'prompting'
    if (prompt === 'tunggu lama') {
      return child
    }
    setTimeout(() => {
      activePhase = 'idle'
      if (prompt === 'gagal') {
        child.stderr.write('Lucius: Command failed\n')
        child.emit('close', 1)
      } else {
        child.stdout.write((replyMap[prompt] || 'OK') + '\n')
        child.emit('close', 0)
      }
    }, 150)
    return child
  }
  assert.fail('Unexpected spawn: ' + bin + ' ' + args.join(' '))
}

app.on('browser-window-created', async (_, win) => {
  win.setOpacity(0)
  const page = win.webContents
  page.setBackgroundThrottling(false)
  const run = js => page.executeJavaScript(js, true)
  async function until(js) {
    for (let i = 0; i < 60; i++) {
      if (await run(js)) return
      await wait(100)
    }
    assert.fail(js + ' | ' + await run('document.body.innerText'))
  }
  try {
    await once(page, 'did-finish-load')
    await until("document.querySelector('header')?.innerText.includes('agy · standard · Daemon ready')")
    assert.ok(await run("document.querySelector('header img.logo')?.complete && document.querySelector('header img.logo').naturalWidth > 0"))
    assert.equal(daemonStarts, 1)
    assert.ok(win.isAlwaysOnTop())
    assert.ok(win.getBounds().height <= 142)

    // 1. Text prompt flows directly to DeskDive daemon
    await run(`const field = document.querySelector('input')
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(field,'buka kalkulator')
      field.dispatchEvent(new Event('input',{bubbles:true}))`)
    await run("document.querySelector('input').dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true}))")
    await until("document.querySelector('footer')?.innerText.includes('Application opened')")
    await until("document.querySelector('p span')?.style.opacity === '1'")
    assert.equal(prompts[0], 'buka kalkulator')

    // 2. Error from DeskDive daemon surfaces cleanly
    const errRes = await run("window.lucius.send('gagal')")
    assert.equal(errRes.error, 'Command failed')

    assert.equal(await run("document.querySelector('aside')"), null)
    assert.equal(await run("typeof window.lucius.pause"), 'undefined')
    sessionState = 'paused'
    assert.match((await run("window.lucius.send('lanjut')")).answer, /Siap/)
    assert.equal(sessionResumes, 1)
    for (const state of ['editing','reviewing']) {
      sessionState = state
      const before = prompts.length
      assert.match((await run("window.lucius.send('lanjut')")).error, /tinjauan/)
      assert.equal(prompts.length, before)
      assert.equal(sessionResumes, 1)
    }
    sessionState = 'ready'
    await run("window.lucius.send('Eh cek, coba bukain aplikasi Discord dong.')")
    assert.equal(prompts.at(-1), 'buka discord')
    await run("window.lucius.send('jangan buka discord')")
    assert.equal(prompts.at(-1), 'jangan buka discord')
    // 3. Cancel stops DeskDive via `lucius session stop`.
    const pending = run("window.lucius.send('tunggu lama')")
    await wait(150)
    await run("window.lucius.stop()")
    const cancelled = await pending
    assert.equal(cancelled.error, 'Cancelled.')
    assert.ok(sessionStops >= 1)
    assert.equal(sessionState, 'terminated')
    assert.equal(sessionResumes, 1)

    // 3b. A new prompt resumes a terminated session.
    const resumesBefore = sessionResumes
    const afterResume = await run("window.lucius.send('lanjut')")
    assert.equal(afterResume.answer, 'lanjut\nSiap.')
    assert.equal(sessionResumes, resumesBefore + 1)

    // 4. Escape discards audio. Manual and automatic submission send exactly once.
    await run("AnalyserNode.prototype.getFloatTimeDomainData = samples => samples.fill(0); true")
    await run("document.querySelector('button').click()")
    await until("document.querySelector('header')?.innerText.includes('Auto-send')")
    assert.equal(await run("document.querySelector('meter')"), null)
    await wait(150)
    const previous = prompts.length
    await run("window.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape'}))")
    assert.equal(prompts.length, previous)
    await until("document.querySelector('button').ariaLabel === 'Start voice session'")

    if (fs.existsSync(path.resolve(__dirname, '../target/speech/Scripts/python.exe'))) {
      await run("let count = 0; AnalyserNode.prototype.getFloatTimeDomainData = samples => samples.fill(count++ < 8 ? 0.1 : 0); true")
      await run("document.querySelector('button').click()")
      await until("document.querySelector('footer')?.innerText.includes('Halo juga dari DeskDive!')")
      assert.ok(prompts.includes('Halo Lucius'))
      const before = prompts.length
      transcript = null
      const broken = await run("window.lucius.send(new Uint8Array([26,69,223,163]))")
      assert.match(broken.error, /dimulai ulang/)
      assert.equal(speechStarts, 2)
      transcript = 'Tolong buka kalkulator.'
      await run("AnalyserNode.prototype.getFloatTimeDomainData = samples => samples.fill(0.1); true")
      await run("document.querySelector('button').click()")
      await until("document.querySelector('button').ariaLabel === 'Send recording'")
      await wait(250)
      await run("document.querySelector('button').click()")
      await until("document.querySelector('footer')?.innerText.includes('Application opened')")
      assert.deepEqual(prompts.slice(before),['buka kalkulator'])
    }

    // 5. Closing widget stops the daemon we started
    const closed = once(win, 'closed')
    win.close()
    await closed
    assert.equal(daemonStops, 1)
    console.log('Lucius UI-only DeskDive client OK')
    app.exit(0)
  } catch (error) {
    console.error(error)
    app.exit(1)
  }
})

require('./main.cjs')
