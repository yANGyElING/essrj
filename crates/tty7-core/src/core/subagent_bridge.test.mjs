import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, writeFileSync, appendFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { installSubagentBridge } from './subagent_bridge.mjs';
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
// Mirror of subagents.rs Snapshot::valid(): a frame the receiver would drop
// must fail the test here instead of silently disappearing in the bridge.
const wireKey = k => k && Buffer.byteLength(k) <= 200 && !/[\x00-\x1f\x7f]/.test(k);
function assertWireValid(s, lastSeq = 0) {
  assert(Buffer.byteLength(JSON.stringify(s)) <= 256 * 1024, 'frame exceeds 256KB');
  assert(s.seq > 0 && s.v === 1 && s.seq > lastSeq, `invalid or non-monotonic envelope seq ${s.seq} <= ${lastSeq}`);
  assert(wireKey(s.session_id) && wireKey(s.epoch), 'invalid envelope keys');
  const ids = new Set();
  for (const r of s.runs ?? []) {
    assert(wireKey(r.id), `invalid run key ${r.id}`);
    assert(!ids.has(r.id), `duplicate run ${r.id}`);
    ids.add(r.id);
    assert(Buffer.byteLength(String(r.name ?? '')) <= 512, `run ${r.id} name too long`);
    assert(Buffer.byteLength(String(r.title ?? '')) <= 2048, `run ${r.id} title too long`);
    assert(r.completed_at == null || r.completed_at >= r.started_at, `run ${r.id} completed before start`);
    assert(r.events.length <= 256, `run ${r.id} has ${r.events.length} events (>256)`);
    const seen = new Set();
    for (const e of r.events) {
      assert(wireKey(e.id), `invalid event key ${e.id}`);
      assert(!seen.has(e.id), `duplicate event ${e.id} in ${r.id}`);
      seen.add(e.id);
      assert(Buffer.byteLength(String(e.text)) <= 32 * 1024, `event ${e.id} exceeds 32KB`);
      assert(e.name == null || Buffer.byteLength(String(e.name)) <= 512, `event ${e.id} name too long`);
    }
  }
}
function harness(opts = {}) {
  const bus = new EventEmitter(), records = new Map(), snapshots = [];
  let lastSeq = 0, lastEpoch = '';
  globalThis[Symbol.for('pi-subagents:manager')] = { getRecord: id => records.get(id) };
  const controller = installSubagentBridge({events:{on:(name,fn)=>{bus.on(name,fn);return()=>bus.off(name,fn);}}}, s=>{assertWireValid(s, lastEpoch === s.epoch ? lastSeq : 0);lastEpoch=s.epoch;lastSeq=s.seq;snapshots.push(JSON.parse(JSON.stringify(s)));}, opts);
  controller.start('root');
  return {bus, records, snapshots, controller, latest:()=>snapshots.at(-1)};
}
function session(messages=[]) {
  const listeners = new Set();
  return { messages, subscribe: fn => {listeners.add(fn);return()=>listeners.delete(fn);}, emit:e=>{for(const fn of listeners)fn(e);}, count:()=>listeners.size };
}
function assistant(text) {return {role:'assistant',content:[{type:'text',text}]};}

test('a run carries the Pi session file the pane reopens it from',async()=>{
  const h=harness();
  const record={id:'r',type:'Explore',description:'task',status:'running',rootSessionId:'root',startedAt:1000};
  h.records.set('r',record);h.bus.emit('subagents:started',record);
  assert.equal(h.latest().runs[0].session,undefined);
  record.sessionFile='C:/sessions/subagent.jsonl';
  record.session=session();
  await wait(180);
  assert.equal(h.latest().runs[0].session,'C:/sessions/subagent.jsonl');
  record.status='completed';record.completedAt=2000;
  h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  await wait(180);
  assert.equal(h.latest().runs[0].session,'C:/sessions/subagent.jsonl');
  h.controller.dispose();
});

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
  const child=session(Array.from({length:300},()=>assistant('大'.repeat(4000))));
  h.records.set('r',{type:'Explore',status:'running',session:child});h.bus.emit('subagents:started',{id:'r'});
  const snapshot=h.latest();assert(Buffer.byteLength(JSON.stringify(snapshot))<=256*1024);
  assert(snapshot.runs[0].truncated);assert(snapshot.runs[0].events.length<=256);
  h.controller.dispose();
});

test('a subagent task prompt is the first event, and tool calls keep their arguments',()=>{
  const h=harness();
  const messages=[
    {role:'user',content:[{type:'text',text:'梳理子代理事件流并给出方案'}]},
    {role:'assistant',content:[{type:'toolCall',id:'c1',name:'read',arguments:{path:'src/main.rs',limit:40}}]},
    {role:'toolResult',toolCallId:'c1',toolName:'read',content:[{type:'text',text:'fn main() {}'}]},
  ];
  h.records.set('r',{type:'Explore',status:'completed',session:session(messages),startedAt:1,completedAt:2});
  h.bus.emit('subagents:completed',{id:'r',status:'completed'});
  const events=h.latest().runs[0].events;
  assert.equal(events[0].kind,'prompt');
  assert.equal(events[0].text,'梳理子代理事件流并给出方案');
  const tool=events.find(e=>e.kind==='tool');
  assert.equal(tool.name,'read');
  assert.match(tool.text,/src\/main\.rs/);
  assert.match(tool.text,/limit/);
  assert.equal(events.find(e=>e.kind==='result').text,'fn main() {}');
  h.controller.dispose();
});

test('one long event is capped at 32KB and flagged as truncated',()=>{
  const h=harness();
  const child=session([assistant('太'.repeat(40000))]);
  h.records.set('r',{type:'Explore',status:'running',session:child});h.bus.emit('subagents:started',{id:'r'});
  const run=h.latest().runs[0];
  assert(run.truncated);
  assert(Buffer.byteLength(run.events[0].text)<=32*1024);
  h.controller.dispose();
});

test('the first task prompt survives event, wire and cache eviction',()=>{
  const h=harness();
  const messages=[{role:'user',content:[{type:'text',text:'定位缺失的 task prompt'}]},
    ...Array.from({length:300},(_, i)=>assistant(`输出 ${i} `+'大'.repeat(2000)))];
  h.records.set('r',{type:'Explore',status:'running',rootSessionId:'root',session:session(messages),startedAt:1000});
  h.bus.emit('subagents:started',{id:'r'});
  const run=h.latest().runs[0];
  assert.equal(run.events[0].kind,'prompt');
  assert.equal(run.events[0].text,'定位缺失的 task prompt');
  assert(run.events.length<=256);
  assert(Buffer.byteLength(JSON.stringify(h.latest()))<=256*1024);
  h.controller.dispose();
});

test('a cached run keeps its task prompt when its transcript is dropped',async()=>{
  const h=harness();
  try {
    for(let i=0;i<40;i++){
      const id=`p${i}`;
      const messages=[{role:'user',content:[{type:'text',text:`任务 ${id}`}]},assistant(`回答 ${id}`)];
      h.records.set(id,{type:'Explore',status:'completed',session:session(messages),startedAt:1,completedAt:2});
      h.bus.emit('subagents:completed',{id,status:'completed'});
    }
    await wait(180);
    const retained=new Map();
    for(const snapshot of h.snapshots){if(!snapshot.partial)retained.clear();for(const run of snapshot.runs)retained.set(run.id,run);}
    // Inside the 32-run cache window the task prompt outlives the transcript.
    const cached=retained.get('p39');
    assert.equal(cached.events[0].kind,'prompt');
    assert.equal(cached.events[0].text,'任务 p39');
    // Outside it the pin is dropped with the transcript, so a long session
    // cannot accumulate task prompts without limit.
    const evicted=retained.get('p0');
    assert(evicted.truncated);
    assert.equal(evicted.events.length,0);
  }finally{h.controller.dispose();}
});

test('frames stay inside the snapshot cap when every run carries a large task prompt',async()=>{
  const h=harness();
  try {
    const big='x'.repeat(30*1024);
    for(let i=0;i<9;i++){
      const id=`b${i}`;
      h.records.set(id,{type:'Explore',status:'completed',startedAt:1,completedAt:2,
        session:session([{role:'user',content:[{type:'text',text:`${id} ${big}`}]},assistant(`${id} done`)])});
    }
    for(let i=0;i<9;i++) h.bus.emit('subagents:completed',{id:`b${i}`,status:'completed'});
    await wait(400);
    assert(h.snapshots.length>1,'nine 30KB prompts cannot fit one frame');
    for(const snapshot of h.snapshots) assert(Buffer.byteLength(JSON.stringify(snapshot))<=256*1024);
    const seen=new Set();
    for(const snapshot of h.snapshots) for(const run of snapshot.runs) seen.add(run.id);
    for(let i=0;i<9;i++) assert(seen.has(`b${i}`),`b${i} was delivered`);
  }finally{h.controller.dispose();}
});

test('more than a frame of runs all reach the pane instead of starving the tail',async()=>{
  const h=harness();
  try {
    for(let i=0;i<70;i++){
      const id=`p${i}`;
      h.records.set(id,{type:'Explore',status:'completed',startedAt:1,completedAt:2,
        session:session([{role:'user',content:[{type:'text',text:`任务 ${id}`}]},assistant(`回答 ${id}`)])});
      h.bus.emit('subagents:completed',{id,status:'completed'});
      if(i%10===9) await wait(60);
    }
    await wait(400);
    const seen=new Set();
    for(const snapshot of h.snapshots) for(const run of snapshot.runs) seen.add(run.id);
    for(let i=0;i<70;i++) assert(seen.has(`p${i}`),`p${i} was delivered`);
  }finally{h.controller.dispose();}
});

test('a pinned task is per run, so identical message ids cannot protect a steer',async()=>{
  const h=harness();
  try {
    // Both runs project the same message identity: only each run's own first
    // prompt is pinned, the second run's later steer stays ordinary transcript.
    const first=[{role:'user',content:[{type:'text',text:'任务 A'}]},assistant('a')];
    const second=[{role:'user',content:[{type:'text',text:'任务 B'}]},{role:'user',content:[{type:'text',text:'追加 B'}]},assistant('b')];
    h.records.set('A',{type:'Explore',status:'completed',startedAt:1,completedAt:2,session:session(first)});
    h.records.set('B',{type:'Explore',status:'completed',startedAt:1,completedAt:2,session:session(second)});
    h.bus.emit('subagents:completed',{id:'A',status:'completed'});
    h.bus.emit('subagents:completed',{id:'B',status:'completed'});
    await wait(200);
    const retained=new Map();
    for(const snapshot of h.snapshots){if(!snapshot.partial)retained.clear();for(const run of snapshot.runs)retained.set(run.id,run);}
    const prompts=retained.get('B').events.filter(e=>e.kind==='prompt').map(e=>e.text);
    assert.deepEqual(prompts,['任务 B','追加 B']);
  }finally{h.controller.dispose();}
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

test('256 short events plus the task stay inside the receiver 256-event cap',()=>{
  const h=harness();
  const messages=[{role:'user',content:[{type:'text',text:'task'}]},
    ...Array.from({length:256},(_,i)=>assistant(`line ${i}`))];
  h.records.set('r',{type:'Explore',status:'running',session:session(messages),startedAt:1});
  h.bus.emit('subagents:started',{id:'r'});
  // assertWireValid in the harness rejects >256 events on every frame, so
  // reaching here means the 257th event never went out.
  const events=h.latest().runs[0].events;
  assert.equal(events[0].kind,'prompt');
  assert(events.length<=256);
  h.controller.dispose();
});

test('a still-running run keeps its task when the 32-run window overflows',async()=>{
  const h=harness();
  const live=session([{role:'user',content:[{type:'text',text:'the live task'}]},assistant('working')]);
  h.records.set('live',{type:'Explore',status:'running',session:live,startedAt:1});
  h.bus.emit('subagents:started',{id:'live'});
  for(let i=0;i<32;i++){
    const id=`done${i}`;
    h.records.set(id,{type:'Explore',status:'completed',session:session([{role:'user',content:[{type:'text',text:`task ${id}`}]},assistant('done')])});
    h.bus.emit('subagents:completed',{id,status:'completed'});
  }
  // Nudge the live run so it is included in a frame again; the 32 finished
  // runs should have absorbed the eviction instead.
  const msg=assistant('still working');live.emit({type:'message_update',message:msg});
  await wait(90);
  // Flush frames only carry dirty runs, so find the latest frame that has it.
  const run=h.snapshots.map(s=>s.runs.find(r=>r.id==='live')).filter(Boolean).at(-1);
  assert(run,'the live run is still reported');
  assert.equal(run.events[0].text,'the live task','its task is not evicted by finished runs');
  h.controller.dispose();
});

test('a rebuilt generation clears the previous truncation marker',()=>{
  const h=harness();
  const first=session([{role:'user',content:[{type:'text',text:'task'}]},
    ...Array.from({length:300},(_,i)=>assistant(`line ${i}`))]);
  h.records.set('r',{type:'Explore',status:'running',session:first,startedAt:1});
  h.bus.emit('subagents:started',{id:'r'});
  assert(h.latest().runs[0].truncated);
  // Reattaching a different session object rebuilds the generation.
  const second=session([{role:'user',content:[{type:'text',text:'fresh task'}]}]);
  h.records.get('r').session=second;
  h.bus.emit('subagents:started',{id:'r'});
  const run=h.latest().runs.find(r=>r.id==='r');
  assert.equal(run.events[0].text,'fresh task');
  assert.equal(run.truncated,false,'the new generation starts untruncated');
  h.controller.dispose();
});
