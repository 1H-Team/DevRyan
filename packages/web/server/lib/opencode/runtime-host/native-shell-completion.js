import {createHash} from 'node:crypto';
/** Shared original sealing recipe. Receipts and exact native encoding remain
 * required separately; this digest alone never authorizes a completion. */
export const nativeShellCompletionFingerprint=({sessionID,messageID,token,text})=>createHash('sha256').update(JSON.stringify({generation:2,sessionID,messageID,operation:'shell.completion',token,text},
 (_key,value)=>value!==null&&typeof value==='object'&&!Array.isArray(value)?Object.fromEntries(Object.keys(value).sort().map(key=>[key,value[key]])):value)).digest('hex');
/** The notice OpenCode writes when a background shell command ends. The host compares it word for word
 * before it lets the notice through, so it has to follow the core that runs: `ShellResult.notification`
 * (core-texts.test.js checks it). A retained controller does not announce `noticesAhead`: it cannot put a
 * notice in front of a waiting prompt (native-queued-input.ts), so only the old text it always had passes. */
export const nativeShellNotice=({id,state,command,body,noticesAhead})=>noticesAhead===true
 ?`<background-result kind="shell" id="${id}" state="${state}" command="${command}">\n${body}\n</background-result>`
 :`<shell id="${id}" state="${state}" command="${command}">\n${body}\n</shell>`;
export const nativeShellJobNotice=(job,noticesAhead)=>nativeShellNotice({id:job.id,state:job.status,command:job.title,noticesAhead,
 body:job.status==='completed'?job.output??'Command completed':job.status==='error'?job.error??'Command failed':'Cancelled'});
const UNPUBLISHED='were not brought into the project';
const REASONS=[[/^native_(session_held|permit_revoked|permit_invalid)$/,'the session was undone, removed or changed hands while it ran'],
 [/^(native_plan_policy_.*|opencode_not_found)$/,'the message that started it was undone or may no longer change files'],
 [/^native_session_(access_revoked|owner_required)$/,'access to this session ended while it ran'],
 [/^(native_session_directory_mismatch|context_project_scope_mismatch)$/,'the session now belongs to another project folder']];
/** What the agent and the page read when a command ended by itself but its files were refused. The refusal
 * removes the command's private copy, so the words say that too. */
export const unpublishedShellMessage=({code,exitCode}={})=>`The command ended with exit code ${exitCode}, but any files it changed ${UNPUBLISHED}: ${
 REASONS.find(([pattern])=>pattern.test(code??''))?.[1]??'DevRyan could not confirm that it still may'}${code?` (${code})`:''}. `
 +'Its working copy was removed. Run it again if the changes are still wanted.';
/** The output of an ended command whose files were refused, with the reason once. */
export const unpublishedShellOutput=({output,exitCode})=>typeof output==='string'&&output.includes(UNPUBLISHED)?output
 :`${output?`${output}\n\n`:''}${unpublishedShellMessage({exitCode})}`;
/** The same for a command that was stopped. */
export const stoppedShellMessage='The command was stopped before it ended. Any files it changed were not brought into the project, and its working copy was removed.';
