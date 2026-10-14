"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { createRequire } = require("node:module");
const piRoot = process.env.PI_TEST_PACKAGE || "D:/Apps/Scoop/persist/node/npm/global/node_modules/@earendil-works/pi-coding-agent";
const piRequire = createRequire(path.join(piRoot,"package.json"));
const {createJiti}=piRequire("jiti");
const jiti=createJiti(__filename,{moduleCache:false,alias:{"@earendil-works/pi-coding-agent":path.join(piRoot,"dist/index.js"),"@earendil-works/pi-tui":piRequire.resolve("@earendil-works/pi-tui")}});
const loaded=jiti.import("./resume.ts");
const emmaRoot=path.resolve(__dirname,"..");

async function fixture(status="hunt",choice={action:"continue"},handoff=false){
 const {registerResume}=await loaded;
 const root=fs.mkdtempSync(path.join(os.tmpdir(),"emma-resume-"));
 const task="20261013102000_test-pi";const directory=path.join(root,".emma","sessions",task);fs.mkdirSync(directory,{recursive:true});
 const command=status==="stashed"?"hunt":status;
 fs.writeFileSync(path.join(directory,"status.json"),JSON.stringify({status,command,intent:"test task",updatedAt:"2026-10-13T10:20:00Z"}));
 if(handoff)fs.writeFileSync(path.join(directory,"handoff.md"),"continue test task");
 const events={};const commands={};const sent=[];const notices=[];
 const entries=[{type:"message",id:"one",parentId:null,timestamp:"2026-10-13T10:00:00Z",message:{role:"user",content:"implement test task",timestamp:1}},{type:"message",id:"two",parentId:"one",timestamp:"2026-10-13T10:00:01Z",message:{role:"assistant",content:[{type:"text",text:"checking code"}],timestamp:2}}];
 let leaf="two";
 const manager={getSessionId:()=>"test-pi",getSessionFile:()=>path.join(root,"test-pi.jsonl"),getLeafId:()=>leaf,getEntries:()=>entries};
 let afterUI=()=>{};
 const ctx={cwd:root,mode:"tui",hasUI:true,isProjectTrusted:()=>true,sessionManager:manager,ui:{notify:(...x)=>notices.push(x),custom:async()=>{afterUI();return choice}}};
 const pi={registerFlag:()=>{},registerCommand:(n,d)=>commands[n]=d,on:(n,f)=>(events[n]||=[]).push(f),getFlag:()=>task,sendUserMessage:m=>sent.push(m)};
 registerResume(pi,emmaRoot);
 return {root,directory,task,ctx,events,commands,sent,notices,entries,setLeaf:x=>leaf=x,setAfterUI:f=>afterUI=f,run:()=>commands["emma-resume"].handler(task,ctx),cleanup:()=>fs.rmSync(root,{recursive:true,force:true})};
}

test("active phase exports talk and handoff presence does not override it",async()=>{
 const f=await fixture("hunt",{action:"continue"},true);try{await f.run();assert.equal(f.sent.length,1);assert.match(f.sent[0],/Talk：/);assert(fs.existsSync(path.join(f.directory,"talk.md")));}finally{f.cleanup()}
});
test("stashed handoff preferred and missing handoff exports talk",async()=>{
 for(const present of [true,false]){const f=await fixture("stashed",{action:"continue"},present);try{await f.run();assert.match(f.sent[0],present?/Handoff：/:/Talk：/);assert.equal(fs.existsSync(path.join(f.directory,"talk.md")),!present);}finally{f.cleanup()}}
});
test("open, cancel and literal custom input do not create talk",async()=>{
 for(const choice of [{action:"open"},{action:"cancel"},{action:"custom",text:"先只读 <script> & 不要施工"}]){const f=await fixture("stashed",choice);try{await f.run();assert.equal(f.sent.length,choice.action==="custom"?1:0);assert(!fs.existsSync(path.join(f.directory,"talk.md")))}finally{f.cleanup()}}
});
test("changed branch or status refuses stale selection",async()=>{
 for(const change of [f=>f.setLeaf("one"),f=>fs.writeFileSync(path.join(f.directory,"status.json"),"{}")]){const f=await fixture();try{f.setAfterUI(()=>change(f));await assert.rejects(f.run());assert.equal(f.sent.length,0);assert(!fs.existsSync(path.join(f.directory,"talk.md")))}finally{f.cleanup()}}
});
test("projection never reintroduces removed/replaced messages",async()=>{
 const f=await fixture();try{f.entries.push({type:"context_edit",id:"three",parentId:"two",timestamp:"2026-10-13T10:00:02Z",targetId:"one",replacement:{content:"safe replacement"}});f.setLeaf("three");await f.run();const body=fs.readFileSync(path.join(f.directory,"talk.md"),"utf8");assert(body.includes("safe replacement"));assert(!body.includes("implement test task"));}finally{f.cleanup()}
});
test("noninteractive, released and overwrite failure do not submit",async()=>{
 const f=await fixture();try{f.ctx.mode="rpc";await assert.rejects(f.run());f.ctx.mode="tui";fs.writeFileSync(path.join(f.directory,"talk.md"),"my notes");await assert.rejects(f.run());assert.equal(f.sent.length,0);}finally{f.cleanup()}
 const closed=await fixture("released");try{await assert.rejects(closed.run());assert.equal(closed.sent.length,0)}finally{closed.cleanup()}
});
test("startup flag invokes selection once without positional model prompt",async()=>{
 const f=await fixture("stashed",{action:"open"});try{await f.events.session_start[0]({},f.ctx);await f.events.session_start[0]({},f.ctx);assert.equal(f.sent.length,0);assert.equal(f.notices.length,0)}finally{f.cleanup()}
});

test("custom requirements preserve target protection without continuation consent",async()=>{
 for(const status of ["stashed","hunt","completed"]){
  const f=await fixture(status,{action:"custom",text:"先检查指定任务，不要自动继续"});
  try{
   const other=path.join(f.root,".emma","sessions","20261014102000_test-pi");fs.mkdirSync(other);
   fs.writeFileSync(path.join(other,"status.json"),JSON.stringify({status:"hunt",command:"hunt",intent:"other task",updatedAt:"2026-10-14T10:20:00Z"}));
   await f.run();
   const start=f.events.before_agent_start[0]({},f.ctx);assert(start.message.content.includes(f.directory));assert(!start.message.content.includes("用户已确认继续"));
   const block=f.events.tool_call[0]({toolName:"write",input:{path:"x"}},f.ctx);assert.equal(block.block,true);
   assert(!fs.existsSync(path.join(f.directory,"talk.md")));
  }finally{f.cleanup()}
 }
});
test("unsupported startup mode writes an observable error with zero submissions",async()=>{
 const f=await fixture();const write=process.stderr.write;let output="";
 try{f.ctx.mode="print";process.stderr.write=text=>{output+=text;return true};await f.events.session_start[0]({},f.ctx);assert.match(output,/交互式终端/);assert.equal(f.sent.length,0)}finally{process.stderr.write=write;f.cleanup()}
});

test("native view wraps exact task identity, exposes input and supports Shift+Tab",async()=>{
 const {ResumeView}=await jiti.import("./resume-view.ts");
 const chosen=[];const theme={fg:(_token,text)=>text,bg:(_token,text)=>text};
 const directory="D:/very/long/project/.emma/sessions/20261013102000_exact-task";
 const view=new ResumeView({requestRender:()=>{}},theme,{title:"任务标题 中文😀",directory,status:"stashed",canContinue:true,canOpen:true,source:"读取交接"},x=>chosen.push(x));
 view.focused=true;
 const rendered=view.render(36).join("\n");assert(rendered.replace(/\s/g,"").includes("20261013102000_exact-task"));assert(rendered.includes("直接输入"));assert(!rendered.includes("\x1b[7m"));
 view.handleInput("\x1b[Z");view.handleInput("你好😀");view.handleInput("\r");
 assert.equal(chosen[0].action,"custom");assert.equal(chosen[0].text,"你好😀");
});

test("custom target survives automatic continuation and releases only on settlement",async()=>{
 for(const status of ["stashed","completed","plan"]){
  const f=await fixture(status,{action:"custom",text:"只总结这个任务"});
  try{
   await f.run();
   const write={toolName:"write",input:{path:"x"}};
   assert.equal(f.events.tool_call[0](write,f.ctx).block,true);
   for(const handler of f.events.agent_end || []) handler({messages:[{role:"assistant",stopReason:"error"}]},f.ctx);
   assert.equal(f.events.tool_call[0](write,f.ctx).block,true);
   assert(f.events.before_agent_start[0]({},f.ctx).message.content.includes(f.directory));
   f.events.agent_settled[0]({aborted:false},f.ctx);
   assert.equal(f.events.tool_call[0]({toolName:"next",input:{c:"shape",p:"user approved new task"}},f.ctx),undefined);
  }finally{f.cleanup()}
 }
});
test("settlement does not remove confirmed continuation protection before adoption",async()=>{
 const f=await fixture("stashed");
 try{await f.run();f.events.agent_settled[0]({aborted:false},f.ctx);assert.equal(f.events.tool_call[0]({toolName:"write",input:{path:"x"}},f.ctx).block,true);}finally{f.cleanup()}
});
