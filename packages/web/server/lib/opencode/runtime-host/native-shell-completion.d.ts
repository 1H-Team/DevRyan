export function nativeShellCompletionFingerprint(input:{readonly sessionID:string;readonly messageID:string;readonly token:string;readonly text:string}):string;
export function nativeShellNotice(input:{readonly id:string;readonly state:string;readonly command:string;readonly body:string;readonly noticesAhead?:boolean}):string;
export function nativeShellJobNotice(job:{readonly id:string;readonly status:string;readonly title?:string;readonly output?:string;readonly error?:string},noticesAhead?:boolean):string;
export function unpublishedShellMessage(input?:{readonly code?:string;readonly exitCode?:number}):string;
export function unpublishedShellOutput(input:{readonly output?:string;readonly exitCode?:number}):string;
export const stoppedShellMessage:string;
