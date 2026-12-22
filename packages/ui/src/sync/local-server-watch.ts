/**
 * Tells "the local DevRyan server has stopped" from every other loss of the
 * event stream. The server ends when its edge does and nothing restarts it, so
 * a page it served would otherwise wait for a reconnection that never comes.
 *
 * Only a page of the local server is watched (`isLocal`): there the network
 * plays no part, so a refused connection means nothing listens any more. While
 * the stream is down the server is probed every two seconds; the server is
 * said to have stopped after five refusals in a row. Any HTTP answer clears
 * that, and a probe without an answer or a time in which no timer ran (sleep,
 * a hidden window) starts the count again.
 */
export type LocalServerAnswer = "answered" | "refused" | "unknown"

export const LOCAL_SERVER_PROBE_INTERVAL_MS = 2_000
const PROBE_TIMEOUT_MS = 3_000
const REFUSALS_BEFORE_STOPPED = 5
// The longest a probe and its interval take while the machine is awake.
const AWAKE_GAP_MS = 2 * (LOCAL_SERVER_PROBE_INTERVAL_MS + PROBE_TIMEOUT_MS)

export type LocalServerWatchInput = {
  isLocal: () => boolean
  probe: () => Promise<LocalServerAnswer>
  onChange: (stopped: boolean) => void
  now?: () => number
  /** Runs `run` once after `ms`; returns its cancellation. */
  schedule?: (run: () => void, ms: number) => () => void
}

/** Any HTTP answer proves a listener; `fetch` rejects with a TypeError when no connection could be made. */
export const probeLocalServer = async (
  fetchImpl: (input: string, init: RequestInit) => Promise<Response> = (input, init) => globalThis.fetch(input, init),
): Promise<LocalServerAnswer> => {
  try {
    await fetchImpl("/health", { method: "GET", cache: "no-store", signal: AbortSignal.timeout(PROBE_TIMEOUT_MS) })
    return "answered"
  } catch (error) {
    return error instanceof TypeError ? "refused" : "unknown"
  }
}

export function createLocalServerWatch({
  isLocal,
  probe,
  onChange,
  now = () => Date.now(),
  schedule = (run, ms) => { const timer = setTimeout(run, ms); return () => clearTimeout(timer) },
}: LocalServerWatchInput) {
  let watching = false
  let stopped = false
  let refusals = 0
  let lastProbeAt = 0
  // Ends the round a late probe belongs to.
  let round = 0
  let cancel: (() => void) | null = null

  const setStopped = (next: boolean) => {
    if (stopped === next) return
    stopped = next
    onChange(next)
  }

  const next = () => {
    const mine = round
    cancel = schedule(() => {
      void probe().then((answer) => {
        if (mine !== round) return
        const at = now()
        if (at - lastProbeAt > AWAKE_GAP_MS) refusals = 0
        lastProbeAt = at
        refusals = answer === "refused" ? refusals + 1 : 0
        if (answer === "answered") setStopped(false)
        else if (refusals >= REFUSALS_BEFORE_STOPPED) setStopped(true)
        next()
      })
    }, LOCAL_SERVER_PROBE_INTERVAL_MS)
  }

  const setDisconnected = (disconnected: boolean) => {
    const watch = disconnected && isLocal()
    if (watch === watching) return
    watching = watch
    round += 1
    cancel?.()
    cancel = null
    refusals = 0
    if (watch) {
      lastProbeAt = now()
      next()
    } else setStopped(false)
  }

  return {
    setDisconnected,
    /** The machine woke: what was refused before proves nothing now. */
    resumed: () => { refusals = 0 },
    stop: () => setDisconnected(false),
  }
}
