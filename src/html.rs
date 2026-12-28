const STYLE: &str = r#"
:root{
  --s1:4px;--s2:8px;--s3:12px;--s4:16px;--s5:24px;--rail-w:3px;
  --h:32px;--row:36px;--fs:13px;
  --mono:ui-monospace,"SF Mono",Menlo,Consolas,monospace;--sans:system-ui,sans-serif;
  --bg:#f6f5f2;--panel:#fff;--ink:#1d1d1b;--muted:#6b6a66;--line:#e2e0da;--line2:#c8c5bb;
  --agent:#3b5bdb;--agent-bg:#eef1fd;--me:#2b7a3b;--me-bg:#ebf7ee;
  --warn:#a85400;--warn-bg:#fff4e6;--bad:#c92a2a;--code:#f0efea;--onfill:#fff;
  --screen:#111;
}
@media (prefers-color-scheme:dark){:root:not([data-theme="light"]){
  --bg:#111111;--panel:#171716;--ink:#e6e5e0;--muted:#8f8d86;--line:#2a2927;--line2:#3d3c38;
  --agent:#91a7ff;--agent-bg:#1b2138;--me:#8ce99a;--me-bg:#16281b;
  --warn:#ffa94d;--warn-bg:#2e2212;--bad:#ff8787;--code:#1d1d1b;--onfill:#0b0b0a;
}}
@media (max-width:799px){:root{--h:44px;--row:48px}}
*{box-sizing:border-box}
body{margin:0;position:relative;min-height:100vh;min-height:100dvh;background:var(--bg);color:var(--ink);font:14px/1.45 var(--sans);display:flex;flex-direction:column}
body>*{flex:none}
a{color:var(--agent)}
code,pre,kbd,button,input,select,textarea,.mono{font-family:var(--mono)}
h1,h2,h3{font-family:var(--mono)}
[hidden]{display:none!important}

.navbar{position:fixed;top:0;left:0;right:0;height:2px;overflow:hidden;z-index:30;opacity:0;pointer-events:none}
.is-navigating .navbar{opacity:1}
.navbar::before{content:"";position:absolute;top:0;bottom:0;width:35%;background:var(--agent);animation:slide 1s ease-in-out infinite}
@keyframes slide{0%{left:-35%}100%{left:100%}}
.top{display:flex;align-items:center;gap:var(--s3);padding:0 var(--s4);min-height:44px;border-bottom:1px solid var(--line2);background:var(--panel);flex-wrap:wrap}
.top h1{font-size:13px;margin:0;font-weight:600;color:var(--agent);overflow-wrap:anywhere}
.top h1::before{content:"$ ";color:var(--muted);font-weight:400}
.top .sub{color:var(--muted);font:12px var(--mono)}
.top nav.dnav{display:flex;align-items:stretch;margin-left:auto}
.top nav.dnav a,.top nav.dnav button{display:inline-flex;align-items:center;gap:var(--s2);min-height:44px;padding:0 var(--s3);font:13px var(--mono);color:var(--muted);text-decoration:none;border:0;border-bottom:2px solid transparent;background:none;border-radius:0;cursor:pointer}
.top nav.dnav a[aria-current]{color:var(--ink);border-bottom-color:var(--agent)}
.top nav.dnav a.finder{color:var(--ink);margin-right:var(--s2)}
.top nav.dnav a.finder .box{display:inline-flex;align-items:center;gap:var(--s2);height:var(--h);padding:0 var(--s3);border:1px solid var(--line2);color:var(--muted)}
.top nav.dnav form{margin:0;display:flex}
.top nav.dnav a.pending{color:var(--ink)}
@media (max-width:799px){
  .top{padding:0 var(--s3)}
  .top nav.dnav{display:none}
}
kbd{font:11px var(--mono);border:1px solid var(--line2);padding:0 var(--s1);color:var(--muted);background:var(--panel);line-height:16px;display:inline-block}

.tabbar{display:none;margin-top:auto;position:sticky;bottom:0;z-index:14}
@media (max-width:799px){
  .tabbar{display:grid;grid-template-columns:repeat(5,1fr);border-top:1px solid var(--line2);background:var(--panel)}
  body>.page,body>.layout{flex:1 0 auto}
}
.tabbar .tab{display:flex;flex-direction:column;align-items:center;justify-content:center;gap:var(--s1);min-height:48px;padding:var(--s1) 0;border:0;border-top:2px solid transparent;margin-top:-1px;border-radius:0;background:none;color:var(--muted);font:11px var(--mono);text-decoration:none;cursor:pointer;height:auto;width:100%}
.tabbar .tab[aria-current],.tabbar .more.open>.tab{color:var(--ink);border-top-color:var(--agent)}
.tabbar .tab[aria-current] svg,.tabbar .more.open>.tab svg{color:var(--agent)}
.tabbar svg{width:20px;height:20px;fill:none;stroke:currentColor;stroke-width:1.6;stroke-linecap:square}
.tabbar .more{position:relative;display:flex}
.sheet{display:none;position:absolute;right:var(--s2);bottom:calc(100% + var(--s2));min-width:200px;background:var(--panel);border:1px solid var(--line2);z-index:15}
.more.open .sheet{display:grid}
.sheet a,.sheet button{display:flex;align-items:center;gap:var(--s3);min-height:48px;padding:0 var(--s4);font:13px var(--mono);color:var(--ink);text-decoration:none;border:0;border-top:1px solid var(--line);border-radius:0;background:none;justify-content:flex-start;width:100%;height:auto}
.sheet>:first-child{border-top:0}
.sheet form{margin:0}
.sheet svg{width:18px;height:18px;fill:none;stroke:currentColor;stroke-width:1.6;stroke-linecap:square}
.sheet button{color:var(--bad)}
.scrim{position:fixed;inset:0;background:rgba(0,0,0,.45);z-index:12}

.page{padding:var(--s4);display:grid;gap:var(--s4);align-content:start}
.page #blocks{display:grid;gap:var(--s4);align-content:start}
.page.narrow{max-width:900px}
@media (max-width:799px){.page{padding:var(--s3)}}
.layout{display:grid;grid-template-columns:minmax(320px,38%) minmax(0,1fr);align-items:start}
.layout>*{min-width:0}
.layout aside{border-right:1px solid var(--line2);min-height:420px;padding:var(--s4)}
.layout main{padding:var(--s4);display:grid;gap:var(--s3)}
@media (max-width:799px){.layout{display:block}.layout aside{display:none}.layout main{padding:var(--s3)}}
a.back{font:13px var(--mono);text-decoration:none;display:inline-flex;align-items:center;min-height:var(--h)}
footer.meta{padding:var(--s3) var(--s4);border-top:1px solid var(--line);color:var(--muted);font:11px var(--mono)}
h2.sec{display:flex;align-items:baseline;gap:var(--s3);font-size:12px;font-weight:600;margin:0;color:var(--muted);text-transform:uppercase;letter-spacing:.06em;padding-bottom:var(--s2);border-bottom:1px solid var(--line2)}
h2.sec .n{margin-left:auto;text-transform:none;letter-spacing:0;font-weight:400}
h2.sec.name{text-transform:none;letter-spacing:0;font-size:13px;color:var(--ink)}
h3.grp{font:600 12px var(--mono);color:var(--muted);margin:var(--s3) 0 0;padding:var(--s1) var(--s3);border-bottom:1px solid var(--line)}
div>h3.grp:first-child{margin:0}
h3.grp+.rows{border-top:0}
.note{color:var(--muted);font-size:13px;margin:0}
.policy{font:12px var(--mono);color:var(--muted)}
.policy code{word-break:break-all}
.err{color:var(--bad)}
.page>p.err,.layout main>p.err{margin:0;font-size:13px}

input,select,textarea{height:var(--h);padding:0 var(--s2);border:1px solid var(--line2);border-radius:0;background:var(--panel);color:var(--ink);font-size:var(--fs);min-width:0}
textarea{height:auto;padding:var(--s2);line-height:1.4}
input[type=checkbox]{width:18px;height:18px;padding:0;accent-color:var(--agent)}
input:focus,select:focus,textarea:focus{outline:2px solid var(--agent);outline-offset:-1px;border-color:var(--agent)}
input.invalid{border-color:var(--bad);outline:1px solid var(--bad);outline-offset:-2px}
input::placeholder,textarea::placeholder{color:var(--muted);opacity:.8}
button,.btn{display:inline-flex;align-items:center;justify-content:center;gap:var(--s2);height:var(--h);padding:0 var(--s3);border:1px solid var(--line2);border-radius:0;background:var(--panel);color:var(--ink);font-size:var(--fs);cursor:pointer;white-space:nowrap;text-decoration:none;position:relative}
a.btn{color:var(--agent)}
button:hover{border-color:var(--muted)}
button.primary{background:var(--agent);border-color:var(--agent);color:var(--onfill)}
button.ok{background:var(--me);border-color:var(--me);color:var(--onfill)}
button.no{color:var(--bad)}
button[disabled],button.is-working{cursor:progress;opacity:1}
button.is-working{background-image:repeating-linear-gradient(135deg,rgba(255,255,255,.0) 0 6px,rgba(127,127,127,.22) 6px 12px);background-size:34px 34px;animation:stripes .9s linear infinite}
button.is-working:not(.primary):not(.ok){background-color:var(--code);color:var(--muted)}
button.is-working.no{color:var(--bad)}
@keyframes stripes{to{background-position:34px 0}}
button.off{opacity:.45;cursor:not-allowed}
.spin::before{content:"⠋";display:inline-block;width:1ch;animation:brl .8s steps(1) infinite}
@keyframes brl{0%{content:"⠋"}10%{content:"⠙"}20%{content:"⠹"}30%{content:"⠸"}40%{content:"⠼"}50%{content:"⠴"}60%{content:"⠦"}70%{content:"⠧"}80%{content:"⠇"}90%{content:"⠏"}}
.cursor{display:inline-block;width:.6em;height:1.1em;background:currentColor;vertical-align:text-bottom;animation:blink 1s steps(1) infinite}
@keyframes blink{50%{opacity:0}}
.skel{display:block;height:10px;background:linear-gradient(90deg,var(--line) 25%,var(--line2) 50%,var(--line) 75%);background-size:300% 100%;animation:shim 1.3s linear infinite;opacity:.7}
@keyframes shim{to{background-position:-300% 0}}
@media (prefers-reduced-motion:reduce){*{animation-duration:.001s!important;animation-iteration-count:1!important}}
.actions{display:flex;gap:var(--s2);flex-wrap:wrap;align-items:center;padding:var(--s2) 0}
.actions input{flex:1;min-width:12rem}
.actions form{margin:0;display:flex}
@media (max-width:799px){
  .actions{display:grid;grid-template-columns:1fr 1fr;grid-auto-flow:dense}
  .actions input,.actions .wide{grid-column:1/-1}
  .actions.one{grid-template-columns:1fr}
  .actions form>button{flex:1}
}
.row{display:flex;gap:var(--s2);flex-wrap:wrap;align-items:center}
.stack{display:grid;gap:var(--s2)}

.rows{border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);background:var(--panel)}
.rows .r{display:grid;grid-template-columns:13ch minmax(0,1fr);gap:0 var(--s3);align-items:center;min-height:var(--row);padding:var(--s1) var(--s3);border-top:1px solid var(--line);border-left:var(--rail-w) solid var(--rail,transparent);text-decoration:none;color:var(--ink);font:var(--fs) var(--mono)}
.rows .r:first-child{border-top:0}
.rows .r:hover{background:var(--agent-bg)}
.rows .r.sel{background:var(--agent-bg);--rail:var(--agent)}
.rows .r b{font-weight:600;overflow-wrap:anywhere}
.rows .r .to{color:var(--muted);margin-left:var(--s2)}
.rows .r .tail{display:block;color:var(--muted);font-size:12px}
.rows .r.btn-row{grid-template-columns:minmax(0,1fr) auto}
.rows .r.btn-row a{color:var(--ink);text-decoration:none}
.rows .r.btn-row a:hover b{text-decoration:underline}
.rows .r.btn-row form{margin:0}
.rows .r.btn-row .busy,article.panel .busy{color:var(--agent);font:var(--fs) var(--mono);display:inline-flex;gap:var(--s2);min-height:var(--h);align-items:center}
.rows .r>.err,.rows .r>.decide{grid-column:1/-1;margin:0;padding:0 0 var(--s2)}
.rows .r.run{--rail:var(--agent)}
.rows .r.dim{opacity:.6}
article.r:target{background:var(--agent-bg);--rail:var(--agent)}
.st,.state{font:12px var(--mono);letter-spacing:.02em;white-space:nowrap}
.st::before,.state::before{content:"";display:inline-block;width:6px;height:6px;margin-right:var(--s2);background:currentColor}
.s-proposed{color:var(--agent)}.s-read{color:var(--warn)}.s-done{color:var(--me)}.s-bad{color:var(--bad)}.s-draft{color:var(--muted)}
.rows .r.p{--rail:var(--agent)}.rows .r.w{--rail:var(--warn)}.rows .r.d{--rail:var(--me)}.rows .r.f{--rail:var(--bad)}
@media (max-width:799px){
  .rows .r{grid-template-columns:12ch minmax(0,1fr);padding:var(--s2) var(--s3)}
  .rows .r.btn-row{grid-template-columns:minmax(0,1fr) auto}
}
.find{display:flex;align-items:center;gap:var(--s3);margin-bottom:var(--s3);flex-wrap:wrap}
.chips{display:flex;gap:0;flex:1;flex-wrap:wrap}
.chips a{display:inline-flex;align-items:center;min-height:var(--h);padding:0 var(--s3);font:12px var(--mono);border:1px solid var(--line2);margin-left:-1px;background:var(--panel);color:var(--muted);text-decoration:none}
.chips a:first-child{margin-left:0}
.chips a.on{background:var(--ink);color:var(--bg);border-color:var(--ink);position:relative}
.find>a{font:13px var(--mono);text-decoration:none;white-space:nowrap;display:inline-flex;align-items:center;min-height:var(--h)}
.find .sline{flex:1}
.sline{font:12px var(--mono);color:var(--muted);padding:0}
.sline b{color:var(--ink);font-weight:600}
.sline .on{color:var(--me)}

.block{background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);border-left:var(--rail-w) solid var(--rail,var(--line2))}
.block.agent{--rail:var(--agent)}.block.me{--rail:var(--me)}
.block.rejected{--rail:var(--muted);background:var(--bg)}
.block.rejected .bhead,.block.rejected .what,.block.rejected .why,.block.rejected pre,.block.rejected summary{color:var(--muted)}
.block.rejected pre{text-decoration:line-through}
.block.rejected .reason{color:var(--ink);font-weight:600}
.bhead{display:flex;gap:var(--s2);align-items:baseline;flex-wrap:wrap;padding:var(--s2) var(--s3);min-height:var(--row);align-content:center;border-bottom:1px solid var(--line);font:var(--fs) var(--mono)}
.bhead input[name=name]{flex:1;min-width:8rem;max-width:16rem}
.bname{font-weight:600}
.bname::after{content:"·";margin-left:var(--s2);color:var(--muted);font-weight:400}
.who{font-weight:600}.agent .who{color:var(--agent)}.me .who{color:var(--me)}
.bhead .st,.bhead .state{margin-left:auto}
.what,.why{padding:var(--s2) var(--s3) 0;font-family:var(--sans)}
.what{font-size:14px}
.why{font-size:13px;color:var(--muted)}
.stopped-line,.why.stopped{color:var(--warn)}
.label{font:11px var(--mono);text-transform:uppercase;letter-spacing:.06em;color:var(--muted);margin:var(--s3) var(--s3) 0;display:flex;gap:var(--s2);align-items:center;min-height:20px}
.label .count,.label .lang{text-transform:none;letter-spacing:0}
.label a.edit{margin-left:auto;text-transform:none;letter-spacing:0;font-size:12px;display:inline-flex;align-items:center;min-height:var(--h);padding:0 var(--s2)}
details.part>summary{list-style:none;cursor:pointer}
details.part>summary.label{gap:var(--s2)}
details.part>summary::-webkit-details-marker{display:none}
details.part>summary::before{content:"▾";color:var(--muted)}
details.part:not([open])>summary::before{content:"▸"}
pre{margin:var(--s2) var(--s3);padding:var(--s2) var(--s3);background:var(--code);font:var(--fs)/1.45 var(--mono);white-space:pre-wrap;overflow-wrap:anywhere;border-left:2px solid var(--line2)}
pre.out{background:transparent;border:1px dashed var(--line2);max-height:calc(20*1.45em + 16px);overflow-y:auto}
pre.out.failed{color:var(--bad)}
pre.out.last-run{max-height:calc(14em + 16px)}
pre.script{max-height:calc(20*1.45em + 16px);overflow-y:auto}
pre .k{color:var(--agent)}pre .s{color:var(--me)}pre .c{color:var(--muted);font-style:italic}pre .n{color:var(--warn)}
pre .var{color:var(--agent);font-weight:600;background:var(--agent-bg);padding:0 var(--s1)}
textarea.code{display:block;width:calc(100% - 2*var(--s3));margin:var(--s2) var(--s3);padding:var(--s2) var(--s3);background:var(--code);color:var(--ink);font:var(--fs)/1.45 var(--mono);resize:vertical}
.block .actions{padding:var(--s2) var(--s3) var(--s3)}
.agentview{font:12px/1.4 var(--mono);color:var(--muted);padding:var(--s2) var(--s3);border-top:1px solid var(--line);margin-top:var(--s1)}
.agentview::before{content:"agent view  ";color:var(--line2)}
code{font-size:12px;background:var(--code);padding:0 var(--s1)}

.panel{background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);padding:var(--s3)}
.panel>h2{font:600 12px var(--mono);margin:0 0 var(--s2);color:var(--muted);text-transform:uppercase;letter-spacing:.06em}
article.panel .row{display:flex;gap:var(--s3);align-items:center;flex-wrap:wrap}
article.panel strong{font:600 14px var(--mono)}
article.panel p{margin:var(--s2) 0}
article.panel .why.stopped{padding:0;margin:var(--s2) 0;font:12px var(--mono)}
article.panel details summary{font:12px var(--mono);color:var(--muted);cursor:pointer;min-height:var(--h);display:flex;align-items:center;gap:var(--s2)}
article.panel pre{margin:var(--s2) 0}
article.panel .label{margin:var(--s3) 0 0}
article.panel:target{border-left:var(--rail-w) solid var(--agent)}

.dot{width:8px;height:8px;background:var(--me);display:inline-block}
.dot.off{background:var(--muted)}
.kind{color:var(--muted);font:12px var(--mono)}
.thr,.srow{display:grid;grid-template-columns:13ch 14ch 13ch minmax(0,1fr) auto;gap:0 var(--s3);align-items:center}
.thr{padding:var(--s1) var(--s3) var(--s1) calc(var(--s3) + var(--rail-w));font:11px var(--mono);text-transform:uppercase;letter-spacing:.06em;color:var(--muted);border-bottom:1px solid var(--line2)}
.sessions{border-top:1px solid var(--line2)}
.sess{border-bottom:1px solid var(--line);border-left:var(--rail-w) solid var(--rail,transparent);background:var(--panel)}
.sess.run{--rail:var(--me)}.sess.bad{--rail:var(--bad)}.sess.starting{--rail:var(--agent)}
.sess .srow{padding:var(--s1) var(--s3);min-height:var(--row);font:var(--fs) var(--mono)}
.srow .nm{font-weight:600;overflow-wrap:anywhere}
.srow .nm a{color:var(--ink);text-decoration:none}
.srow .nm a:hover{text-decoration:underline}
.srow .kind{color:var(--muted);font-size:12px}
.srow .info{color:var(--muted);font-size:12px;min-width:0;overflow-wrap:anywhere}
.srow .acts{display:flex;gap:var(--s2);justify-content:flex-end}
.srow .acts form{margin:0;display:flex;flex:1}
.srow .acts button{width:100%}
.srow .acts a.btn{height:var(--h)}
.srow.short{grid-template-columns:13ch 14ch 13ch minmax(0,1fr) auto}
.ssub{padding:0 var(--s3) var(--s2) calc(13ch + 2*var(--s3) + var(--rail-w));font:12px var(--mono);color:var(--muted);display:flex;gap:var(--s3);flex-wrap:wrap;align-items:center}
.ssub code{word-break:break-all}
.ssub a{font:12px var(--mono);display:inline-flex;align-items:center;min-height:var(--h)}
details.set{border-top:1px solid var(--line)}
details.set>summary{list-style:none;cursor:pointer;display:flex;align-items:center;gap:var(--s3);padding:0 var(--s3);min-height:var(--h);font:12px var(--mono);color:var(--muted)}
details.set>summary::-webkit-details-marker{display:none}
details.set>summary .tog{margin-left:auto;color:var(--agent)}
details.set>summary .tog::before{content:"▸ "}
details.set[open]>summary .tog::before{content:"▾ "}
.sform{display:grid;grid-template-columns:repeat(5,minmax(0,1fr));gap:var(--s3);padding:var(--s3) var(--s3) var(--s4) calc(13ch + 2*var(--s3) + var(--rail-w))}
.sform .f,.nform .f{display:grid;gap:var(--s1);align-content:start;min-width:0}
.sform .f.w,.nform .f.w{grid-column:1/-1}
.nform .f.c2{grid-column:span 2}
.sform label,.nform label{font:11px var(--mono);text-transform:uppercase;letter-spacing:.06em;color:var(--muted)}
.sform input,.sform select,.sform textarea,.nform input,.nform select,.nform textarea{width:100%}
.sform .foot,.nform .foot{grid-column:1/-1;display:flex;gap:var(--s3);align-items:center;justify-content:space-between}
.fmsg{font:12px var(--mono);color:var(--muted)}
.fmsg.err{color:var(--bad)}
.foot{flex-wrap:wrap}.foot>.fmsg{flex:1 1 14ch}.foot>button{flex:none}
.nform{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:var(--s3);padding:var(--s3);background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2)}
.rowbar{height:2px;overflow:hidden;position:absolute;top:0;left:0;right:0}
.rowbar::before{content:"";position:absolute;top:0;bottom:0;width:30%;background:var(--agent);animation:slide 1s ease-in-out infinite}
.spage{display:grid;gap:var(--s4);max-width:900px}
.spage .shead{position:relative;display:flex;gap:var(--s3);align-items:baseline;flex-wrap:wrap;font:var(--fs) var(--mono);padding:var(--s3);background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);border-left:var(--rail-w) solid var(--rail,transparent)}
.spage .shead.run{--rail:var(--me)}.spage .shead.bad{--rail:var(--bad)}.spage .shead.starting{--rail:var(--agent)}
.spage .shead .kind{color:var(--muted);font-size:12px}
.spage .shead .l2{flex-basis:100%;color:var(--muted);font-size:12px;display:flex;gap:var(--s3);flex-wrap:wrap;align-items:center}
.spage .shead .l2 code{word-break:break-all}
.spage .shead .l2 .btn,.spage .shead .l2 a{font-size:12px}
.spage .shead .acts{flex-basis:100%;display:flex;gap:var(--s2);flex-wrap:wrap;padding-top:var(--s1)}
.spage .shead .acts form{margin:0;display:flex}
.spage .sformwrap{background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);padding:var(--s3)}
.spage .sform{padding:0;grid-template-columns:repeat(5,minmax(0,1fr))}
.spage .sformwrap .sform{padding:0}
.spage .sform .f:nth-last-child(2){grid-column:auto}
.zone{display:grid;gap:var(--s3)}
.zone .copy{display:flex}
.zone .copy form{margin:0}
.zone .copy .btn{color:var(--ink)}
.zone .danger{display:flex;gap:var(--s3);align-items:center;justify-content:space-between;flex-wrap:wrap;padding:var(--s3);border:1px solid var(--bad);border-left-width:var(--rail-w)}
.zone .danger span{font:12px var(--mono);color:var(--muted);flex:1 1 20ch}
@media (max-width:799px){
  .thr{display:none}
  .sessions{border-top:0}
  .sess .srow{grid-template-columns:12ch minmax(0,1fr) auto;grid-template-areas:"st nm kind" "inf inf inf" "act act act";padding:var(--s2) var(--s3);row-gap:var(--s1)}
  .srow .st{grid-area:st}.srow .nm{grid-area:nm}.srow .kind{grid-area:kind}.srow .info{grid-area:inf}.srow .acts{grid-area:act;display:grid;grid-auto-flow:column;grid-auto-columns:1fr;padding-top:var(--s1)}
  .srow.short{grid-template-columns:12ch minmax(0,1fr) auto}
  .ssub{padding:0 var(--s3) var(--s2)}
  details.set>summary{min-height:44px}
  .sform{grid-template-columns:1fr 1fr;padding:var(--s3)}
  .sform .f:nth-last-child(2),.spage .sform .f:nth-last-child(2){grid-column:1/-1}
  .sform .foot button,.nform .foot button{flex:1}
  .nform{grid-template-columns:1fr 1fr}
  .spage .sform{grid-template-columns:1fr 1fr}
  .spage .shead .acts>*,.spage .shead .acts form{flex:1}
  .spage .shead .acts button,.spage .shead .acts .btn{width:100%}
  .zone .danger button,.zone .copy button,.zone .copy .btn{width:100%}
  .zone .copy form,.zone .copy{display:block;width:100%}
}

table.vars{width:100%;border-collapse:collapse;font:var(--fs) var(--mono);background:var(--panel);border-top:1px solid var(--line2)}
table.vars td{padding:var(--s1) var(--s3);border-bottom:1px solid var(--line);vertical-align:middle;height:var(--row)}
table.vars td:first-child{white-space:nowrap;width:1%}
table.vars td:nth-child(2){color:var(--muted);word-break:break-all}
table.vars td:last-child{text-align:right;width:1%}
table.vars form{margin:0}
.secret{color:var(--warn)!important}
.vform{display:flex;gap:var(--s2);flex-wrap:wrap;align-items:center;padding:var(--s3);background:var(--panel);border-bottom:1px solid var(--line2)}
h2.sec+.vform{border-top:1px solid var(--line2)}
.vform input[name=name],.vform input[name=value]{flex:1;min-width:8rem}
.vform label.chk{display:inline-flex;gap:var(--s2);align-items:center;font:12px var(--mono);color:var(--muted);min-height:var(--h)}
@media (max-width:799px){.vform input[name=name],.vform input[name=value]{flex:1 1 100%}.vform button{flex:1}}

.over{position:fixed;inset:0;z-index:20;background:rgba(0,0,0,.45);padding:var(--s5) var(--s3) var(--s3);overflow-y:auto}
.palette{max-width:560px;margin:0 auto;background:var(--panel);border:1px solid var(--agent)}
.palette .in{display:flex;align-items:center;gap:var(--s2);border-bottom:1px solid var(--line2);padding:0 var(--s3);height:48px;font:15px var(--mono)}
.palette .in .g{color:var(--agent)}
.palette .in input{flex:1;height:100%;padding:0;border:0;background:none;font:inherit}
.palette .in input:focus{outline:none}
.palette .rows{border:0;max-height:360px;overflow-y:auto}
.palette .rows .r{grid-template-columns:auto minmax(0,1fr) auto}
.palette .r mark{background:none;color:var(--agent);font-weight:700;text-decoration:underline}
.palette .r .kindof{font-size:11px;color:var(--muted)}
.palette .hint{padding:var(--s2) var(--s3);font:11px var(--mono);color:var(--muted);border-top:1px solid var(--line);line-height:20px}
.palette .none{padding:var(--s3);color:var(--muted);font-size:13px}
.palette .skelrow{display:grid;grid-template-columns:1fr 6ch;gap:var(--s4);align-items:center;min-height:var(--row);padding:0 var(--s3);border-top:1px solid var(--line)}
.palette .skelrow:first-child{border-top:0}

.flash{position:fixed;left:var(--s3);right:var(--s3);bottom:var(--s3);max-width:760px;margin:0 auto;z-index:20;background:var(--panel);border:1px solid var(--bad);border-left:var(--rail-w) solid var(--bad);display:flex;gap:var(--s2);align-items:flex-start;padding:var(--s2) var(--s2) var(--s2) var(--s3)}
.flash pre{flex:1;margin:0;padding:var(--s1) 0;background:none;border:0;color:var(--bad)}
.flash .tag{font:11px var(--mono);color:var(--bad);text-transform:uppercase;letter-spacing:.06em;padding-top:var(--s2)}
@media (max-width:799px){.flash{bottom:60px}}

.empty{border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);background:var(--panel);padding:var(--s5) var(--s4);display:grid;gap:var(--s2);justify-items:start;font-size:14px}
.empty .mono{color:var(--muted);font-size:13px}
.empty .big{font:600 13px var(--mono)}

.signin{width:100%;max-width:420px;margin:var(--s5) auto;background:var(--panel);border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);padding:var(--s4);display:grid;gap:var(--s3)}
.signin .row{display:flex;gap:var(--s2);flex-wrap:wrap}
.signin input,.signin .row button{flex:1}
.signin p{margin:0}
.signin .err{font-size:13px}

.qlist{border-top:1px solid var(--line2);border-bottom:1px solid var(--line2);background:var(--panel)}
details.grp>summary{list-style:none;cursor:pointer;display:flex;align-items:center;gap:var(--s2);min-height:var(--h);padding:0 var(--s3);font:600 12px var(--mono);text-transform:uppercase;letter-spacing:.06em;color:var(--muted);background:var(--bg);border-top:1px solid var(--line2);border-bottom:1px solid var(--line)}
details.grp:first-child>summary{border-top:0}
details.grp>summary::-webkit-details-marker{display:none}
details.grp>summary::before{content:"▾";width:1ch}
details.grp:not([open])>summary::before{content:"▸"}
details.grp:not([open])>summary{border-bottom:0}
details.grp>summary .cnt{margin-left:auto;font-weight:400;letter-spacing:0}
.rows.q{border:0}
.rows.q .r{grid-template-columns:minmax(0,1fr) auto}
.rows.q .st::before,.rows.q .state::before{display:none}
.rows .r.x{--rail:var(--muted)}
.rows .r.x b{color:var(--muted);text-decoration:line-through}
.rows .r .spin{color:var(--agent)}
"#;

pub const HTMX: &str = include_str!("static/htmx-2.0.11.min.js");
pub const HTMX_SSE: &str = include_str!("static/htmx-ext-sse-2.2.4.js");
pub const PAGE_SCRIPT: &str = include_str!("static/ai-dev.js");

const SCRIPTS: &str = "<script src=\"/static/htmx-2.0.11.min.js\"></script>\
<script src=\"/static/htmx-ext-sse-2.2.4.js\"></script><script src=\"/static/ai-dev.js\"></script>";

const FLASH: &str = "<div id=\"flash\" class=\"flash\" role=\"alert\" hidden><pre></pre><button type=\"button\">Close</button></div>";

const PROGRESS_BAR: &str = "<div class=\"navbar\"></div>";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Queue,
    Buttons,
    Sessions,
    Profiles,
    NotInMenu,
}

pub fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn page(title: &str, section: Section, body: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "{PROGRESS_BAR}<header class=\"top\"><h1>{}</h1>{}</header><main class=\"page\">{body}</main>{}{}{FLASH}{SCRIPTS}",
            esc(title),
            top_menu(section),
            footer(),
            bottom_menu(section)
        ),
    )
}

pub fn blocks_page(title: &str, sub: &str, section: Section, layout: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "{PROGRESS_BAR}<header class=\"top\"><h1>{}</h1><span class=\"sub\">{}</span>{}</header>{layout}{}{}{FLASH}{SCRIPTS}",
            esc(title),
            esc(sub),
            top_menu(section),
            footer(),
            bottom_menu(section)
        ),
    )
}

pub fn sign_in_page(title: &str, body: &str) -> String {
    document(
        title,
        Keyboard::CoversThePage,
        &format!(
            "<header class=\"top\"><h1>ai-dev</h1></header><main class=\"page\">{body}</main>{}\
<script src=\"/static/passkey.js\"></script><script src=\"/static/sign-in.js\"></script>",
            footer()
        ),
    )
}

struct Tab {
    section: Section,
    href: &'static str,
    label: &'static str,
    icon: &'static str,
}

const TABS: [Tab; 3] = [
    Tab {
        section: Section::Queue,
        href: "/",
        label: "Queue",
        icon: "<svg viewBox=\"0 0 24 24\"><path d=\"M4 6h16M4 12h16M4 18h10\"/></svg>",
    },
    Tab {
        section: Section::Buttons,
        href: "/buttons",
        label: "Buttons",
        icon: "<svg viewBox=\"0 0 24 24\"><rect x=\"3\" y=\"5\" width=\"18\" height=\"14\"/><path d=\"M10 9v6l5-3z\"/></svg>",
    },
    Tab {
        section: Section::Sessions,
        href: "/sessions",
        label: "Sessions",
        icon: "<svg viewBox=\"0 0 24 24\"><rect x=\"3\" y=\"4\" width=\"18\" height=\"7\"/><rect x=\"3\" y=\"13\" width=\"18\" height=\"7\"/><path d=\"M7 7.5h.01M7 16.5h.01\"/></svg>",
    },
];

const FIND_ICON: &str = "<svg viewBox=\"0 0 24 24\"><circle cx=\"11\" cy=\"11\" r=\"6.5\"/><path d=\"M20 20l-4.2-4.2\"/></svg>";
const MORE_ICON: &str = "<svg viewBox=\"0 0 24 24\"><path d=\"M5 12h.01M12 12h.01M19 12h.01\" stroke-width=\"3.2\"/></svg>";
const PROFILES_ICON: &str = "<svg viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"8\" r=\"3.5\"/><path d=\"M5 20c1-4 4-5.5 7-5.5s6 1.5 7 5.5\"/></svg>";
const SIGN_OUT_ICON: &str =
    "<svg viewBox=\"0 0 24 24\"><path d=\"M10 5H5v14h5M15 8l4 4-4 4M19 12H9\"/></svg>";

fn top_menu(section: Section) -> String {
    let tabs: String = TABS
        .iter()
        .map(|tab| {
            format!(
                "<a href=\"{}\"{}>{}</a>",
                tab.href,
                current(section, tab.section),
                tab.label
            )
        })
        .collect();
    format!(
        "<nav class=\"dnav\"><a class=\"finder\" href=\"#find\" role=\"button\"><span class=\"box\"><span class=\"lbl\">Find</span> <kbd>Ctrl K</kbd></span></a>\
{tabs}<a href=\"/profiles\"{}>Profiles</a><form method=\"post\" action=\"/logout\"><button>Sign out</button></form></nav>",
        current(section, Section::Profiles)
    )
}

fn bottom_menu(section: Section) -> String {
    let tabs: String = TABS
        .iter()
        .map(|tab| {
            format!(
                "<a class=\"tab\" href=\"{}\"{}>{}{}</a>",
                tab.href,
                current(section, tab.section),
                tab.icon,
                tab.label
            )
        })
        .collect();
    format!(
        "<div class=\"scrim\" hidden></div><nav class=\"tabbar\" aria-label=\"Main\">{tabs}\
<a class=\"tab\" href=\"#find\" role=\"button\">{FIND_ICON} Find</a>\
<div class=\"more\"><button class=\"tab\" type=\"button\" aria-expanded=\"false\"{profiles}>{MORE_ICON} More</button>\
<div class=\"sheet\"><a href=\"/profiles\"{profiles}>{PROFILES_ICON} Profiles</a>\
<form method=\"post\" action=\"/logout\"><button>{SIGN_OUT_ICON} Sign out</button></form></div></div></nav>",
        profiles = current(section, Section::Profiles)
    )
}

fn current(section: Section, tab: Section) -> &'static str {
    if section == tab {
        " aria-current=\"page\""
    } else {
        ""
    }
}

const COMMIT_URL: &str = "https://github.com/tino415/ai-dev/commit/";

fn footer() -> String {
    footer_for(option_env!("AI_DEV_REV"))
}

fn footer_for(rev: Option<&str>) -> String {
    let version = concat!("ai-dev ", env!("CARGO_PKG_VERSION"));
    match rev {
        Some(rev) => {
            let (commit, dirty) = rev
                .strip_suffix("-dirty")
                .map_or((rev, ""), |commit| (commit, "-dirty"));
            let short: String = commit.chars().take(7).collect();
            format!(
                "<footer class=\"meta\">{version} · <a href=\"{COMMIT_URL}{}\">{}{dirty}</a></footer>",
                esc(commit),
                esc(&short)
            )
        }
        None => format!("<footer class=\"meta\">{version}</footer>"),
    }
}

pub enum Keyboard {
    CoversThePage,
    ShrinksThePage,
}

impl Keyboard {
    fn viewport(&self) -> &'static str {
        match self {
            Keyboard::CoversThePage => "width=device-width,initial-scale=1",
            Keyboard::ShrinksThePage => {
                "width=device-width,initial-scale=1,interactive-widget=resizes-content"
            }
        }
    }
}

pub fn document(title: &str, keyboard: Keyboard, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"{}\">\
<meta name=\"theme-color\" content=\"#3b5bdb\" media=\"(prefers-color-scheme: light)\">\
<meta name=\"theme-color\" content=\"#161615\" media=\"(prefers-color-scheme: dark)\">\
<link rel=\"manifest\" href=\"/static/manifest.webmanifest\">\
<link rel=\"icon\" href=\"/static/icon-192.png\">\
<link rel=\"apple-touch-icon\" href=\"/static/icon-192.png\">\
<title>{} · ai-dev</title><style>{STYLE}</style></head><body>{body}</body></html>",
        keyboard.viewport(),
        esc(title)
    )
}

#[cfg(test)]
mod tests {
    use super::{Section, footer_for, page, sign_in_page};

    #[test]
    fn a_clean_rev_shows_seven_characters_linking_to_its_commit() {
        assert_eq!(
            footer_for(Some("89356b3c0ffee0000000000000000000000000ab")),
            "<footer class=\"meta\">ai-dev 0.1.0 · <a href=\"https://github.com/tino415/ai-dev/commit/89356b3c0ffee0000000000000000000000000ab\">89356b3</a></footer>"
        );
    }

    #[test]
    fn a_dirty_rev_says_dirty_and_links_to_the_commit_it_started_from() {
        assert_eq!(
            footer_for(Some("89356b3c0ffee0000000000000000000000000ab-dirty")),
            "<footer class=\"meta\">ai-dev 0.1.0 · <a href=\"https://github.com/tino415/ai-dev/commit/89356b3c0ffee0000000000000000000000000ab\">89356b3-dirty</a></footer>"
        );
    }

    #[test]
    fn no_rev_shows_the_version_alone() {
        assert_eq!(
            footer_for(None),
            "<footer class=\"meta\">ai-dev 0.1.0</footer>"
        );
    }

    fn between<'a>(html: &'a str, start: &str, end: &str) -> &'a str {
        let from = html.find(start).expect(start);
        let rest = &html[from..];
        &rest[..rest.find(end).expect(end) + end.len()]
    }

    fn text_of(html: &str) -> String {
        let mut text = String::new();
        let mut in_tag = false;
        for c in html.chars() {
            match c {
                '<' => {
                    in_tag = true;
                    text.push(' ');
                }
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_menus_mark_the_current_section_and_nothing_else() {
        let html = page("sh", Section::Sessions, "");

        assert!(html.contains("<a href=\"/sessions\" aria-current=\"page\">Sessions</a>"));
        assert!(html.contains("<a class=\"tab\" href=\"/sessions\" aria-current=\"page\">"));
        assert_eq!(
            between(&html, "<body>", "</body>")
                .matches("aria-current")
                .count(),
            2
        );
    }

    #[test]
    fn profiles_marks_more_in_the_bottom_menu() {
        let html = page("Profiles", Section::Profiles, "");
        let bottom = between(&html, "<nav class=\"tabbar\"", "</nav>");

        assert!(bottom.contains(
            "<button class=\"tab\" type=\"button\" aria-expanded=\"false\" aria-current=\"page\">"
        ));
        assert!(bottom.contains("<a href=\"/profiles\" aria-current=\"page\">"));
    }

    #[test]
    fn the_top_menu_says_queue_buttons_sessions_profiles_and_sign_out() {
        let html = page("Queue", Section::Queue, "");

        assert_eq!(
            text_of(between(&html, "<nav class=\"dnav\"", "</nav>")),
            "Find Ctrl K Queue Buttons Sessions Profiles Sign out"
        );
    }

    #[test]
    fn the_bottom_menu_holds_queue_buttons_sessions_find_and_more_with_profiles_and_sign_out_under_more()
     {
        let html = page("Queue", Section::Queue, "");
        let bottom = between(&html, "<nav class=\"tabbar\"", "</nav>");

        assert_eq!(
            text_of(bottom),
            "Queue Buttons Sessions Find More Profiles Sign out"
        );
        assert_eq!(
            text_of(between(bottom, "<div class=\"sheet\">", "</div>")),
            "Profiles Sign out"
        );
        assert!(bottom.contains("<a class=\"tab\" href=\"#find\" role=\"button\">"));
    }

    #[test]
    fn a_page_outside_the_menu_marks_no_section() {
        let html = page("Not found", Section::NotInMenu, "");

        assert!(html.contains("<nav class=\"tabbar\""));
        assert!(!between(&html, "<body>", "</body>").contains("aria-current"));
    }

    #[test]
    fn the_sign_in_page_has_no_menu() {
        let html = sign_in_page("Sign in", "");

        assert!(!html.contains("<nav"));
    }
}
