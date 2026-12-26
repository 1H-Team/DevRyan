import { describe, expect, test } from "bun:test"
import { continueRebase, createGitWorktree, generateCommitMessage, generateCommitMessageDraft, generatePullRequestDescription, getCommitFiles, getConflictDetails, getGitBranches, getGitDiff, getGitFileDiff, getGitLog, getGitStatus, getGitWorktreeBootstrapStatus, getPrimaryWorktreeRoot, gitFetch, gitPush, resolveGitApiBaseOrigin, retryGitWorktreeBootstrapOperation } from "./gitApiHttp"

type TestWindow = {
  location: { origin: string }
  __DEVRYAN_DESKTOP_SERVER__?: {
    origin: string
    opencodePort: number | null
    apiPrefix: string
    cliAvailable: boolean
  }
}

const originalWindow = globalThis.window
const originalFetch = globalThis.fetch

const setTestWindow = (windowValue: TestWindow): void => {
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: windowValue,
  })
}

const restoreGlobals = (): void => {
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: originalWindow,
  })
  globalThis.fetch = originalFetch
}

describe("gitApiHttp URL routing", () => {
  test("keeps model and fallback source across commit and PR HTTP responses",async()=>{
    try {
      setTestWindow({location:{origin:"http://127.0.0.1:5173"}})
      const attempt={tier:"session_model",model:"active/model",reason:null,durationMs:10}
      globalThis.fetch=(async()=>Response.json({title:"Draft",body:"Body",message:{subject:"fix: draft",highlights:[]},status:"complete",commits:[],
        source:"session_model",selectionMode:"active",model:"active/model",attempts:[attempt]})) as typeof fetch
      expect(await generatePullRequestDescription("/repo",{base:"main",head:"feature"})).toEqual({title:"Draft",body:"Body",source:"session_model",selectionMode:"active",model:"active/model",attempts:[attempt]})
      expect(await generateCommitMessage("/repo",{context:{branch:"main",tracking:null,scope:"staged-and-unstaged",stagedOnly:false,recentCommitSubjects:[],selectedFiles:[{path:"file",index:"M",workingDir:" "}]}}))
        .toEqual({subject:"fix: draft",highlights:[],source:"session_model",selectionMode:"active",model:"active/model"})
      expect(await generateCommitMessageDraft("/repo",{selectedFiles:["file"]})).toMatchObject({source:"session_model",selectionMode:"active",model:"active/model"})
    } finally { restoreGlobals() }
  })
  test("sends the CSRF marker when retrying a bootstrap operation", async () => {
    try {
      setTestWindow({ location: { origin: "http://127.0.0.1:5173" } })
      const requests: Array<{ input: RequestInfo | URL; init?: RequestInit }> = []
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
        requests.push({ input, init })
        return new Response(JSON.stringify({ status: "queued" }), { status: 200 })
      }) as typeof fetch

      await retryGitWorktreeBootstrapOperation("wt_retry")

      expect(String(requests[0]?.input)).toBe("/api/git/worktrees/operations/wt_retry/retry")
      expect(requests[0]?.init?.method).toBe("POST")
      expect(new Headers(requests[0]?.init?.headers).get("X-DevRyan-CSRF")).toBe("1")
    } finally {
      restoreGlobals()
    }
  })

  test("uses the Vite renderer origin in Electron dev so /api goes through the dev proxy", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
        __DEVRYAN_DESKTOP_SERVER__: {
          origin: "http://127.0.0.1:3901",
          opencodePort: null,
          apiPrefix: "/api",
          cliAvailable: true,
        },
      })
      const requestedUrls: string[] = []
      globalThis.fetch = (async (input: RequestInfo | URL) => {
        requestedUrls.push(String(input))
        return new Response(JSON.stringify({ status: "ready", error: null, updatedAt: 1 }), { status: 200 })
      }) as typeof fetch

      expect(resolveGitApiBaseOrigin()).toBe("http://127.0.0.1:5173")
      await getGitWorktreeBootstrapStatus("/Users/zoubair/Repositories/DevRyan")

      expect(requestedUrls).toEqual([
        "http://127.0.0.1:5173/api/git/worktrees/bootstrap-status?directory=%2FUsers%2Fzoubair%2FRepositories%2FDevRyan",
      ])
    } finally {
      restoreGlobals()
    }
  })

  test("sends remote=live for branch listings only when live mode is requested", async () => {
    try {
      setTestWindow({ location: { origin: "http://127.0.0.1:5173" } })
      const requestedUrls: string[] = []
      globalThis.fetch = (async (input: RequestInfo | URL) => {
        requestedUrls.push(String(input))
        return Response.json({ all: ["main"], current: "main", branches: {} })
      }) as typeof fetch

      await getGitBranches("/repo")
      await getGitBranches("/repo", {})
      await getGitBranches("/repo", { remote: "local" })
      expect(await getGitBranches("/repo", { remote: "live" })).toEqual({ all: ["main"], current: "main", branches: {} })

      expect(requestedUrls).toEqual([
        "http://127.0.0.1:5173/api/git/branches?directory=%2Frepo",
        "http://127.0.0.1:5173/api/git/branches?directory=%2Frepo",
        "http://127.0.0.1:5173/api/git/branches?directory=%2Frepo",
        "http://127.0.0.1:5173/api/git/branches?directory=%2Frepo&remote=live",
      ])
    } finally {
      restoreGlobals()
    }
  })

  test("uses the injected desktop origin when the renderer is served by the packaged local server", () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:57123" },
        __DEVRYAN_DESKTOP_SERVER__: {
          origin: "http://127.0.0.1:57123",
          opencodePort: null,
          apiPrefix: "/api",
          cliAvailable: true,
        },
      })

      expect(resolveGitApiBaseOrigin()).toBe("http://127.0.0.1:57123")
    } finally {
      restoreGlobals()
    }
  })

  test("uses git log JSON error messages when available", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      globalThis.fetch = (async () => (
        new Response(JSON.stringify({ error: "Base ref not found" }), {
          status: 400,
          statusText: "Bad Request",
          headers: { "content-type": "application/json" },
        })
      )) as typeof fetch

      let thrown: unknown = null
      try {
        await getGitLog("/repo", { from: "main" })
      } catch (error) {
        thrown = error
      }
      const message = thrown instanceof Error ? thrown.message : String(thrown)
      expect(message.includes("Base ref not found")).toBe(true)
    } finally {
      restoreGlobals()
    }
  })

  test("bypasses browser caching while preserving git log query parameters", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      const requests: Array<{ url: string; init?: RequestInit }> = []
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
        requests.push({ url: String(input), init })
        return new Response(JSON.stringify({ all: [], latest: null, total: 0 }), { status: 200 })
      }) as typeof fetch

      await getGitLog("/repo", {
        maxCount: 25,
        from: "main",
        to: "feature/history-refresh",
        file: "packages/ui/src/lib/gitApiHttp.ts",
      })

      expect(requests).toEqual([{
        url: "http://127.0.0.1:5173/api/git/log?directory=%2Frepo&maxCount=25&from=main&to=feature%2Fhistory-refresh&file=packages%2Fui%2Fsrc%2Flib%2FgitApiHttp.ts",
        init: { cache: "no-store" },
      }])
    } finally {
      restoreGlobals()
    }
  })

  test("preserves durable worktree operation details on create failure", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      const bootstrap = {
        operationId: "wt_failed",
        directory: "/repo-worktrees/failed",
        status: "failed",
        stage: "create_worktree",
      }
      globalThis.fetch = (async () => (
        new Response(JSON.stringify({
          error: "Failed to create git worktree",
          operationId: "wt_failed",
          bootstrap,
        }), {
          status: 500,
          headers: { "content-type": "application/json" },
        })
      )) as typeof fetch

      let thrown: unknown = null
      try {
        await createGitWorktree("/repo", {
          mode: "new",
          branchName: "feature",
          worktreeName: "feature",
        })
      } catch (error) {
        thrown = error
      }
      expect(thrown instanceof Error).toBe(true)
      if (!(thrown instanceof Error)) {
        throw new Error("Expected worktree creation to throw an Error")
      }
      const worktreeError = thrown as Error & {
        operationId?: string
        bootstrap?: typeof bootstrap
      }
      expect(worktreeError.message).toBe("Failed to create git worktree")
      expect(worktreeError.operationId).toBe("wt_failed")
      expect(worktreeError.bootstrap).toEqual(bootstrap)
    } finally {
      restoreGlobals()
    }
  })

  test("requests primary worktree roots through the Git route contract", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      const requestedUrls: string[] = []
      globalThis.fetch = (async (input: RequestInfo | URL) => {
        requestedUrls.push(String(input))
        return new Response(JSON.stringify({ root: "/repo" }), { status: 200 })
      }) as typeof fetch

      const root = await getPrimaryWorktreeRoot("/repo/worktree")
      expect(root).toBe("/repo")
      expect(requestedUrls).toEqual([
        "http://127.0.0.1:5173/api/git/worktree-root?directory=%2Frepo%2Fworktree",
      ])
    } finally {
      restoreGlobals()
    }
  })

  test("clears in-flight status requests after fetch invalidation", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      const directory = `/repo-${Date.now()}-${Math.random().toString(36).slice(2)}`
      const statusResponses: Array<(response: Response) => void> = []
      const requestedUrls: string[] = []
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input)
        requestedUrls.push(`${init?.method || "GET"} ${url}`)
        if (url.includes("/api/git/status")) {
          return await new Promise<Response>((resolve) => {
            statusResponses.push(resolve)
          })
        }
        if (url.includes("/api/git/fetch")) {
          return new Response(JSON.stringify({ success: true }), { status: 200 })
        }
        return new Response("not found", { status: 404 })
      }) as typeof fetch

      const firstStatus = getGitStatus(directory)
      await Promise.resolve()
      await gitFetch(directory, { remote: "origin" })
      const secondStatus = getGitStatus(directory)

      expect(requestedUrls.filter((url) => url.includes("/api/git/status"))).toHaveLength(2)

      statusResponses[0]?.(new Response(JSON.stringify({
        current: "main",
        tracking: "origin/main",
        ahead: 0,
        behind: 0,
        files: [],
        isClean: true,
      }), { status: 200 }))
      statusResponses[1]?.(new Response(JSON.stringify({
        current: "main",
        tracking: "origin/main",
        ahead: 1,
        behind: 0,
        files: [],
        isClean: true,
      }), { status: 200 }))

      const [, next] = await Promise.all([firstStatus, secondStatus])
      expect(next.ahead).toBe(1)
    } finally {
      restoreGlobals()
    }
  })

  test("forced status fetch bypasses in-flight requests and stale responses cannot repopulate the cache", async () => {
    try {
      setTestWindow({
        location: { origin: "http://127.0.0.1:5173" },
      })
      const directory = `/repo-${Date.now()}-${Math.random().toString(36).slice(2)}`
      const statusResponses: Array<(response: Response) => void> = []
      const requestedUrls: string[] = []
      globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input)
        requestedUrls.push(`${init?.method || "GET"} ${url}`)
        if (url.includes("/api/git/status")) {
          return await new Promise<Response>((resolve) => {
            statusResponses.push(resolve)
          })
        }
        return new Response("not found", { status: 404 })
      }) as typeof fetch

      const statusBody = (ahead: number) => JSON.stringify({
        current: "main",
        tracking: "origin/main",
        ahead,
        behind: 0,
        files: [],
        isClean: true,
      })

      const staleStatus = getGitStatus(directory)
      await Promise.resolve()
      const forcedStatus = getGitStatus(directory, { force: true })
      await Promise.resolve()

      expect(requestedUrls.filter((url) => url.includes("/api/git/status"))).toHaveLength(2)

      statusResponses[1]?.(new Response(statusBody(0), { status: 200 }))
      const forced = await forcedStatus
      expect(forced.ahead).toBe(0)

      statusResponses[0]?.(new Response(statusBody(1), { status: 200 }))
      const stale = await staleStatus
      expect(stale.ahead).toBe(1)

      const cachedAfter = await getGitStatus(directory)
      expect(cachedAfter.ahead).toBe(0)
      expect(requestedUrls.filter((url) => url.includes("/api/git/status"))).toHaveLength(2)
    } finally {
      restoreGlobals()
    }
  })
})


describe("gitPush errors", () => {
  test("preserves transport errors and makes only a push request", async () => {
    try {
      setTestWindow({ location: { origin: "http://127.0.0.1:5173" } })
      const calls: string[] = []
      globalThis.fetch = async (input) => {
        calls.push(String(input))
        return Response.json({ error: "Push failed: Authentication failed", code: "GIT_PUSH_FAILED", details: "fatal: Authentication failed" }, { status: 500 })
      }
      await expect(gitPush("/repo")).rejects.toMatchObject({
        message: "Push failed: Authentication failed", code: "GIT_PUSH_FAILED", details: "fatal: Authentication failed",
      })
      expect(calls).toEqual(["http://127.0.0.1:5173/api/git/push?directory=%2Frepo"])
    } finally { restoreGlobals() }
  })

  test("surfaces GIT_PUSH_HOOK_FAILED code and details from the JSON body", async () => {
    try {
      setTestWindow({ location: { origin: "http://127.0.0.1:5173" } })
      globalThis.fetch = (async () => new Response(JSON.stringify({
        error: "Pre-push hook failed: ✖ some test failed",
        code: "GIT_PUSH_HOOK_FAILED",
        details: "✖ some test failed\nerror: failed to push some refs",
      }), { status: 409 })) as typeof fetch

      let thrown: unknown = null
      try {
        await gitPush("/repo", { remote: "origin" })
      } catch (error) {
        thrown = error
      }
      expect(thrown).toMatchObject({
        message: "Pre-push hook failed: ✖ some test failed",
        code: "GIT_PUSH_HOOK_FAILED",
        details: "✖ some test failed\nerror: failed to push some refs",
      })
    } finally {
      restoreGlobals()
    }
  })
})

describe('rebase status invalidation', () => {
  test('refreshes cached operation state even when continuation returns an error', async () => {
    try {
      setTestWindow({ location: { origin: 'http://127.0.0.1:5173' } })
      let reads = 0
      globalThis.fetch = (async (input: RequestInfo | URL) => {
        if (String(input).includes('/rebase/continue')) {
          return new Response(JSON.stringify({ error: 'Rebase is still in progress' }), { status: 409 })
        }
        reads++
        return new Response(JSON.stringify({
          current: 'HEAD', tracking: null, ahead: 0, behind: 0, files: [], isClean: true,
          rebaseInProgress: { headName: 'Dev', onto: reads === 1 ? '' : 'abc1234' },
        }), { status: 200 })
      }) as typeof fetch
      await getGitStatus('/rebase-cache-invalidation')
      await expect(continueRebase('/rebase-cache-invalidation')).rejects.toThrow('Rebase is still in progress')
      expect((await getGitStatus('/rebase-cache-invalidation')).rebaseInProgress?.onto).toBe('abc1234')
      expect(reads).toBe(2)
    } finally {
      restoreGlobals()
    }
  })
})

test("Git views pass on the server's reason", async () => {
  try {
    setTestWindow({ location: { origin: "http://127.0.0.1:5173" } })
    globalThis.fetch = (async () => new Response(JSON.stringify({ error: "This is a partial clone" }), { status: 409 })) as unknown as typeof fetch
    for (const read of [
      () => getGitDiff("/repo", { path: "a.txt" }), () => getGitFileDiff("/repo", { path: "a.txt" }),
      () => getCommitFiles("/repo", "HEAD"), () => getConflictDetails("/repo"),
    ]) await expect(read()).rejects.toThrow("This is a partial clone")
  } finally {
    restoreGlobals()
  }
})
