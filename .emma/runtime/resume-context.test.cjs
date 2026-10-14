"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const core = require("./resume-context.cjs");

test("task id is exact and preserves underscore suffix", () => {
 assert.equal(core.piIdFromTask("20261013102000_pi_id_foo"), "pi_id_foo");
 assert.throws(() => core.piIdFromTask("../20261013102000_foo"));
});
test("excerpt keeps latest 200 and limits full Unicode character count", () => {
 const data = { directory: "task", piSessionId: "pi", sessionFile: "history.jsonl", leafId: "leaf" };
 const small = core.buildTalk({ ...data, messages: Array.from({length:240},(_,i)=>({role:"user",content:`message-${i}`})) });
 assert(!small.includes("message-39\n"));assert(small.includes("message-239"));
 const huge = core.buildTalk({ ...data, messages:[{role:"system",content:"SECRET"},{role:"assistant",content:[{type:"thinking",thinking:"SECRET"},{type:"text",text:"😀中".repeat(12000)}]}] });
 assert(Array.from(huge).length<=6000);assert(!huge.includes("SECRET"));assert(huge.includes("[truncated]"));
 assert.throws(()=>core.buildTalk({...data,messages:[]}));
});
test("tools distinguish requests from results",()=>{
 assert.match(core.serializeMessage({role:"assistant",content:[{type:"toolCall",id:"c",name:"edit",arguments:{path:"x"}}]}),/completion requires/);
 assert.match(core.serializeMessage({role:"toolResult",toolCallId:"c",toolName:"edit",isError:true,content:"failed"}),/\[error\]/);
});
test("owned files reject links and user-created talk, generated talk can refresh",()=>{
 const root=fs.mkdtempSync(path.join(os.tmpdir(),"emma-talk-"));
 try{
  const id="20261013102000_pi";const dir=path.join(root,".emma","sessions",id);fs.mkdirSync(dir,{recursive:true});
  assert.equal(core.assertOwnedDirectory(root,id),dir);
  const handoff=core.handoffFile(root,dir,{});assert.equal(core.readRegular(handoff,true),null);
  assert.throws(()=>core.handoffFile(root,dir,{handoff:"../escape.md"}));
  fs.writeFileSync(path.join(dir,"talk.md"),"user notes");assert.throws(()=>core.writeTalk(dir,core.TALK_MARKER+"\nhello"));
  fs.unlinkSync(path.join(dir,"talk.md"));core.writeTalk(dir,core.TALK_MARKER+"\none");core.writeTalk(dir,core.TALK_MARKER+"\ntwo");assert.match(fs.readFileSync(path.join(dir,"talk.md"),"utf8"),/two$/);
  assert.match(core.continueMessage(dir,handoff,"handoff"),/阅读 handoff/);
 }finally{fs.rmSync(root,{recursive:true,force:true})}
});

test("long tool results retain compact call association within full budget",()=>{
 const data={directory:"task",piSessionId:"pi",sessionFile:"s.jsonl",leafId:"leaf"};
 const output=core.buildTalk({...data,messages:[{role:"assistant",content:[{type:"toolCall",id:"call-1",name:"bash",arguments:{command:"cargo test"}}]},{role:"toolResult",toolCallId:"call-1",toolName:"bash",content:"long output ".repeat(4000)}]});
 assert(Array.from(output).length<=6000);assert(output.includes("cargo test"));assert(output.includes("Tool result call-1"));assert(output.includes("[truncated]"));
 const missing=core.buildTalk({...data,messages:[{role:"toolResult",toolCallId:"old",toolName:"bash",content:"returned"}]});
 assert(missing.includes("call not present in effective excerpt window"));
});
