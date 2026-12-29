import { useEffect, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import GlyphMoundVoiceInput from "./GlyphMoundVoiceInput"

function App() {
  const [state, setState] = useState("idle")
  const [phrase, setPhrase] = useState("")
  const [notice, setNotice] = useState("")
  const [stage, setStage] = useState("connecting")
  const [connection, setConnection] = useState("connecting")
  const [agent, setAgent] = useState("agy")
  const [mode, setMode] = useState("run")
  const streamText = useRef("")
  const recorder = useRef(null)
  const [draft, setDraft] = useState("")
  const [editing, setEditing] = useState(false)
  const inputRef = useRef(null)
  const meter = useRef({ value: 0 })

  function display(text) {
    const [first, ...rest] = text.trim().split(/\r?\n/)
    setPhrase(first.slice(0, 512))
    setNotice([first.slice(512), ...rest].join("\n").trim())
  }

  useEffect(() => window.lucius.listen(({ stage, delta, error, mode, agent: activeAgent }) => {
    if (activeAgent) setAgent(activeAgent)
    if (mode) setMode(mode)
    if (stage) setStage(stage)
    if (["ready", "offline", "connecting"].includes(stage)) setConnection(stage)
    else if (activeAgent) setConnection("ready")
    if (error) setNotice(error)
    if (delta) {
      streamText.current = (streamText.current + delta).slice(0, 65536)
      display(streamText.current)
    }
  }), [])

  async function send(input) {
    streamText.current = ""
    setEditing(false)
    setState("stopping")
    setNotice("")
    setPhrase("")
    setStage(typeof input === "string" ? "text" : "sending")
    try {
      const { answer, error } = await window.lucius.send(input)
      if (error) setNotice(error)
      else display(answer)
    } catch {
      setNotice("Failed to send command. Try again.")
    } finally {
      setState("idle")
      setStage(previous => ["sending", "recognizing", "text"].includes(previous) ? connection : previous)
    }
  }

  useEffect(() => {
    function cancel(event) {
      if (event.key !== "Escape" || event.repeat) return
      if (state === "stopping") window.lucius.stop()
      if (state === "listening") {
        const active = recorder.current
        recorder.current = null
        meter.current.value = 0
        if (active?.state === "recording") active.stop()
        setState("idle")
      }
    }
    window.addEventListener("keydown", cancel)
    return () => window.removeEventListener("keydown", cancel)
  }, [state])

  async function toggle() {
    if (state === "stopping") return window.lucius.stop()
    if (state === "listening") {
      if (recorder.current?.state === "recording") recorder.current.stop()
      return
    }
    if (state !== "idle") return
    streamText.current = ""
    setState("starting")
    setNotice("")
    setPhrase("")
    let stream, context
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: {
        autoGainControl: true, channelCount: 1
      } })
      context = new AudioContext()
      await context.resume()
      const analyser = context.createAnalyser()
      context.createMediaStreamSource(stream).connect(analyser)
      const samples = new Float32Array(analyser.fftSize)
      let peak = 0
      let voiced = 0, lastVoice = 0
      function measure() {
        analyser.getFloatTimeDomainData(samples)
        const rms = Math.sqrt(samples.reduce((sum, x) => sum + x*x, 0) / samples.length)
        peak = Math.max(peak, rms)
        if (rms > Math.max(0.004, Math.min(0.02, peak * 0.1))) {
          voiced++
          lastVoice = performance.now()
        } else if (voiced >= 5 && performance.now() - lastVoice > 800 && mic.state === "recording") {
          setState("stopping")
          mic.stop()
        }
        meter.current.value = Math.max(0, 1 + Math.log10(rms) / 3)
      }
      const mic = recorder.current = new MediaRecorder(stream, {
        mimeType: "audio/webm;codecs=opus", audioBitsPerSecond: 24000
      })
      const timer = setTimeout(() => {
        if (mic.state === "recording") mic.stop()
      }, 40000)
      const chunks = []
      let monitor
      mic.ondataavailable = event => chunks.push(event.data)
      mic.onstop = async () => {
        clearTimeout(timer)
        clearInterval(monitor)
        context.close()
        stream.getTracks().forEach(track => track.stop())
        if (recorder.current !== mic) return
        recorder.current = null
        meter.current.value = 0
        if (peak < 0.001) {
          setNotice("Voice too quiet. Check your mic and try again.")
          setState("idle")
          return
        }
        await send(new Uint8Array(await new Blob(chunks).arrayBuffer()))
      }
      mic.start()
      monitor = setInterval(measure, 40)
      setState("listening")
    } catch {
      context?.close()
      stream?.getTracks().forEach(track => track.stop())
      setNotice("Microphone unavailable. Check mic permissions.")
      setState("idle")
    }
  }

  const progress = {
    recognizing: "Transcribing locally…",
    sending: "Preparing audio…",
    connecting: "Connecting to daemon…",
    ready: "Sending command…",
    text: "Sending…",
    starting: "Starting agent…",
    initializing: "Connecting to agent…",
    opening: "Opening session…",
    resuming: "Resuming session…",
    loading: "Loading session…",
    prompting: "Processing command…",
    observing: "Reading screen…",
    checking: "Checking desktop action…",
    settling: "Checking result…",
    working: "Controlling desktop…",
    paused: "Waiting for a new command",
    editing: "Waiting for your input",
    reviewing: "Waiting for your review",
    terminated: "Ready for a new command",
    cancelling: "Stopping command…",
    offline: "Daemon offline"
  }[stage] || "Processing…"

  const showInlineInput = state === "idle" && (editing || draft.length > 0 || (!phrase && !notice))

  return <>
    <GlyphMoundVoiceInput height={136} autoPlay={false}
      phrase={showInlineInput ? "" : phrase}
      response={showInlineInput ? "" : notice}
      session={state} onToggle={toggle} meter={meter}
      placeholder={state === "starting" ? "Preparing mic…" : ""}
      listeningLabel="Listening…" />
    {state === "idle" && !showInlineInput && (
      <div className="reply-hit" title="Click to type a new command" onClick={() => {
        setEditing(true)
        setPhrase("")
        setNotice("")
        requestAnimationFrame(() => inputRef.current?.focus())
      }} />
    )}
    {state === "idle" && (
      <input ref={inputRef} className={showInlineInput ? "inline-prompt" : "inline-prompt sr-idle"}
        aria-label="Type a command" placeholder="Type a command or tap mic…" maxLength={2000}
        value={draft}
        onFocus={() => {
          if (phrase || notice) {
            setEditing(true)
            setPhrase("")
            setNotice("")
          }
        }}
        onBlur={() => { if (!draft) setEditing(false) }}
        onChange={e => {
          setEditing(true)
          setPhrase("")
          setNotice("")
          setDraft(e.target.value)
        }}
        onKeyDown={e => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing && draft.trim()) {
            const text = draft.trim()
            setDraft("")
            setEditing(false)
            send(text)
          } else if (e.key === "Escape") {
            setDraft("")
            setEditing(false)
            e.currentTarget.blur()
          }
        }} />
    )}
    <header title="Drag to move Lucius">
      <img className="logo" src="logo.png" alt="" draggable={false} />
      <strong>Lucius</strong>
      <span>{state === "listening" ? "Auto-send · Esc to cancel" :
        state === "stopping" && !phrase ? "" :
        stage === "ready" && state === "idle" ? `${agent} · ${mode} · Daemon ready` : progress}</span>
    </header>
    <button className="close" aria-label="Close Lucius" onClick={window.lucius.close}>×</button>
    {state === "stopping" && !phrase && <div role="status" className="progress">{progress}</div>}
  </>
}

createRoot(document.querySelector("main")).render(<App />)
