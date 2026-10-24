import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { createSubagentSender } from './subagent_sender.mjs';
const wait = ms => new Promise(resolve=>setTimeout(resolve,ms));
const snapshot = (seq,id='r') => ({v:1,session_id:'root',epoch:'epoch',seq,partial:true,runs:[{id,events:[]}]});
test('spawn failure and nonzero exit retry final batch, then replay it',async()=>{
  const attempts=[];
  const spawn=()=>{
    const child=new EventEmitter();child.stdin=new EventEmitter();child.kill=()=>child.emit('close',1);
    child.stdin.end=value=>{attempts.push(JSON.parse(value));queueMicrotask(()=>{
      if(attempts.length===1)child.emit('error',Error('spawn'));
      else child.emit('close',attempts.length===2?1:0);
    });};return child;
  };
  const sender=createSubagentSender('exe','pi',spawn);
  try {sender.send(snapshot(1));await wait(1050);assert.equal(attempts.length,4);assert(attempts.every(s=>s.seq===1));}
  finally{sender.dispose();}
});
test('failed transport bounds pending output without dropping identities',async()=>{
  const attempts=[];let release;
  const spawn=()=>{
    const child=new EventEmitter();child.stdin=new EventEmitter();child.kill=()=>{};
    child.stdin.end=value=>{attempts.push(JSON.parse(value));if(attempts.length===1)release=()=>child.emit('close',0);else queueMicrotask(()=>child.emit('close',0));};return child;
  };
  const sender=createSubagentSender('exe','pi',spawn);
  try {
    sender.send(snapshot(1,'first'));
    for(let i=0;i<50;i++)sender.send({...snapshot(i+2,`r${i}`),runs:[{id:`r${i}`,events:[{text:'x'.repeat(100000)}]}]});
    release();await wait(3300);
    const retained=new Map();for(const batch of attempts)for(const run of batch.runs)retained.set(run.id,run);
    assert.equal(retained.size,51);
    assert(retained.get('r0').truncated);
    const bytes=[...retained.values()].reduce((sum,r)=>sum+Buffer.byteLength(JSON.stringify(r.events)),0);
    assert(bytes<=4*1024*1024+1024);
  }finally{sender.dispose();}
});
test('pending distinct identities are not overwritten, same identity updates coalesce',async()=>{
  const attempts=[];let release;
  const spawn=()=>{
    const child=new EventEmitter();child.stdin=new EventEmitter();child.kill=()=>{};
    child.stdin.end=value=>{attempts.push(JSON.parse(value));if(attempts.length===1)release=()=>child.emit('close',0);else queueMicrotask(()=>child.emit('close',0));};return child;
  };
  const sender=createSubagentSender('exe','pi',spawn);
  try {
    sender.send(snapshot(1,'a'));sender.send(snapshot(2,'b'));sender.send(snapshot(3,'c'));sender.send({...snapshot(4,'b'),runs:[{id:'b',events:[{text:'latest'}]}]});
    release();await wait(230);
    assert(attempts.some(s=>s.runs.some(r=>r.id==='a')));
    assert(attempts.some(s=>s.runs.some(r=>r.id==='c')));
    assert(attempts.some(s=>s.runs.some(r=>r.id==='b'&&r.events[0]?.text==='latest')));
  }finally{sender.dispose();}
});

test('dispose drains the in-flight batch instead of killing it and never reschedules',async()=>{
  const attempts=[];let release;let killed=0;
  const spawn=()=>{
    const child=new EventEmitter();child.stdin=new EventEmitter();
    child.kill=()=>{killed++;};
    child.stdin.end=value=>{attempts.push(JSON.parse(value));release=()=>child.emit('close',0);};return child;
  };
  const sender=createSubagentSender('exe','pi',spawn);
  sender.send(snapshot(1));
  sender.dispose();          // the batch is still in flight — it must survive
  release();                 // the hook child completes after dispose
  await wait(120);           // a reschedule would have fired by now
  assert.equal(attempts.length,1);
  assert.equal(killed,0,'dispose must not kill the draining child');
});
