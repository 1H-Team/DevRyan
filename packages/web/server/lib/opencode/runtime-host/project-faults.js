import { NATIVE_PROCESS_LIMITS } from './native-process-protocol.js';

// Why one project is not open while all others are. Whatever is wrong with the files of one project leaves
// out that project only; a fault in the host's own settings still stops the start.
const CHECK_CONFIG = 'Check opencode.json in this project';
const REASONS = {
  left_out_for_space: `there are more projects, or larger settings in them, than this runtime can load (at most ${NATIVE_PROCESS_LIMITS.locations} projects and worktrees). Remove projects you no longer need from the project list, or remove large skills and agents, then restart DevRyan.`,
  native_project_directory_link: 'its folder is a link, or lies behind one. Remove the project and add the folder the link leads to.',
  native_project_directory_invalid: 'the saved path of its folder is not a full path. Remove the project and add its folder again.',
  native_project_directory_protected: "its folder lies inside DevRyan's or OpenCode's own data. Move the project to another folder and add it again.",
  native_project_directory_unreadable: 'its folder cannot be read. Check the rights of the folder.',
  native_configuration_sources_changed: 'its settings kept changing while DevRyan read them. Wait until the program that writes them is done, then open the project again.',
  native_configuration_sources_too_large: 'there are too many files in its .opencode, .agents or skill folders.',
  native_mcp_configuration_unqualified: `it names an MCP server that DevRyan cannot start: only servers with an http or https address work, not commands on this computer. ${CHECK_CONFIG}, or turn that server off there.`,
  native_plugin_registration_unreviewed: `it names a plugin that DevRyan does not include. ${CHECK_CONFIG}.`,
  native_plugin_settings_invalid: `its list of plugins cannot be read. ${CHECK_CONFIG}.`,
  native_provider_shapes_conflict: `it sets both "provider" and "providers", here or together with the host's settings; only one of them can be used. ${CHECK_CONFIG}.`,
  native_permission_shapes_conflict: 'it sets both "permission" and "permissions" with different rules; only one of them can be used.',
  native_command_source_unreviewed: 'there is a link in its .opencode/command folder. Replace the link by the file itself.',
  native_slim_acp_owner_required: 'its agent settings name programs (acpAgents), which DevRyan does not start.',
};
const GROUPS = [
  [/^native_skill_/, 'one of its skills cannot be used: it is too large, leads out of the project, or is set twice. Check .opencode/skills, .agents/skills and "skills" in opencode.json.'],
  [/^native_(?:text|instruction)/, 'a file that an agent, a command or "instructions" names cannot be used. It needs the full path of a readable text file of at most 1 MB in the project or in the OpenCode settings folder.'],
  [/^native_(?:provider|model|variant|compaction)/, `a provider or model is not written the way OpenCode expects. ${CHECK_CONFIG} and the models in .opencode/agents.`],
  [/^native_(?:permission|legacy_tools)/, 'a permission is not written the way OpenCode expects, or two rules contradict each other.'],
  [/^native_(?:agent|command)/, 'an agent or a command in .opencode is not written the way OpenCode expects.'],
  [/^native_slim_/, 'its agent settings (.opencode/devryan-agents.json) cannot be used.'],
  [/^INVALID_JSONC$/, 'a settings file is broken, too large or not a file. Check opencode.json and .opencode/devryan-agents.json.'],
  [/^(?:EACCES|EPERM|ELOOP|ENOTDIR|EISDIR|ENOENT|EIO)$/, 'one of its settings files cannot be read. Check the rights and links in .opencode.'],
];

/** The reason in plain words, without a path or a value from the project. */
export function projectFaultReason(code) {
  if (Object.hasOwn(REASONS, code)) return REASONS[code];
  return GROUPS.find(([pattern]) => pattern.test(code))?.[1]
    ?? 'its settings cannot be used. Check opencode.json and the .opencode folder in this project.';
}
export const projectFaultCode = error => typeof error?.code === 'string' && /^[A-Za-z][A-Za-z0-9_]{1,100}$/.test(error.code) ? error.code : 'native_project_settings_invalid';
