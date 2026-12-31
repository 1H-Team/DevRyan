import type {RuntimeBundleDescriptor} from './runtime-bundle.js';
export function captureSourceStamp(roots:readonly (string|undefined)[]):Promise<string>;
export function sharedSourceRoots(input:{readonly launch:RuntimeBundleDescriptor['launch'];readonly skillSources?:readonly {readonly directory:string}[]}):(string|undefined)[];
export function projectSourceRoots(directory:string):string[];
