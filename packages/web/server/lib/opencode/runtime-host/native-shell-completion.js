import {createHash} from 'node:crypto';
/** Shared original sealing recipe. Receipts and exact native encoding remain
 * required separately; this digest alone never authorizes a completion. */
export const nativeShellCompletionFingerprint=({sessionID,messageID,token,text})=>createHash('sha256').update(JSON.stringify({generation:2,sessionID,messageID,operation:'shell.completion',token,text},
 (_key,value)=>value!==null&&typeof value==='object'&&!Array.isArray(value)?Object.fromEntries(Object.keys(value).sort().map(key=>[key,value[key]])):value)).digest('hex');
/** The notice OpenCode writes when a background shell command ends. The host compares it
 * word for word before it lets the notice through, so it has to follow the core that runs:
 * `ShellResult.notification` (core-texts.test.js checks it), and `<shell …>` up to 2.2.x,
 * which a retained controller of that time still writes. */
const oldTag=version=>/^2\.[0-2]\./.test(version??'');
export const nativeShellNotice=({id,state,command,body,opencodeVersion})=>oldTag(opencodeVersion)
 ?`<shell id="${id}" state="${state}" command="${command}">\n${body}\n</shell>`
 :`<background-result kind="shell" id="${id}" state="${state}" command="${command}">\n${body}\n</background-result>`;
export const nativeShellJobNotice=(job,opencodeVersion)=>nativeShellNotice({id:job.id,state:job.status,command:job.title,opencodeVersion,
 body:job.status==='completed'?job.output??'Command completed':job.status==='error'?job.error??'Command failed':'Cancelled'});
/** What a controller may have written for a job. The 2.6.1 controllers of DevRyan 2.0.14 and 2.0.15 use
 * two texts: core writes the new one, their own recovery of a held notice still the old one. */
export const nativeShellJobNotices=(job,opencodeVersion)=>opencodeVersion==='2.6.1'
 ?[nativeShellJobNotice(job,opencodeVersion),nativeShellJobNotice(job,'2.2.6')]:[nativeShellJobNotice(job,opencodeVersion)];
