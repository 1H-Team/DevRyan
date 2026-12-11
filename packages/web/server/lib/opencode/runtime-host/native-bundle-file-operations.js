import fs from 'node:fs/promises';
import path from 'node:path';

/** Constructor-owned private creation. This Node adapter is never lent to a
 * compiled importer or selected through environment/request metadata. */
export function nativeBundleFileOperations(){
 const ensureDirectory=directory=>fs.mkdir(directory,{recursive:true,mode:0o700});
 const writeFresh=async(file,bytes)=>{
  await ensureDirectory(path.dirname(file));
  await fs.writeFile(file,bytes,{flag:'wx',mode:0o600});
 };
 const withSqliteOutput=async(file,action)=>{
  await ensureDirectory(path.dirname(file));
  return action(file);
 };
 return {ensureDirectory,writeFresh,withSqliteOutput};
}
