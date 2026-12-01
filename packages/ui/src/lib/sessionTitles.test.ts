import { describe, expect, test } from "bun:test"

import {
  deriveSessionTitleFromUserText,
  isCursorAcpErrorTitle,
  isGeneratedNewSessionTitle,
  isPlaceholderSessionTitle,
  isPlanControlSessionTitle,
  mergeSessionPreservingMeaningfulTitle,
  resolveDisplaySessionTitle,
} from "./sessionTitles"

describe("session title helpers", () => {
  test("detects stale Cursor ACP error titles", () => {
    expect(isCursorAcpErrorTitle("cursor-acp error: b: Provider Error")).toBe(true)
    expect(isCursorAcpErrorTitle("Cursor-ACP Error: provider failed")).toBe(true)
    expect(isCursorAcpErrorTitle("normal Cursor session")).toBe(false)
  })

  test("derives compact titles from user text", () => {
    expect(deriveSessionTitleFromUserText("  find   the services page  ")).toBe("Find services page")
    expect(deriveSessionTitleFromUserText("")).toBe("Untitled Session")
    expect(deriveSessionTitleFromUserText("x".repeat(100))).toBe(`${"x".repeat(77)}...`)
  })

  test("prefers the first markdown heading for long implementation prompts", () => {
    expect(deriveSessionTitleFromUserText(
      "Implement this plan, and ensure everything works end to end with a live visual check\n# Patient/Provider Relationship Hub + Booking Prescriptions\n## Context\nLong implementation details",
    )).toBe("Patient/Provider Relationship Hub + Booking Prescriptions")
  })

  test("summarizes file-route edit prompts into concise titles", () => {
    expect(deriveSessionTitleFromUserText("in /dashboard/professional/calendar, remove the button to export pdf")).toBe(
      "Remove calendar export PDF button",
    )
    expect(deriveSessionTitleFromUserText('in /dashboard/professional/reviews, remove the "Open request form" button')).toBe(
      "Remove reviews Open request form button",
    )
  })

  test("summarizes route-scoped bug reports ending in fix this", () => {
    expect(deriveSessionTitleFromUserText(
      "in /dashboard/professional/services, it shows that I have 0 services when I have a profession, primary specialty, and subspecialty selected, which means i should have at least some default services and inherited services. Fix this",
    )).toBe("Fix services")
  })

  test("detects generated new-session timestamp titles", () => {
    expect(isGeneratedNewSessionTitle("New session - 2026-05-20T13:18:22.865Z")).toBe(true)
    expect(isGeneratedNewSessionTitle("New session - 2026-05-20T13:18:22Z")).toBe(true)
    expect(isGeneratedNewSessionTitle("New session - user supplied")).toBe(false)
    expect(isGeneratedNewSessionTitle("regular title")).toBe(false)
  })

  test("detects standalone plan control titles without matching ordinary plan titles", () => {
    expect(isPlanControlSessionTitle("<!--plan-->")).toBe(true)
    expect(isPlanControlSessionTitle("<-----plan------>")).toBe(true)
    expect(isPlanControlSessionTitle("<!-- plan -->")).toBe(true)
    expect(isPlanControlSessionTitle("Review plan rendering")).toBe(false)
    expect(isPlanControlSessionTitle("<plan>")).toBe(false)
  })

  test("hides raw Cursor error titles behind a user-prompt fallback", () => {
    expect(resolveDisplaySessionTitle({
      title: "cursor-acp error: b: Provider Error",
      latestUserText: "make the services cards shorter",
      fallback: "Untitled Session",
    })).toBe("Make services cards shorter")
    expect(resolveDisplaySessionTitle({
      title: "regular title",
      latestUserText: "ignored prompt",
      fallback: "Untitled Session",
    })).toBe("regular title")
  })

  test("shows the submitted prompt while the backend generates a title", () => {
    expect(resolveDisplaySessionTitle({
      title: "New session - 2026-05-20T13:18:22.865Z",
      latestUserText: "remove the export pdf button",
      fallback: "Untitled Session",
    })).toBe("remove the export pdf button")
  })

  test("hides plan control titles behind the requested fallback", () => {
    expect(resolveDisplaySessionTitle({
      title: "<!--plan-->",
      fallback: "Untitled Session",
    })).toBe("Untitled Session")
    expect(resolveDisplaySessionTitle({
      title: "<-----plan------>",
      fallback: "New session",
    })).toBe("New session")
  })

  test("does not introduce a deterministic rewrite of a raw prompt title", () => {
    expect(resolveDisplaySessionTitle({
      title: "in /dashboard/professional/calendar, remove the button to export pdf",
      fallback: "Untitled Session",
    })).toBe("in /dashboard/professional/calendar, remove the button to export pdf")
  })

  test("collapses adjacent duplicate words in provider-created session titles", () => {
    expect(resolveDisplaySessionTitle({
      title: "Review Review Privacy",
      fallback: "Untitled Session",
    })).toBe("Review Privacy")
  })

  test("uses the unmodified prompt until the untitled placeholder is replaced", () => {
    expect(resolveDisplaySessionTitle({
      title: "Untitled Session",
      latestUserText: "fix the login bug",
      fallback: "Untitled Session",
    })).toBe("fix the login bug")
    expect(resolveDisplaySessionTitle({
      title: "untitled session",
      latestUserText: "fix the login bug",
      fallback: "Untitled Session",
    })).toBe("fix the login bug")
  })

  test("switches directly from prompt preview to the authoritative model title", () => {
    const latestUserText = 'please fix the login bug and verify it'
    expect(resolveDisplaySessionTitle({ title: 'Untitled Session', latestUserText })).toBe(latestUserText)
    expect(resolveDisplaySessionTitle({ title: 'Login Session Recovery', latestUserText })).toBe('Login Session Recovery')
    expect(resolveDisplaySessionTitle({ title: 'My custom title', latestUserText })).toBe('My custom title')
    expect(resolveDisplaySessionTitle({ title: 'Untitled Session', latestUserText: 'x'.repeat(100) }))
      .toBe(`${'x'.repeat(77)}...`)
  })

  test("keeps the fallback for the untitled placeholder when no user text is loaded", () => {
    expect(resolveDisplaySessionTitle({
      title: "Untitled Session",
      fallback: "Untitled Session",
    })).toBe("Untitled Session")
  })

  test("preserves a meaningful projected title across later placeholder snapshots", () => {
    const projected = { id: "ses_1", title: "Repair Parent Session Titles", updated: 1 }
    expect(mergeSessionPreservingMeaningfulTitle(projected, {
      id: "ses_1",
      title: "New session - 2026-08-23T21:14:18.802Z",
      updated: 2,
    })).toEqual({
      id: "ses_1",
      title: "Repair Parent Session Titles",
      updated: 2,
    })

    expect(mergeSessionPreservingMeaningfulTitle(projected, {
      id: "ses_1",
      title: "My Manual Session Name",
      updated: 3,
    }).title).toBe("My Manual Session Name")
  })

  test("preserves summarized managed child titles across stale events and later placeholder snapshots", () => {
    for (const agent of ['explorer', 'designer']) {
      const projected = { id: 'child', parentID: 'root', agent, title: 'Profile Reviews and Navigation', updated: 1 }
      const placeholder = { ...projected, title: `Managed ${agent} task`, updated: 2 }
      expect(mergeSessionPreservingMeaningfulTitle(projected, placeholder)).toEqual({ ...placeholder, title: projected.title })
      expect(mergeSessionPreservingMeaningfulTitle(placeholder, projected)).toBe(projected)
      const custom = { ...placeholder, title: 'My Custom Child Name' }
      expect(mergeSessionPreservingMeaningfulTitle(projected, custom)).toBe(custom)
      const root = { ...placeholder, parentID: '' }
      expect(mergeSessionPreservingMeaningfulTitle(projected, root)).toBe(root)
    }
  })
})

describe("resolveDisplaySessionTitle: duplicate-word folding and the default locale", () => {
  // Adjacent duplicate words of a displayed title are compared with toLocaleLowerCase() in the
  // runtime's default locale, which under Bun is en-US whatever LANG says. Under a Turkish
  // default locale "I" lowers to dotless "\u0131" and "\u0130" to "i", so both pairs below
  // would fold to one word.
  test("folds a case-only duplicate word, but keeps dotted and dotless i pairs apart in the default locale", () => {
    // Precondition: a non-Turkic default locale; a Turkish one gives the dotless i.
    expect("I".toLocaleLowerCase()).toBe("i")
    expect("I".toLocaleLowerCase("tr")).toBe("\u0131")
    expect(resolveDisplaySessionTitle({ title: "Fix Menu menu layout" })).toBe("Fix Menu layout")
    expect(resolveDisplaySessionTitle({ title: "Fix Ilk \u0131lk layout" })).toBe("Fix Ilk \u0131lk layout")
    expect(resolveDisplaySessionTitle({ title: "Fix \u0130lk ilk layout" })).toBe("Fix \u0130lk ilk layout")
  })
})

describe("session title characterization (CT1)", () => {
  test("the route context is not prepended when the object already names it", () => {
    expect(deriveSessionTitleFromUserText("In /src/settings-page, fix the settings page layout")).toBe("Fix settings page layout")
  })

  test("a cursor-acp error title is a placeholder", () => {
    expect(isPlaceholderSessionTitle("cursor-acp error: connection lost")).toBe(true)
  })

  test("a derived title of exactly 80 units is kept whole", () => {
    const title = `Note ${"x".repeat(75)}`
    expect(title.length).toBe(80)
    expect(deriveSessionTitleFromUserText(title)).toBe(title)
  })

  test("ui is written UI", () => {
    expect(deriveSessionTitleFromUserText("fix the ui layout")).toBe("Fix UI layout")
  })

  test("adjacent duplicate words compare by locale lower case beyond ASCII", () => {
    expect(resolveDisplaySessionTitle({ title: "Über über tests" })).toBe("Über tests")
  })
})
