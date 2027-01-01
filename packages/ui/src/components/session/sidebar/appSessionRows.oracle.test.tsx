// The rows of today's sidebar as the oracle of DevRyan's Rust app: the inputs
// below go through this directory's own functions and hooks, and what they
// give is frozen in packages/app/crates/client/tests/session-rows.json, which
// the app's `cargo test -p devryan-app-client` compares its rows with. A
// change here that changes a row fails this test; write the file anew with
//   DEVRYAN_WRITE_ORACLE=1 node scripts/test-isolation-guard.mjs bun test <this file>
// and make the app follow.
import React, { act } from 'react';
import { readFileSync, writeFileSync } from 'node:fs';
import { expect, test } from 'bun:test';
import type { Session } from '@opencode-ai/sdk/v2';
import { withDom } from '@/test/mountedDom';
import { I18nProvider } from '@/lib/i18n';
import { isUserVisibleSessionRecord } from '@/lib/sessionVisibility';
import { resolveProjectDisplayName } from '@/lib/projectDisplayName';
import { buildKnownSessionDirectories } from '@/lib/worktrees/worktreeDiscovery';
import { resolveGlobalSessionDirectory } from '@/stores/useGlobalSessionsStore';
import type { WorktreeMetadata } from '@/types/worktree';
import type { SessionNode } from './types';
import { resolveBranchGroupLabel } from './branchSessionCleanup';
import { useGroupOrdering } from './hooks/useGroupOrdering';
import { useProjectSessionLists } from './hooks/useProjectSessionLists';
import { useSessionGrouping } from './hooks/useSessionGrouping';
import { useSessionSidebarSections } from './hooks/useSessionSidebarSections';
import {
  resolveSessionLeadingIndicatorPresentation,
  resolveSidebarIndicator,
  resolveSidebarWorkingStatus,
  resolveSubtaskSidebarIndicator,
} from './sessionIndicator';
import {
  buildSessionProjectOwnership,
  compareArchivedSessionsByParentAssistantActivity,
  dedupeSessionsById,
  normalizePath,
} from './utils';

const FILE = new URL('../../../../../app/crates/client/tests/session-rows.json', import.meta.url);

type Project = { id: string; path: string; label?: string };
type Worktree = { path: string; branch: string; label: string; name: string };
type Case = {
  name: string;
  home: string | null;
  projects: Project[];
  /** By the project's normalized path. */
  repositories: Record<string, { branch: string | null; worktrees: Worktree[] }>;
  active: unknown[];
  archived: unknown[];
  activity: Record<string, number>;
  pinned: string[];
  groupOrder: Record<string, string[]>;
  queries: string[];
};
type Tree = { id: string; ancestor?: true; children?: Tree[] };

const session = (id: string, directory: string | null, more: Record<string, unknown> = {}, time: Record<string, unknown> = {}) => ({
  id, title: `Session ${id}`, ...(directory === null ? {} : { directory }), time: { created: 1000, updated: 1000, ...time }, ...more,
});
const worktree = (path: string, branch: string, name = path.split('/').at(-1) ?? ''): Worktree => ({ path, branch, label: branch || name, name });

const edges: Case = {
  name: 'edges',
  home: '/Users/one',
  projects: [
    { id: 'a', path: '/Users/one/work/app/' },
    { id: 'b', path: '/Users/one/work/app/packages/inner', label: 'Inner' },
    { id: 'c', path: '\\\\share\\plain', label: '   ' },
    { id: 'd', path: '/Users/one' },
    { id: 'e', path: '/' },
  ],
  repositories: {
    '/Users/one/work/app': {
      branch: 'main',
      worktrees: [
        worktree('/Users/one/work/app', 'main'), worktree('/trees/zeta/', 'zeta'), worktree('/trees/alpha', 'Alpha'),
        worktree('/trees/busy', 'busy'), worktree('/trees/talked', 'talked'), worktree('/trees/émile', 'émile'),
        worktree('/Users/one/work/app/packages/inner', 'aliased'),
      ],
    },
    '/Users/one': { branch: 'HEAD', worktrees: [worktree('/trees/home', 'home')] },
  },
  active: [
    session('s1', '/Users/one/work/app', {}, { created: 5 }),
    session('s2', '/Users/one/work/app/', {}, { created: 9 }),
    session('s3', '/Users/one/work/app', { title: 'Counsellor 10: last' }),
    session('s4', '/Users/one/work/app', { title: 'counsellor 2 : first' }),
    session('s5', '/Users/one/work/app', { title: '  ' }),
    session('s6', '/Users/one/work/app', { title: 'New session - 2026-01-02T03:04:05.678Z' }),
    session('child-late', '/Users/one/work/app', { parentID: 's1' }, { created: 8 }),
    session('child-early', '/Users/one/work/app', { parentID: 's1' }, { created: 7 }),
    session('grandchild', '/Users/one/work/app', { parentID: 'child-early', title: 'Deep Needle' }),
    session('orphan', '/Users/one/work/app', { parentID: 'nobody' }),
    session('tie-b', '/Users/one/work/app', {}, { created: 3 }),
    session('tie-a', '/Users/one/work/app', {}, { created: 3 }),
    session('tie-A', '/Users/one/work/app', {}, { created: 3 }),
    session('tie-10', '/Users/one/work/app', {}, { created: 3 }),
    session('tie_9', '/Users/one/work/app', {}, { created: 3 }),
    session('timeless', '/Users/one/work/app', { time: undefined }),
    session('text-time', '/Users/one/work/app', {}, { created: '6' }),
    session('pinned', '/Users/one/work/app', {}, { created: 1 }),
    session('below', '/Users/one/work/app/src'),
    session('unknown', '/elsewhere/project'),
    session('no-place', null),
    session('child-of-no-place', null, { parentID: 'no-place' }),
    session('child-without-place', null, { parentID: 's2' }),
    session('by-project', null, { project: { worktree: '/trees/zeta' } }),
    session('in-zeta', '/trees/zeta'), session('in-busy', '/trees/busy', {}, { created: 99 }),
    session('in-talked', '/trees/talked', {}, { created: 2 }),
    session('in-inner', '/Users/one/work/app/packages/inner'),
    session('in-share', '//share/plain'), session('in-share-raw', '\\\\share\\plain\\'),
    session('in-home', '/Users/one'), session('in-root', '/'), session('case', '/USERS/one/work/app'),
    session('hidden-1', '/Users/one/work/app', { title: 'Commit generation workflow' }),
    session('hidden-2', '/Users/one/work/app', { title: ' smartfetch-secondary ' }),
    session('hidden-3', '/Users/one/work/app', { title: 'DevRyan text generation (internal)' }),
    session('hidden-4', '/Users/one/work/app', { title: 'DevRyan title generation (internal)' }),
    session('twice', '/Users/one/work/app', { title: 'first' }), session('twice', '/trees/zeta', { title: 'second' }),
    session('loop-1', '/Users/one', { parentID: 'loop-2' }), session('loop-2', '/Users/one', { parentID: 'loop-1' }),
    session('no-title', '/Users/one', { title: undefined }),
    session('ISTANBUL', '/Users/one', { title: 'ΣΑΣ İstanbul' }),
  ],
  archived: [
    session('old-1', '/Users/one/work/app', {}, { archived: 50 }),
    session('old-2', '/Users/one/work/app', {}, { archived: 60 }),
    session('old-tie-b', '/Users/one/work/app', {}, { archived: 40 }), session('old-tie-a', '/Users/one/work/app', {}, { archived: 40 }),
    session('old-child', '/Users/one/work/app', { parentID: 's1' }, { archived: 70 }),
    session('old-child-of-old', '/Users/one/work/app', { parentID: 'old-1' }, { archived: 80 }),
    session('old-tree', '/trees/gone', {}, { archived: 90 }), session('old-no-place', null, {}, { archived: 90 }),
    session('old-zeta', '/trees/zeta', { title: 'needle in the archive' }, { archived: 10 }),
  ],
  activity: { 'tie-b': 2, 's2': 1, 'in-talked': 1, 'child-early': 999, 'pinned': 1 },
  pinned: ['pinned', 'tie-a'],
  groupOrder: { a: ['archived', 'worktree:/trees/zeta', 'worktree:/gone'] },
  queries: ['needle', 'zeta', 'session s1', '/users/one/work', 'σας', 'nothing has this', 'archived'],
};

/** A seeded crowd: every rule meets every other. */
const crowd = (seed: number): Case => {
  let state = seed;
  const next = (below: number) => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % below; };
  const pick = <T,>(from: readonly T[]): T => from[next(from.length)];
  const projects: Project[] = Array.from({ length: 6 }, (_, index) => ({ id: `p${index}`, path: `/code/${index % 5}${index === 5 ? '/nested' : ''}` }));
  const repositories: Case['repositories'] = {};
  const places: Array<string | null> = [null, '/outside', '/code/0/deep/er'];
  for (const { path } of projects.slice(0, 4)) {
    const worktrees = Array.from({ length: next(4) }, (_, index) => worktree(`/trees${path}/${index}`, pick(['main', 'Fix/one', 'fix-two', 'zz', 'Überbau', 'a10', 'a9'])));
    repositories[path] = { branch: pick(['main', 'dev', null]), worktrees };
    places.push(path, path, path, ...worktrees.map((entry) => entry.path));
  }
  places.push('/code/4', '/code/0/nested');
  const activity: Record<string, number> = {};
  const all = Array.from({ length: 160 }, (_, index) => {
    const id = `ses_${next(100_000).toString(36)}_${index}`;
    if (next(3) === 0) activity[id] = next(40);
    return { id, index };
  });
  const records = all.map(({ id, index }) => session(id, pick(places), {
    title: pick(['Fix the build', 'fix the Überbau', 'Plan', '', 'Counsellor 3: x', 'Counsellor 1: y', 'Review /code/0', 'New session - 2026-01-02T03:04:05Z']),
    ...(index > 0 && next(3) === 0 ? { parentID: all[next(index)].id } : {}),
  }, { created: next(30), ...(next(4) === 0 ? { archived: 1 + next(20) } : {}) }));
  return {
    name: `crowd ${seed}`, home: '/code', projects, repositories,
    active: records.filter((record) => !(record.time as { archived?: number }).archived),
    archived: records.filter((record) => (record.time as { archived?: number }).archived),
    activity, pinned: all.filter(() => next(12) === 0).map(({ id }) => id), groupOrder: {}, queries: ['fix', 'überbau', 'untitled', 'main'],
  };
};

const cases = (): Case[] => [edges, crowd(1), crowd(2), crowd(3), { ...edges, name: 'nothing', active: [], archived: [], queries: ['main'] }];

const tree = (nodes: SessionNode[]): Tree[] => nodes.map((node) => ({
  id: node.session.id,
  ...(node.isArchiveAncestorOnly ? { ancestor: true as const } : {}),
  ...(node.children.length > 0 ? { children: tree(node.children) } : {}),
}));

/** `SessionSidebar.tsx` around the hooks, for the inputs of one case. */
function Rows({ input, query, tell }: { input: Case; query: string; tell: (rows: unknown) => void }) {
  const normalizedProjects = input.projects.map((project) => ({ ...project, normalizedPath: normalizePath(project.path)! }));
  const worktrees = new Map(Object.entries(input.repositories).map(([path, entry]) => [
    path, entry.worktrees.map((item) => ({ ...item, projectDirectory: path }) as WorktreeMetadata),
  ]));
  const known = buildKnownSessionDirectories(input.projects, worktrees, new Map());
  const active = (input.active as Session[]).filter((record) => {
    const directory = normalizePath(resolveGlobalSessionDirectory(record))?.toLowerCase();
    return (record.time?.archived || !directory || known.size === 0 || known.has(directory)) && isUserVisibleSessionRecord(record);
  });
  const archived = input.archived as Session[];
  const sessionProjectOwnership = buildSessionProjectOwnership(normalizedProjects, worktrees, dedupeSessionsById([...active, ...archived]), new Map());
  const lists = useProjectSessionLists({ sessions: active, archivedSessions: archived, availableWorktreesByProject: worktrees, sessionProjectOwnership });
  const grouping = useSessionGrouping({
    homeDirectory: input.home, worktreeMetadata: new Map(), pinnedSessionIds: new Set(input.pinned),
    sessionUserActivity: input.activity, archivedAssistantActivity: {}, gitBranches: new Map(),
  });
  const { getOrderedGroups } = useGroupOrdering(new Map(Object.entries(input.groupOrder)));
  const { sectionsForRender, groupSearchDataByGroup, searchMatchCount } = useSessionSidebarSections({
    normalizedProjects, ...lists, ...grouping, availableWorktreesByProject: worktrees,
    projectRepoStatus: new Map(normalizedProjects.map((project) => [project.id, project.normalizedPath in input.repositories])),
    projectRootBranches: new Map(normalizedProjects.map((project) => [project.id, input.repositories[project.normalizedPath]?.branch ?? null])),
    lastRepoStatus: false, hasSessionSearchQuery: query !== '', normalizedSessionSearchQuery: query, foldersMap: {},
  });
  tell({
    ...(query === '' ? {} : { query, matches: searchMatchCount }),
    projects: sectionsForRender.map(({ project, groups }) => ({
      id: project.id,
      name: resolveProjectDisplayName({ label: project.label, path: project.normalizedPath }),
      groups: getOrderedGroups(project.id, groups).map((group) => {
        const nodes = query === '' ? group.sessions : groupSearchDataByGroup.get(group)?.filteredNodes ?? [];
        return {
          id: group.id, name: resolveBranchGroupLabel(group), description: group.description, directory: group.directory,
          // `SessionGroupSection` sorts what it shows once more.
          sessions: tree(group.isArchivedBucket ? [...nodes].sort((a, b) => compareArchivedSessionsByParentAssistantActivity(a.session, b.session)) : nodes),
        };
      }),
    })),
  });
  return null;
}

const rowsOf = async (input: Case) => {
  const answers: unknown[] = [];
  await withDom(async (container) => {
    const { createRoot } = await import('react-dom/client');
    for (const query of ['', ...input.queries]) {
      const root = createRoot(container as unknown as Element);
      let rows: unknown;
      await act(async () => { root.render(<I18nProvider><Rows input={input} query={query} tell={(told) => { rows = told; }} /></I18nProvider>); });
      await act(async () => { root.unmount(); });
      answers.push(rows);
    }
  });
  return { rows: answers[0], searches: answers.slice(1) };
};

/** `SessionNodeItem.tsx`'s dot for every combination of what it looks at. */
const dots = () => {
  const out: Array<Record<string, unknown>> = [];
  const either = [false, true];
  for (const root of either) for (const working of either) for (const active of either) for (const unread of either) for (const completed of either)
    for (const error of either) for (const questions of [0, 2]) for (const plan of [null, 'proposed', 'implementing', 'completed'] as const) {
      const isWorking = root ? resolveSidebarWorkingStatus({ isWorking: working, pendingQuestionCount: questions, planState: plan }) : working;
      const indicator = root
        ? resolveSidebarIndicator({ isRootSession: root, isWorking, isActive: active, hasUnreadCompletion: unread, hasCompletedStatus: completed,
          hasErrorStatus: error, pendingQuestionCount: questions, planState: plan })
        : resolveSubtaskSidebarIndicator({ isRootSession: root, notifyOnSubtasks: true, isWorking, isActive: active, hasUnreadCompletion: unread,
          hasUnreadError: error, hasParentOwnedRecovery: false });
      const shown = resolveSessionLeadingIndicatorPresentation({ indicator, isWorking, isImplementingPlan: false });
      out.push({ root, working, active, unread, completed, error, questions, plan,
        dot: shown.kind === 'status' ? shown.indicator.labelKey.split('.').at(-1) : shown.kind });
    }
  return out;
};

test('the app\'s rows are held to today\'s sidebar', async () => {
  const all = [];
  for (const input of cases()) all.push({ ...input, expected: await rowsOf(input) });
  const text = `${JSON.stringify({ dots: dots().map((dot) => JSON.stringify(dot)), cases: all }, null, 1)}\n`;
  if (process.env.DEVRYAN_WRITE_ORACLE === '1') writeFileSync(FILE, text);
  expect(text === readFileSync(FILE, 'utf8')).toBe(true);
}, 60_000);
