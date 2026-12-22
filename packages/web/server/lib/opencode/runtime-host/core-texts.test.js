// Texts and shapes of OpenCode that DevRyan compares word for word. Each is taken from the
// installed core, so an upgrade that changes one fails here and not in a person's session.
import {expect,test} from 'vitest';
import {notification} from '@opencode/core/shell/result';
import {TARGET_OPENCODE_VERSION} from '../version-policy.js';
import {nativeShellJobNotice} from './native-shell-completion.js';

const command='printf "a <b>" &&\n  sleep 2';
test.each([['completed',{output:'out'},'out'],['error',{error:'exit 1'},'exit 1'],['error',{},'Command failed'],['cancelled',{},'Cancelled']])(
 'the notice of a background command that %s is the one core writes',(state,job,text)=>{
  const written=notification({jobID:'sh_a',shellID:'sh_a',command,state,text});
  expect(nativeShellJobNotice({id:'sh_a',status:state,title:command,...job},TARGET_OPENCODE_VERSION)).toBe(written.text);
  expect(nativeShellJobNotice({id:'sh_a',status:state,title:command,...job})).toBe(written.text);
  expect(written.metadata).toMatchObject({source:'shell',jobID:'sh_a',shellID:'sh_a',state});
 });
test('a retained controller up to 2.2 keeps its own notice',()=>{
 for(const version of ['2.0.20','2.2.6'])expect(nativeShellJobNotice({id:'sh_a',status:'completed',title:'ls',output:'out'},version)).toBe('<shell id="sh_a" state="completed" command="ls">\nout\n</shell>');
 for(const version of ['2.6.1','2.6.6'])expect(nativeShellJobNotice({id:'sh_a',status:'completed',title:'ls',output:'out'},version)).toContain('<background-result kind="shell" id="sh_a"');
});
