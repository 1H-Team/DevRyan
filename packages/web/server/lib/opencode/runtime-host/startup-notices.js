import { projectFaultReason } from './project-faults.js';

/** Process-local record of what startup isolated or deferred instead of
 * refusing. Rows carry codes and identifiers only, never record contents. */
const findings = new Map();
const text = (value, limit) => String(value ?? '').replace(/[^A-Za-z0-9._:/-]/g, '_').slice(0, limit);

export function recordStartupFindings(source, rows = [], log = console) {
  for (const row of Array.isArray(rows) ? rows : []) {
    const finding = { source: text(source, 40), code: text(row?.code, 100), scope: text(row?.ledger ?? row?.scope, 64), key: text(row?.key, 160) };
    const id = JSON.stringify(finding);
    if (!finding.code || findings.has(id) || findings.size >= 256) continue;
    findings.set(id, finding);
    log.warn?.(`[runtime-bundle] startup isolated a record instead of refusing: ${id}`);
  }
}

export const readStartupFindings = () => [...findings.values()];
// Expected leftovers that need no action stay in the log, not the open app:
// a cancelled background run (a dev server ended by Stop) never delivers its
// notice, in the ledger or in an archived session's OpenCode inbox.
// A new prompt after an undo makes OpenCode delete the undone messages for good.
// An undo or a file publication that was cut off is finished or rolled back right after the start.
const QUIET_FINDINGS = new Set(['bundle_shell_notice_undelivered', 'bundle_inbox_notice_undelivered', 'bundle_undone_message_removed',
  'migration_revert_pending', 'bundle_materialization_pending']);
export const resetStartupFindings = () => findings.clear();

// What a person can do about an upgrade that waits for them. Everybody who opens the app reads this, so no session is named.
const UPGRADE_ACTIONS = {
  undone_message: 'Messages are still undone in a session, possibly an archived one. Redo them or send a new message there (unarchive the session first if needed), then restart DevRyan.',
  queued_prompt: 'A prompt is still waiting in a session. Open that session, run or discard the prompt, then restart DevRyan.',
};

const FOR_SPACE = 'left_out_for_space';
const LEFT_OUT = projectFaultReason(FOR_SPACE);
/** `fault` is the code from `project-faults.js`. Who opens the project reads the reason. */
export const projectLeftOutError = (fault = FOR_SPACE) => Object.assign(new Error(`This project is not open: ${projectFaultReason(fault)}`), { code: 'native_project_left_out', status: 409, statusCode: 409 });

/** What the open app tells its owner about a startup that continued. The argument is `getProjectsLeftOut()` of the running
 * launch; only counts of it are told. */
export function startupNotices({ directories = [], faults = {}, notices = {} } = {}) {
  const closed = directories.length, projectsAtFault = directories.filter(directory => faults[directory] && faults[directory] !== FOR_SPACE).length;
  const projectsLeftOut = closed - projectsAtFault, projects = count => `${count} ${count === 1 ? 'project is' : 'projects are'} not open`;
  const inPart = Object.keys(notices).length;
  const rows = readStartupFindings(), upgrade = rows.find(row => row.source === 'bundle_upgrade');
  const dataRoot = rows.find(row => row.source === 'data_root');
  const isolated = rows.filter(row => row.source !== 'bundle_upgrade' && row.source !== 'data_root' && !QUIET_FINDINGS.has(row.code));
  return [
    ...(closed ? [{ code: 'startup_projects_left_out', count: closed, message: [
      ...(projectsLeftOut ? [`${projects(projectsLeftOut)}: ${LEFT_OUT}`] : []),
      ...(projectsAtFault ? [`${projects(projectsAtFault)} because of something in ${projectsAtFault === 1 ? 'its' : 'their'} own files. All other projects work. Open ${projectsAtFault === 1 ? 'it' : 'one of them'} to see the reason.`] : []),
    ].join(' ') }] : []),
    ...(inPart ? [{ code: 'project_settings_left_out', count: inPart,
      message: `${inPart} ${inPart === 1 ? 'project has' : 'projects have'} settings that are not used: a project cannot bring its own provider package, change where the keys of this computer go, or name files outside its folder. ${inPart === 1 ? 'It opens' : 'They open'} without them. The application log names each one; an administrator can add them to the host's settings.` }] : []),
    ...(dataRoot?.code === 'data_root_merged' ? [{ code: 'data_root_merged', count: 1,
      message: 'DevRyan moved its data from ~/.config/openchamber to ~/.config/devryan. Older files whose names already existed there were kept in a legacy-openchamber folder inside it.' }] : []),
    ...(dataRoot && dataRoot.code !== 'data_root_merged' ? [{ code: 'data_root_kept_in_place', count: 1,
      message: `DevRyan kept using ~/.config/openchamber because the folder could not be moved to ~/.config/devryan (${dataRoot.scope || 'error'}). Your data is unchanged; the move is retried at the next start.` }] : []),
    ...(upgrade ? [{ code: 'startup_upgrade_not_applied', count: 1,
      message: UPGRADE_ACTIONS[upgrade.key]
        ? `This release's runtime upgrade was not applied yet. ${UPGRADE_ACTIONS[upgrade.key]} Until then DevRyan runs on the previous runtime.`
        : `This release's runtime upgrade was not applied (${upgrade.code}). DevRyan is running on the previous runtime and retries at the next start.` }] : []),
    ...(isolated.length ? [{ code: 'startup_records_isolated', count: isolated.length,
      message: `${isolated.length} stored ${isolated.length === 1 ? 'record was' : 'records were'} set aside at startup instead of blocking it (${[...new Set(isolated.map(row => row.code))].slice(0, 4).join(', ')}). Details are in the application log.` }] : []),
  ];
}
