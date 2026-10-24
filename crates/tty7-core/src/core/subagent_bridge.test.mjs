import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, writeFileSync, appendFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { installSubagentBridge } from './subagent_bridge.mjs';
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
function harness(opts = {}) {
  const bus = new EventEmitter(), records = new Map(), snapshots = [];
  globalThis[Symbol.for('pi-subagents:manager')] = { getRecord: id => records.get(id) };
  const controller = installSubagentBridge({events:{on:(name,fn)=>{bus.on(name,fn);return()=>bus.off(name,fn);}}}, s=>snapshots.push(JSON.parse(JSON.stringify(s))), opts);
  controller.start('root');
  return {bus, records, snapshots, controller, latest:()=>snapshots.at(-1)};
}
function session(messages=[]) {
  const listeners = new Set();
  return { messages, subscribe: fn => {listeners.add(fn);return()=>listeners.delete(fn);}, emit:e=>{for(const fn of listeners)fn(e);}, count:()=>listeners.size };
}
function assistant(text) {return {role:'assistant',content:[{type:'text',text}]};}

test('late session, live updates before turn end, identical messages and terminal history',async()=>{
  const h=harness();
  const record={id:'r',type:'Explore',description:'task',status:'running',rootSessionId:'root',startedAt:1000};
  h.records.set('r',record);h.bus.emit('subagents:started',record);
  assert.equal(h.latest().runs[0].mode,'waiting');
  const child=session();record.session=child;
  await wait(180);
  const a=assistant('same'); child.emit({type:'message_start',message:a});
  a.content[0].text='first';child.emit({type:'message_update',message:a});
  await wait(180);
  assert.equal(h.latest().runs[0].events[0].text,'first');
  child.messages.push(a);child.emit({type:'message_end',message:a});
  const b=assistant('first');child.emit({type:'message_start',message:b});child.messages.push(b);child.emit({type:'message_end',message:b});
  record.status='completed';record.completedAt=42000;h.bus.emit('subagents:completed',record);
  assert.equal(h.latest().runs[0].events.length,2);
  assert.equal(h.latest().runs[0].status,'completed');
  h.controller.dispose();assert.equal(child.count(),0);
});

test('late attach captures public in-flight message and merges final identity',async()=>{
  const h=harness(), streaming=assistant('early'),child=session();
  child.agent={state:{streamingMessage:streaming}};
  const record={type:'Explore',status:'running',session:child};
  h.records.set('r',record);h.bus.emit('subagents:started',{id:'r'});
  assert.equal(h.latest().runs[0].events[0].text,'early');
  const final=assistant('early');child.messages.push(final);child.emit({type:'message_end',message:final});
  child.agent.state.streamingMessage=undefined;
  record.status='completed';h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  assert.equal(h.latest().runs[0].events.length,1);
  h.controller.dispose();
});

test('fast task final messages, redacted thinking, tool failure is not task failure',()=>{
  const h=harness();
  const messages=[{role:'assistant',content:[{type:'thinking',thinking:'secret',redacted:true},{type:'thinking',thinking:'visible'},{type:'toolCall',id:'call',name:'read',arguments:{path:'x'}}]},
    {role:'toolResult',toolCallId:'call',toolName:'read',isError:true,content:[{type:'text',text:'ENOENT'}]},assistant('done')];
  h.records.set('r',{type:'Explore',status:'completed',rootSessionId:'root',startedAt:1,completedAt:2,session:session(messages)});
  h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  const run=h.latest().runs[0];assert.equal(run.status,'completed');
  assert.equal(run.events.filter(e=>e.kind==='thinking').length,1);
  assert.equal(run.events.find(e=>e.kind==='tool').status,'error');
  assert(!JSON.stringify(run).includes('secret'));
  h.controller.dispose();
});

test('file mode partial Unicode line and cancellation, root replacement drops stale ownership',async()=>{
  const h=harness(),dir=mkdtempSync(join(tmpdir(),'tty7-subagent-'));
  try {
    const file=join(dir,'output');
    const line=Buffer.from(JSON.stringify({message:assistant('中文🦀')})+'\n');
    writeFileSync(file,line.subarray(0,line.length-4));
    const record={id:'file',type:'Bash',status:'running',rootSessionId:'root',outputFile:file};
    h.records.set('file',record);h.bus.emit('subagents:started',record);
    assert.equal(h.latest().runs[0].mode,'file');assert.equal(h.latest().runs[0].events.length,0);
    appendFileSync(file,line.subarray(line.length-4));await wait(180);
    assert.equal(h.latest().runs[0].events[0].text,'中文🦀');
    record.status='stopped';h.bus.emit('subagents:failed',{id:'file',status:'stopped'});
    assert.equal(h.latest().runs[0].status,'cancelled');
    h.controller.start('other');h.bus.emit('subagents:completed',{id:'file',status:'completed'});
    assert.equal(h.latest().runs.length,0);
  } finally {h.controller.dispose();rmSync(dir,{recursive:true,force:true});}
});

test('terminal discovery continues beyond one second and fills late messages',async()=>{
  const h=harness();
  const record={id:'late',type:'Explore',status:'completed',rootSessionId:'root',startedAt:1,completedAt:2};
  h.records.set('late',record);h.bus.emit('subagents:completed',{id:'late',status:'completed'});
  await wait(1350);record.session=session([assistant('FINAL')]);await wait(220);
  assert.equal(h.latest().runs[0].events[0].text,'FINAL');
  assert.equal(h.latest().runs[0].completed_at,2);
  h.controller.dispose();
});

test('all completed identities survive the output cache limit',async()=>{
  const h=harness(), retained=new Map();
  try {
    for(let i=0;i<40;i++){
      const id=`r${i}`;
      h.records.set(id,{type:'Explore',status:'completed',session:session([assistant(id)]),startedAt:1,completedAt:2});
      h.bus.emit('subagents:completed',{id,status:'completed'});
    }
    await wait(180);
    for(const snapshot of h.snapshots){if(!snapshot.partial)retained.clear();for(const run of snapshot.runs)retained.set(run.id,run);}
    assert.equal(retained.size,40);assert(retained.has('r0'));
    assert(retained.get('r0').truncated);assert.equal(retained.get('r0').events.length,0);
  }finally{h.controller.dispose();}
});

test('terminal file drain reaches final tail beyond the old sealing window',async()=>{
  const h=harness(),dir=mkdtempSync(join(tmpdir(),'tty7-subagent-large-'));
  try {
    const file=join(dir,'output');
    const line=JSON.stringify({message:assistant('x'.repeat(3000))})+'\n';
    writeFileSync(file,line.repeat(210)+JSON.stringify({message:assistant('TAIL-FINAL')})+'\n');
    h.records.set('r',{type:'Explore',status:'completed',outputFile:file,startedAt:1,completedAt:2});
    h.bus.emit('subagents:completed',{id:'r',status:'completed'});
    await wait(2200);
    assert(h.snapshots.some(s=>s.runs.some(r=>r.events.some(e=>e.text==='TAIL-FINAL'))));
  }finally{h.controller.dispose();rmSync(dir,{recursive:true,force:true});}
});

test('compaction preserves stable shown ids and resume attaches again',async()=>{
  const h=harness(), first=assistant('first'), child=session([first]);
  const record={type:'Explore',status:'running',session:child};
  h.records.set('r',record);h.bus.emit('subagents:started',{id:'r'});
  const key=h.latest().runs[0].events[0].id;
  child.emit({type:'compaction_end',result:{}});
  record.status='completed';h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  assert.equal(h.latest().runs[0].events[0].id,key);
  await wait(1300);assert.equal(child.count(),0);
  record.status='running';h.bus.emit('subagents:started',{id:'r'});
  assert.equal(child.count(),1);
  assert.equal(h.latest().runs[0].events.filter(e=>e.text==='first').length,1);
  const next=assistant('next');child.emit({type:'message_start',message:next});child.messages.push(next);child.emit({type:'message_end',message:next});
  await wait(180);assert(h.latest().runs[0].events.some(e=>e.text==='next'));
  h.controller.dispose();
});

test('sealed resume with a different session rebuilds a new generation',async()=>{
  const h=harness();
  const record={type:'Explore',status:'completed',session:session([assistant('history')])};
  h.records.set('r',record);h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  const old=h.latest().runs[0].events[0].id;
  await wait(1300);
  record.session=session([assistant('history')]);record.status='running';
  h.bus.emit('subagents:started',{id:'r'});
  const events=h.latest().runs[0].events;
  assert.equal(events.length,1);assert.equal(events[0].text,'history');assert.notEqual(events[0].id,old);
  h.controller.dispose();
});

test('incompatible session getters and subscribe errors cannot escape interval',async()=>{
  const h=harness();
  const broken={subscribe(){throw Error('unsupported');},get messages(){throw Error('stale');}};
  h.records.set('bad',{type:'Explore',status:'running',session:broken});
  h.bus.emit('subagents:started',{id:'bad'});
  await wait(350);
  const run=h.snapshots.flatMap(s=>s.runs).filter(r=>r.id==='bad').at(-1);
  assert(run);assert.notEqual(run.mode,'live');
  h.records.get('bad').session={messages:[],subscribe(){throw Error('not supported');}};
  await wait(180);
  assert.notEqual(h.snapshots.flatMap(s=>s.runs).filter(r=>r.id==='bad').at(-1).mode,'live');
  h.controller.dispose();
});

test('bounded snapshots disclose dropped output',async()=>{
  const h=harness();
  const child=session(Array.from({length:150},()=>assistant('大'.repeat(4000))));
  h.records.set('r',{type:'Explore',status:'running',session:child});h.bus.emit('subagents:started',{id:'r'});
  const snapshot=h.latest();assert(Buffer.byteLength(JSON.stringify(snapshot))<=256*1024);
  assert(snapshot.runs[0].truncated);assert(snapshot.runs[0].events.length<=128);
  h.controller.dispose();
});

test('quiet running runs heartbeat so the pane can tell quiet from lost',async()=>{
  const h=harness({heartbeatMs:150,resendMs:150});
  // No session attached: nothing is dirty after the initial flushes, so only
  // the heartbeat advances the snapshot seq while the run stays running.
  h.records.set('r',{type:'Explore',status:'running',rootSessionId:'root',startedAt:1000});
  h.bus.emit('subagents:started',{id:'r'});
  const seqAtStart=h.latest().seq;
  await wait(650);
  assert(h.latest().seq>seqAtStart,'the heartbeat keeps advancing seq');
  assert(h.snapshots.at(-1).runs.every(r=>r.status==='running'));
  h.controller.dispose();
});

test('sealed runs re-send their final record a bounded number of times',async()=>{
  const h=harness({heartbeatMs:60000,resendMs:150});
  const child=session([]);
  h.records.set('r',{type:'Explore',status:'running',rootSessionId:'root',startedAt:1000,session:child});
  h.bus.emit('subagents:started',{id:'r'});
  h.records.get('r').status='completed';h.records.get('r').completedAt=42000;
  h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  // Sealing needs the 1s completeness window; the two bounded re-sends then
  // ride the 150ms resend interval.
  await wait(2000);
  const sends=h.snapshots.filter(s=>s.runs.some(r=>r.status==='completed')).length;
  assert(sends>=3,'the final record is repeated after sealing');
  await wait(700);
  const settled=h.snapshots.filter(s=>s.runs.some(r=>r.status==='completed')).length;
  assert.equal(settled,sends,'re-sends stop at the bounded count');
  h.controller.dispose();
});
