export interface NativeCloneLayout {
 readonly structureSha256:string;
 readonly migrationsSha256:string|null;
 readonly userVersion:number;
}
export interface NativeCloneManifest {
 readonly opencodeVersion:string;
 readonly inputs:{readonly coreDigest:string};
 readonly compiledContracts:readonly string[];
}
export const REVIEWED_NATIVE_CLONE_RELEASES:Readonly<Record<string,string>>;
export interface NativePatchedPackagePin {
 readonly name:string;
 readonly version:string;
 /** Repository-relative package root of the files below. */
 readonly root:string;
 readonly files:readonly string[];
 readonly treeSha256:string;
}
export const REVIEWED_NATIVE_PATCHED_PACKAGES:Readonly<Record<string,readonly NativePatchedPackagePin[]>>;
export const REVIEWED_NATIVE_PROJECT_ARCHIVE_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_BLOB_STORE_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_SCHEDULE_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_SESSION_PART_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_JOB_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_AUTOMATION_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export const REVIEWED_NATIVE_DOORBELL_FRESH_CLONE_LAYOUT:Readonly<NativeCloneLayout>;
export function inspectNativeCloneLayout(databasePath:string):NativeCloneLayout;
export function verifyNativeCloneCompatibility(options:{left:NativeCloneManifest;right:NativeCloneManifest;databasePath:string}):void;
