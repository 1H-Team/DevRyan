import {afterEach,test} from 'vitest';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {nativeBundleFileOperations} from './native-bundle-file-operations.js';

const roots=[];
afterEach(async()=>{for(const root of roots.splice(0))await fs.rm(root,{recursive:true,force:true});});

test('fresh private writes create owner-only parents and never replace an existing file',async()=>{
 const root=await fs.mkdtemp(path.join(os.tmpdir(),'devryan-bundle-operations-'));roots.push(root);
 const operations=nativeBundleFileOperations(),file=path.join(root,'private','nested','file');
 await operations.writeFresh(file,'fixture');
 assert.equal(await fs.readFile(file,'utf8'),'fixture');
 assert.equal((await fs.stat(file)).mode&0o777,0o600);
 assert.equal((await fs.stat(path.dirname(file))).mode&0o777,0o700);
 await assert.rejects(operations.writeFresh(file,'replaced'),{code:'EEXIST'});
 assert.equal(await fs.readFile(file,'utf8'),'fixture');
 const database=path.join(root,'sqlite','db');
 assert.equal(await operations.withSqliteOutput(database,value=>{assert.equal(value,database);return 42;}),42);
 assert.equal((await fs.stat(path.dirname(database))).isDirectory(),true);
});
