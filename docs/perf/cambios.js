"use strict";
// Before/after view of each optimization. Reads window.H (history.js) and the helpers of app.js.
if(window.H&&H.v.length>1){
 const box=$("#cambios"),SN=Object.fromEntries(D.sc),C={v:"total",s:null};box.hidden=false;
 const V=H.v.slice(1),cur=()=>C.v==="total"?H.total:V.find(x=>x.id===C.v).sc;
 const pc=(a,b)=>a?(b-a)/a*100:null,pt=(a,b)=>{const p=pc(a,b);return p==null?(b?"nuevo":"igual"):Math.abs(p)<.5?"igual":(p>0?"+":"−")+nf(Math.abs(p),Math.abs(p)<10||(p<-99&&p>-100)?1:0)+"%"};
 const cls=(a,b)=>Math.abs(pc(a,b)??0)<.5?"":b<a?"dn":"up",fm={calls:num,alloc:size,allocs:num,own:time,tot:time,exe:size};
 const tr=(...c)=>el("tr",{},...c);
 function list(){$("#cl").replaceChildren(...V.map((v,i)=>{const k=v.k,b=el("button",{type:"button",class:"chg"+(C.v===v.id?" on":""),"aria-pressed":String(C.v===v.id),on:{click:()=>{C.v=v.id;C.s=k&&v.sc[k.s]?k.s:null;draw()}}},
   el("span",{class:"cn",text:String(i+1)}),el("span",{class:"ct"},el("b",{text:v.title}),el("span",{text:v.what})),
   el("span",{class:"cv"},...(k?[el("span",{text:k.label}),el("b",{text:fm[k.m](k.a)+" → "+fm[k.m](k.b)}),el("span",{class:cls(k.a,k.b),text:pt(k.a,k.b)})]:[])),
   el("span",{class:"cr "+(v.verdict?"no":""),text:{descartado:"Descartado","sin mejora":"Sin mejora"}[v.verdict]||"Aplicado"}));return el("li",{},b)}))}
 function pair(label,a,b,f){const m=Math.max(a,b)||1;return el("div",{class:"pr"},el("span",{text:label}),el("div",{class:"pb"},el("i",{class:"a",style:`width:${Math.max(.4,a/m*100)}%`}),el("i",{style:`width:${Math.max(.4,b/m*100)}%`})),el("span",{text:f(a)+" → "+f(b)}),el("span",{class:cls(a,b),text:pt(a,b)}))}
 function draw(){list();const sc=cur(),ks=D.sc.map(x=>x[0]).filter(s=>sc[s]&&sc[s].a);if(!ks.includes(C.s))C.s=C.v==="total"&&ks.includes("disk-alpine")?"disk-alpine":ks[0];
  const cs=$("#cs");cs.replaceChildren(el("option",{value:"total",text:"Todos los cambios juntos"}),...V.map((v,i)=>el("option",{value:v.id,text:`${i+1}. ${v.title}`})));cs.value=C.v;
  const cu=$("#cu");cu.replaceChildren(...ks.map(s=>el("option",{value:s,text:SN[s]||s})));cu.value=C.s;
  const x=sc[C.s],v=C.v==="total"?null:V.find(q=>q.id===C.v);
  $("#cnote").textContent=v?(v.note||""):"Compara la versión de partida con la última, sumando todo lo aplicado.";
  const p=$("#cp");p.replaceChildren();if(!x){p.append(el("p",{class:"empty",text:"No hay un uso medido antes y después."}));$("#cf").replaceChildren();return}
  const ab=C.v==="total"&&H.ab&&H.ab[C.s];
  if(ab)p.append(pair("Tiempo total",ab.a[0]*1e3,ab.b[0]*1e3,time),pair("Procesador usado",ab.a[1]*1e3,ab.b[1]*1e3,time));
  else if(x.qa&&x.qb)p.append(...(C.s.startsWith("disk")?[pair("Tiempo total",x.qa[0]*1e3,x.qb[0]*1e3,time)]:[]),...(x.qa[1]>=.05?[pair("Procesador usado",x.qa[1]*1e3,x.qb[1]*1e3,time)]:[]));
  if(x.qa&&x.qb)p.append(pair("Pico de RAM del programa",x.qa[2],x.qb[2],size));
  p.append(pair("RAM pedida en total",x.a[1],x.b[1],size),pair("Pedidos de RAM",x.a[2],x.b[2],num),pair("Llamadas a funciones",x.a[0],x.b[0],num));
  $("#cq").textContent=ab?`Tiempo y procesador son la mediana de ${ab.n} corridas de cada versión, alternadas.`:"Tiempo y procesador salen de una sola corrida con la PC ocupada: tomalos como orientación. Las llamadas y la RAM no dependen de eso.";
  const d=x.d;$("#cf").replaceChildren(el("thead",{},tr(...["Función","Llamadas antes","Después","Cambio","RAM pedida antes","Después","Cambio"].map(t=>el("th",{scope:"col",text:t})))),el("tbody",{},...d.map(q=>{const f=BY.get(q[0]),n=H.names[q[0]];return tr(el("td",{},f?el("button",{type:"button",class:"fl",text:n,on:{click:()=>{pick(q[0]);$("#explorar").scrollIntoView()}}}):n),el("td",{text:num(q[1])}),el("td",{text:num(q[2])}),el("td",{class:cls(q[1],q[2]),text:pt(q[1],q[2])}),el("td",{text:size(q[3])}),el("td",{text:size(q[4])}),el("td",{class:cls(q[3],q[4]),text:pt(q[3],q[4])}))})));
  $("#ce").hidden=d.length>0}
 $("#cs").addEventListener("change",e=>{C.v=e.target.value;const v=V.find(q=>q.id===C.v);C.s=v&&v.k&&v.sc[v.k.s]?v.k.s:null;draw()});$("#cu").addEventListener("change",e=>{C.s=e.target.value;draw()});draw();
}
