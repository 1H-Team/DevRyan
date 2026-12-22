export function nativeShellCompletionFingerprint(input:{readonly sessionID:string;readonly messageID:string;readonly token:string;readonly text:string}):string;
export function nativeShellNotice(input:{readonly id:string;readonly state:string;readonly command:string;readonly body:string;readonly opencodeVersion?:string}):string;
export function nativeShellJobNotice(job:{readonly id:string;readonly status:string;readonly title?:string;readonly output?:string;readonly error?:string},opencodeVersion?:string):string;
export function nativeShellJobNotices(job:{readonly id:string;readonly status:string;readonly title?:string;readonly output?:string;readonly error?:string},opencodeVersion?:string):readonly string[];
