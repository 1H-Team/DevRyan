import {resolveSqliteDriver} from '../sqlite-driver.js';

const table=(db,name)=>Boolean(db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?").get(name));

/** Which directories OpenCode's own store has used last, and in which a prompt waits or messages are undone.
 * Read before a start, to decide which projects come first. It only orders: an unreadable store gives no answer. */
export function readNativeLocationUse({databasePath,openDatabase=file=>resolveSqliteDriver().open(file,{readonly:true})}) {
 const used=new Map(),waiting=new Set();
 let db;
 try{
  db=openDatabase(databasePath);
  if(!table(db,'session_v2'))return {used,waiting};
  for(const row of db.prepare('SELECT directory,MAX(time_updated) AS at,MAX(revert IS NOT NULL) AS undone FROM session_v2 WHERE time_archived IS NULL GROUP BY directory').all()){
   used.set(row.directory,Number(row.at)||0);if(row.undone)waiting.add(row.directory);
  }
  if(table(db,'session_inbox'))for(const row of db.prepare('SELECT DISTINCT s.directory FROM session_inbox i JOIN session_v2 s ON s.id=i.session_id WHERE s.time_archived IS NULL').all())waiting.add(row.directory);
 }catch{/* Order only. */}finally{try{db?.close();}catch{/* Read only. */}}
 return {used,waiting};
}
