export function nativeBundleFileOperations():{
 ensureDirectory(directory:string):Promise<unknown>;
 writeFresh(file:string,bytes:string|Uint8Array):Promise<unknown>;
 withSqliteOutput<A>(file:string,action:(file:string)=>A|Promise<A>):Promise<A>;
};
