
(function(){
  const $=s=>document.querySelector(s);
  const speedBtn=$('#speed'), themeBtn=$('#theme');
  let speed=1;
  const dur=ms=>ms/speed;
  const wait=ms=>new Promise(r=>setTimeout(r,dur(ms)));

  speedBtn.addEventListener('click',e=>{
    const b=e.target.closest('button'); if(!b)return;
    speed=Number(b.dataset.speed);
    [...speedBtn.children].forEach(x=>x.setAttribute('aria-pressed',String(x===b)));
  });
  themeBtn.addEventListener('click',e=>{
    const b=e.target.closest('button'); if(!b)return;
    document.documentElement.dataset.theme=b.dataset.theme;
    [...themeBtn.children].forEach(x=>x.setAttribute('aria-pressed',String(x===b)));
  });

  function el(tag,cls,html){const e=document.createElement(tag);if(cls)e.className=cls;if(html!=null)e.innerHTML=html;return e}

  // 1 · rail selection
  function buildRail(id,mode){
    const root=$('#'+id);
    const pill=el('div','rail-pill'); root.appendChild(pill);
    const labels=['pi · emma','npm run dev','vim machine.rs','ssh prod'];
    const rows=labels.map((x,i)=>{const r=el('div','rail-row','<span class="sq"></span><span>'+x+'</span>');root.appendChild(r);return r});
    let active=0;
    function paint(idx){active=idx;rows.forEach((r,i)=>r.classList.toggle('on',i===active));pill.style.transform='translateY('+(idx*32)+'px)';
      if(mode==='tty'){pill.style.transition='transform '+dur(240)+'ms var(--ease-sticky)';}
      else{pill.style.transition='transform '+dur(150)+'ms var(--ease-out)';}
    }
    paint(0);
    return ()=>paint((active+1)%rows.length);
  }
  const rexRail=buildRail('rex-rail','rex'), ttyRail=buildRail('tty-rail','tty');
  const bestRail=buildRail('best-rail','best');

  // pane grid utility
  function buildPanes(id){
    const root=$('#'+id); root.innerHTML='';
    const a=el('div','pane','<div class="title">pane A · zsh</div><span class="out">❯ git status</span>');
    const b=el('div','pane','<div class="title">pane B · claude</div><span class="out">❯ </span><span class="caret"></span>');
    root.append(a,b); return {root,a,b};
  }

  // 2 · terminal content switch
  const TERM_COPY=[
    'pi / essrj\nProxy enabled: http://127.0.0.1:7890\n→ essrj  main  ●\n❯ ',
    'npm run dev\n> essrj-web@0.1.0 dev\n  VITE v6.0 ready in 342 ms\n  ➜  Local: http://localhost:5173/\n❯ ',
    'vim machine.rs\n 1  pub struct Machine {\n 2      pub workspaces: Vec<Workspace>,\n 3  }\n-- INSERT --',
    'ssh prod\nLast login: Tue Dec  2 09:14:03 2026\nroot@prod:~# ',
  ];
  function buildTermCompare(id,mode){
    const root=$('#'+id); root.innerHTML='';
    const tabs=el('div','term-tabs');
    const labels=['pi','dev','vim','ssh'];
    const tabEls=labels.map((label,i)=>{const t=el('button','term-tab',label);t.type='button';t.addEventListener('click',()=>selectTerm(i));tabs.appendChild(t);return t});
    const copy=el('div','term-copy');
    root.append(tabs,copy);
    let active=0;
    function paint(){
      tabEls.forEach((t,i)=>t.classList.toggle('on',i===active));
      copy.textContent=TERM_COPY[active];
    }
    function selectTerm(i){
      active=i%TERM_COPY.length;
      tabEls.forEach((t,k)=>t.classList.toggle('on',k===active));
      if(mode==='best'){
        copy.style.transition='none'; copy.style.opacity='1'; copy.textContent=TERM_COPY[active];
        tabEls.forEach(t=>{t.style.transition='none'});
        const onTab=tabEls[active];
        void onTab.offsetWidth;
        onTab.style.transition='border-color '+dur(150)+'ms var(--ease-out),background '+dur(150)+'ms var(--ease-out),color '+dur(150)+'ms var(--ease-out)';
      }else if(mode==='tty'){
        copy.style.transition='none'; copy.style.opacity='0';
        copy.textContent=TERM_COPY[active];
        void copy.offsetWidth;
        copy.style.transition='opacity '+dur(140)+'ms var(--ease-sticky)';
        copy.style.opacity='1';
      }else{
        copy.style.transition='none'; copy.style.opacity='1'; copy.textContent=TERM_COPY[active];
      }
    }
    paint();
    return ()=>selectTerm(active+1);
  }
  const bestFocus=buildTermCompare('best-term','best');

  // 3 · active border
  function buildBorderDemo(id,mode){
    const root=$('#'+id); root.innerHTML='';
    const overlay=el('div','focus-overlay'); root.appendChild(overlay);
    const a=el('div','pane','<div class="title">pane A · zsh</div><span class="out">❯ git status</span>');
    const b=el('div','pane','<div class="title">pane B · claude</div><span class="out">❯ claude</span>');
    root.append(a,b);
    let n=0;
    function place(animate){
      const target=n===0?a:b;
      const r=target.getBoundingClientRect(), rr=root.getBoundingClientRect();
      const left=r.left-rr.left, top=r.top-rr.top;
      if(!animate){overlay.style.transition='none';overlay.style.left=left+'px';overlay.style.top=top+'px';overlay.style.width=r.width+'px';overlay.style.height=r.height+'px';return}
      overlay.style.transition=mode==='rex'
        ?'left '+dur(150)+'ms var(--ease-out),top '+dur(150)+'ms var(--ease-out),width '+dur(150)+'ms var(--ease-out),height '+dur(150)+'ms var(--ease-out)'
        :'none';
      overlay.style.left=left+'px';overlay.style.top=top+'px';overlay.style.width=r.width+'px';overlay.style.height=r.height+'px';
    }
    requestAnimationFrame(()=>place(false));
    window.addEventListener('resize',()=>place(false));
    return ()=>{n=(n+1)%2;requestAnimationFrame(()=>place(true))};
  }
  const rexBorderNext=buildBorderDemo('rex-border','rex');

  // 4 · inactive fade
  const rexDim=buildPanes('rex-dim');
  let dimOn=false;
  function dimToggle(){
    dimOn=!dimOn;
    [rexDim.a,rexDim.b].forEach((p,i)=>{p.style.transition='opacity '+dur(180)+'ms var(--ease-out)';p.style.opacity=(dimOn&&i===1)?'.48':'1'});
  }

  // 5 · split
  function buildSplit(id){const root=$('#'+id);root.innerHTML='';const s=el('div','split');const l=el('div','left','<div class="title">main pane</div>❯ vim file.rs');const r=el('div','right','<div class="title">new pane</div>❯ npm test');s.append(l,r);root.appendChild(s);return r}
  const rexSplit=buildSplit('rex-split'), ttySplit=buildSplit('tty-split');
  let splitOpen=false;
  function splitToggle(){
    splitOpen=!splitOpen;
    const target=splitOpen?'38%':'0%';
    rexSplit.style.transition='flex-basis '+dur(240)+'ms var(--ease-out),opacity '+dur(180)+'ms var(--ease-out)';
    rexSplit.style.flexBasis=target; rexSplit.style.opacity=splitOpen?'1':'0';
    ttySplit.style.transition='flex-basis '+dur(220)+'ms var(--ease-sticky),opacity '+dur(160)+'ms var(--ease-sticky)';
    ttySplit.style.flexBasis=target; ttySplit.style.opacity=splitOpen?'1':'0';
  }

  // 6 · sidebar reveal
  function buildShell(id){const root=$('#'+id);root.innerHTML='';const side=el('div','sidebar','<b>session</b><br>tab A<br>tab B<br>tab C');const ws=el('div','workspace','❯ echo "workspace takes or gives columns"\noutput stays stable while sidebar moves');root.append(side,ws);return side}
  const rexSide=buildShell('rex-sidebar'), ttySide=buildShell('tty-sidebar');
  let sideOpen=true;
  function sidebarToggle(){
    sideOpen=!sideOpen;
    const w=sideOpen?'78px':'0px';
    rexSide.style.transition='width '+dur(220)+'ms var(--ease-out),opacity '+dur(180)+'ms var(--ease-out)';
    rexSide.style.width=w; rexSide.style.opacity=sideOpen?'1':'0';
    ttySide.style.transition='width '+dur(300)+'ms var(--ease-sticky),opacity '+dur(220)+'ms var(--ease-sticky),transform '+dur(300)+'ms var(--ease-sticky)';
    ttySide.style.width=w; ttySide.style.opacity=sideOpen?'1':'0'; ttySide.style.transform=sideOpen?'translateX(0)':'translateX(-6px)';
  }

  // 7 · tabs close
  function buildTabs(id){const root=$('#'+id);root.innerHTML='';const names=['api','deploy','tests'];return names.map(n=>{const c=el('div','chip','<span>'+n+'</span><span class="x">×</span>');if(n==='deploy')c.classList.add('on');root.appendChild(c);return c})}
  const rexTabs=buildTabs('rex-tabs'), ttyTabs=buildTabs('tty-tabs');
  function closeTab(chips,mode){
    const c=chips.find(x=>x.classList.contains('on'))||chips[0];
    if(!c||c.classList.contains('removing'))return;
    const w=c.getBoundingClientRect().width+'px';
    c.style.setProperty('--removing-w',w);
    c.style.transition=mode==='rex'?'width '+dur(160)+'ms var(--ease-out),opacity '+dur(120)+'ms var(--ease-out),margin '+dur(160)+'ms var(--ease-out)':'width '+dur(190)+'ms var(--ease-sticky),opacity '+dur(140)+'ms var(--ease-sticky),margin '+dur(190)+'ms var(--ease-sticky)';
    c.classList.add('removing');
  }

  // 8 · activity
  function buildActivity(id,kind){const root=$('#'+id);root.innerHTML='';const t=el('div','tab-icon '+(kind==='rex'?'rex-blocked':'tty-blocked'),'<span class="mark">!</span><span class="msg">needs input</span>');root.appendChild(t);return t}
  const rexAct=buildActivity('rex-activity','rex'), ttyAct=buildActivity('tty-activity','tty');
  let actOn=true;
  function activityToggle(){
    actOn=!actOn;
    rexAct.classList.toggle('rex-blocked',actOn);
    rexAct.querySelector('.msg').style.animation=actOn?'':'none';
    ttyAct.querySelector('.mark').style.opacity=actOn?'1':'.55';
  }

  // 9 · toast
  function buildToast(id,cls){const root=$('#'+id);root.innerHTML='';const t=el('div','toast '+cls,'Claude Code needs your input');root.appendChild(t);return t}
  const rexToast=buildToast('rex-toast','rex'), ttyToast=buildToast('tty-toast','tty');
  function showToast(t){t.classList.remove('show');void t.offsetWidth;t.classList.add('show');setTimeout(()=>t.classList.remove('show'),dur(1600))}

  const actions={
    'rex-rail-next':rexRail,'tty-rail-next':ttyRail,'best-rail-next':bestRail,
    'best-focus-next':bestFocus,
    'rex-border-next':rexBorderNext,
    'rex-dim-toggle':dimToggle,
    'rex-split-toggle':splitToggle,'tty-split-toggle':splitToggle,
    'rex-sidebar-toggle':sidebarToggle,'tty-sidebar-toggle':sidebarToggle,
    'rex-tab-close':()=>closeTab(rexTabs,'rex'),'tty-tab-close':()=>closeTab(ttyTabs,'tty'),
    'rex-activity-toggle':activityToggle,'tty-activity-toggle':activityToggle,
    'rex-toast-show':()=>showToast(rexToast),'tty-toast-show':()=>showToast(ttyToast),
  };
  document.addEventListener('click',e=>{const b=e.target.closest('[data-act]');if(!b)return;actions[b.dataset.act]&&actions[b.dataset.act]()});

  $('#playAll').addEventListener('click',async()=>{
    for(const fn of [rexRail,ttyRail,bestRail,bestFocus,rexBorderNext,dimToggle,splitToggle,sidebarToggle,()=>closeTab(rexTabs,'rex'),()=>closeTab(ttyTabs,'tty'),activityToggle,()=>showToast(rexToast),()=>showToast(ttyToast)]){
      fn(); await wait(180);
    }
  });
})();
