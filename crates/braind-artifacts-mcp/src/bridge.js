// Runs only inside the opaque, sandboxed display frame. No access to comments.
(() => {
  if (window === parent) return;
  const host = document.createElement("div");
  host.style.cssText = "all:initial;position:fixed;inset:0;z-index:2147483647;pointer-events:none";
  const shadow = host.attachShadow({mode:"closed"});
  shadow.innerHTML = '<style>div{position:absolute;inset:0;cursor:crosshair;pointer-events:auto}b{position:absolute;transform:translate(-50%,-100%);border-radius:50% 50% 50% 3px;background:#ffd480;color:#201803;border:2px solid #231d13;box-shadow:0 2px 10px #0007;text-align:center;font:700 13px/26px system-ui;min-width:26px;padding:0 2px}b:after{content:"";position:absolute;left:50%;bottom:-5px;width:6px;height:6px;border-radius:50%;background:#ffcb68;border:1px solid #181c1e;transform:translateX(-50%)}</style><div hidden></div><b hidden></b>';
  document.documentElement.appendChild(host);
  const layer = shadow.querySelector("div"), pin = shadow.querySelector("b");
  const post = (type,data={}) => parent.postMessage({channel:"artifact",type,...data},"*");
  const cap = x => Math.min(1,Math.max(0,x));
  const types = {img:"image",video:"video",audio:"audio",canvas:"canvas"};
  const blocks = "p,h1,h2,h3,h4,h5,h6,li,td,th,pre,blockquote,figcaption";
  let active;
  function box(el){
    const r=el.getBoundingClientRect();
    let left=r.left,top=r.top,w=r.width,h=r.height;
    const width=el.videoWidth || el.naturalWidth || (el.localName==="canvas"?el.width:0);
    const height=el.videoHeight || el.naturalHeight || (el.localName==="canvas"?el.height:0);
    const fit=getComputedStyle(el).objectFit;
    if(width && height && ["contain","cover","scale-down"].includes(fit)){
      let ratio=fit==="cover"?Math.max(w/width,h/height):Math.min(w/width,h/height);
      if(fit==="scale-down")ratio=Math.min(1,ratio);
      left+=(w-width*ratio)/2;top+=(h-height*ratio)/2;
      w=width*ratio;h=height*ratio;
    }
    return {left,top,w,h,width:width||Math.max(1,Math.round(w)),height:height||Math.max(1,Math.round(h))};
  }
  function reposition(){
    if(!active)return;
    const {el,a}=active;
    if(!el.isConnected){pin.hidden=true;return}
    const b=box(el);
    const pos=a.kind==="canvas" && a.view && typeof window.__viewerPinPosition==="function"
      ?window.__viewerPinPosition(a,b):a;
    const x=b.left+pos.x*b.w,y=b.top+pos.y*b.h;
    pin.style.left=x+"px";pin.style.top=y+"px";
    pin.hidden=x<0||y<0||x>innerWidth||y>innerHeight;
  }
  function mark(el,a,n){
    active={el,a};
    pin.textContent=n||"+";
    reposition();
  }
  function sameTag(tag){
    const hit=document.getElementsByTagName(tag);
    if(hit.length)return hit;
    return Array.prototype.filter.call(document.getElementsByTagName("*"),n=>n.localName===tag);
  }
  function jump(a,n){
    const el=sameTag(a.tag)[a.index];
    if(!el)return post("unavailable");
    if(a.view && typeof window.__restoreViewerState==="function")window.__restoreViewerState(a.view);
    const focus=()=>{
      if(a.seconds!=null && el instanceof HTMLMediaElement){el.pause();el.currentTime=a.seconds}
      el.scrollIntoView({block:"center",inline:"nearest"});
      const b=box(el),y=b.top+b.h*a.y;
      if(y<24||y>innerHeight-20)scrollBy(0,y-innerHeight/2);
      mark(el,a,n);
      requestAnimationFrame(reposition);
    };
    if(el instanceof HTMLMediaElement && !el.readyState)el.addEventListener("loadedmetadata",focus,{once:true});
    else focus();
  }
  layer.addEventListener("click",e=>{
    e.preventDefault();e.stopPropagation();
    layer.hidden=true;
    const target=document.elementFromPoint(e.clientX,e.clientY);
    if(!target)return post("unavailable");
    const el=target.closest("img,video,audio,canvas")||target.closest(blocks)||target;
    const tag=el.localName, kind=types[tag]||(el.matches(blocks)?"paragraph":"element");
    const b=box(el);
    if(!b.w||!b.h)return post("unavailable");
    const x=(e.clientX-b.left)/b.w,y=(e.clientY-b.top)/b.h;
    if(x<0||x>1||y<0||y>1)return post("unavailable");
    const list=sameTag(tag),idx=Array.prototype.indexOf.call(list,el);
    if(idx<0||tag.length>64||!/^[A-Za-z0-9:_-]+$/.test(tag))return post("unavailable");
    let text=el.alt||el.getAttribute("aria-label")||el.innerText||el.textContent||"";
    text=text.trim().replace(/\s+/g," ");
    const a={kind,tag,index:idx,
      x:cap(x),y:cap(y),width:b.width,height:b.height,quote:text.slice(0,600)};
    if(el instanceof HTMLMediaElement){
      el.pause();
      const t=Number.isFinite(el.currentTime)&&el.currentTime>=0?el.currentTime:(kind==="video"?0:null);
      if(t!==null)a.seconds=t;
    }
    if(kind==="canvas" && window.__viewerState && typeof window.__viewerState==="object" && !Array.isArray(window.__viewerState)){
      try{
        const state=JSON.stringify(window.__viewerState);
        if(state && new TextEncoder().encode(state).length<=4096)a.view=JSON.parse(state);
      }catch{}
    }
    mark(el,a);post("picked",{anchor:a});
  });
  window.addEventListener("message",e=>{
    if(e.source!==parent||e.data?.channel!=="artifact")return;
    const {type,anchor,number}=e.data;
    layer.hidden=type!=="pick";
    if(type==="focus")jump(anchor,number);
    else {active=null;pin.hidden=true}
  });
  addEventListener("keydown",e=>{if(e.key==="Escape"&&!layer.hidden)post("cancel")});
  // A screen pin no longer denotes the same subject after camera or playback changes.
  function dismiss(){active=null;pin.hidden=true}
  for(const type of ["pointerdown","wheel","input"]){
    addEventListener(type,()=>{if(active?.a.kind==="canvas")dismiss()},true);
  }
  for(const type of ["play","seeking"]){
    addEventListener(type,e=>{
      if(active?.el===e.target && (type==="play" || Math.abs(e.target.currentTime-active.a.seconds)>.05))dismiss();
    },true);
  }
  addEventListener("resize",reposition);
  addEventListener("scroll",reposition,true);
  post("ready");
})();
