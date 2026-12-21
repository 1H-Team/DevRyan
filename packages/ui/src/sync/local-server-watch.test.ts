import { describe, expect, test } from "bun:test"
import { LOCAL_SERVER_PROBE_INTERVAL_MS, createLocalServerWatch, probeLocalServer, type LocalServerAnswer } from "./local-server-watch"

/** A watch on a clock the test moves: `awake(n)` runs n probe intervals, `sleep(ms)` stops every timer for that long. */
const harness = (local = true) => {
  let now = 1_000_000
  let timer: { at: number; run: () => void } | null = null
  let answer: LocalServerAnswer = "refused"
  let probes = 0
  const states: boolean[] = []
  const watch = createLocalServerWatch({
    isLocal: () => local,
    probe: () => { probes += 1; return Promise.resolve(answer) },
    onChange: (stopped) => { states.push(stopped) },
    now: () => now,
    schedule: (run, ms) => { const mine = { at: now + ms, run }; timer = mine; return () => { if (timer === mine) timer = null } },
  })
  const settle = async () => { for (let index = 0; index < 5; index += 1) await Promise.resolve() }
  return {
    watch,
    states,
    probes: () => probes,
    answers: (next: LocalServerAnswer) => { answer = next },
    awake: async (intervals: number) => {
      for (let index = 0; index < intervals; index += 1) {
        const due: { at: number; run: () => void } | null = timer
        if (!due) return
        timer = null
        now = Math.max(now, (due as { at: number }).at)
        ;(due as { run: () => void }).run()
        await settle()
      }
    },
    sleep: (ms: number) => { now += ms },
  }
}

describe("the local server has stopped", () => {
  test("is said once the server keeps refusing connections, and goes away by itself when it answers", async () => {
    const { watch, states, awake, answers } = harness()
    watch.setDisconnected(true)
    await awake(4)
    expect(states).toEqual([])
    await awake(1)
    expect(states).toEqual([true])
    await awake(3)
    expect(states).toEqual([true])
    answers("answered")
    await awake(1)
    expect(states).toEqual([true, false])
  })

  test("goes away when the connection comes back, and probing ends", async () => {
    const { watch, states, awake, probes } = harness()
    watch.setDisconnected(true)
    await awake(5)
    watch.setDisconnected(false)
    expect(states).toEqual([true, false])
    const before = probes()
    await awake(5)
    expect(probes()).toBe(before)
  })

  test("is never said to a phone or tunnel client, which is not even probed", async () => {
    const { watch, states, awake, probes } = harness(false)
    watch.setDisconnected(true)
    await awake(50)
    expect(states).toEqual([])
    expect(probes()).toBe(0)
  })

  test("is not said while the server answers but the connection is down, however long", async () => {
    const { watch, states, awake, answers } = harness()
    answers("answered")
    watch.setDisconnected(true)
    await awake(50)
    expect(states).toEqual([])
  })

  test("is not said of a server that is only slow: a probe without an answer proves nothing", async () => {
    const { watch, states, awake, answers } = harness()
    watch.setDisconnected(true)
    await awake(4)
    answers("unknown")
    await awake(1)
    answers("refused")
    await awake(4)
    expect(states).toEqual([])
  })

  test("is not said after a sleep: refusals from before it do not count, even through short wakes", async () => {
    const { watch, states, awake, sleep, answers } = harness()
    watch.setDisconnected(true)
    for (let wake = 0; wake < 6; wake += 1) {
      await awake(4)
      sleep(10 * 60_000)
    }
    expect(states).toEqual([])
    answers("answered")
    await awake(5)
    expect(states).toEqual([])
  })

  test("starts counting again at a system resume the clock does not show", async () => {
    const { watch, states, awake } = harness()
    watch.setDisconnected(true)
    await awake(4)
    watch.resumed()
    await awake(4)
    expect(states).toEqual([])
    await awake(1)
    expect(states).toEqual([true])
  })

  test("ignores a probe that ends after the connection came back", async () => {
    const states: boolean[] = []
    let finish: (answer: LocalServerAnswer) => void = () => {}
    const runs: Array<() => void> = []
    const watch = createLocalServerWatch({ isLocal: () => true, onChange: (stopped) => { states.push(stopped) }, now: () => 0,
      probe: () => new Promise((resolve) => { finish = resolve }), schedule: (run) => { runs.push(run); return () => {} } })
    watch.setDisconnected(true)
    runs[0]()
    watch.setDisconnected(false)
    finish("refused")
    await Promise.resolve()
    await Promise.resolve()
    expect(runs).toHaveLength(1)
    expect(states).toEqual([])
  })

  test("takes about ten seconds", () => {
    expect(LOCAL_SERVER_PROBE_INTERVAL_MS * 5).toBe(10_000)
  })
})

test("only a failed connection is a refusal: any HTTP answer is an answer, a timeout is neither", async () => {
  const probe = (fetchImpl: () => Promise<Response>) => probeLocalServer(fetchImpl)
  expect(await probe(async () => new Response("{}", { status: 200 }))).toBe("answered")
  expect(await probe(async () => new Response("", { status: 503 }))).toBe("answered")
  expect(await probe(async () => { throw new TypeError("Failed to fetch") })).toBe("refused")
  expect(await probe(async () => { throw new DOMException("timed out", "TimeoutError") })).toBe("unknown")
})
