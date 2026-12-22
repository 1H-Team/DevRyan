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
