// Browser test for the local build. Requires Playwright Core, Chrome and ffmpeg.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const net = require("node:net");
const os = require("node:os");
const {spawn,execFileSync} = require("node:child_process");
const {chromium} = require("playwright-core");

const binary=process.argv[2];
const dir=fs.mkdtempSync(path.join(os.tmpdir(),"artifacts-browser-"));
const env={...process.env,BRAIND_HOME:dir};
function tool(name,args){
  const req={jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"artifacts_"+name,arguments:args}};
  const res=JSON.parse(execFileSync(binary,[],{env,input:JSON.stringify(req)+"\n"})).result;
  assert.equal(res.isError,false,JSON.stringify(res.content));
  return res.structuredContent;
}
async function run(){
  const tcp=net.createServer();await new Promise(r=>tcp.listen(0,"127.0.0.1",r));
  const port=tcp.address().port; await new Promise(r=>tcp.close(r));
  const origin="http://127.0.0.1:"+port;
  fs.writeFileSync(path.join(dir,"artifacts.json"),JSON.stringify({origin,port}));
  const server=spawn(binary,["serve"],{env,stdio:"inherit"});
  let browser;
  try{
    browser=await chromium.launch({executablePath:process.env.CHROME||"/usr/bin/google-chrome",
      args:["--enable-unsafe-swiftshader","--use-angle=swiftshader"]});
    const page=await browser.newPage({viewport:{width:1152,height:760}});
    page.setDefaultTimeout(6000);
    const errors=[]; page.on("pageerror",e=>errors.push(e.message));
    page.on("console",m=>{if(m.type()==="error")console.error(m.text().slice(0,200))});
    const fixtures=[
      ["paragraph","note.html","p"],["image","sample.png","img"],["video","clip.mp4","video"],
      ["canvas","scene.html","canvas"]];
    for(const [kind,name,tag] of fixtures){
      const args={name};
      if(kind==="paragraph")args.text="<!doctype html><html><body><p>First paragraph</p><p>Check this specific paragraph</p></body></html>";
      else if(kind==="canvas"&&!process.argv[3])args.text='<canvas width="480" height="360"></canvas><script>window.__viewerState={view:"Orbit"}</script>';
      else{
        const out=path.join(dir,"artifacts","inbox",name);
        if(kind==="canvas")fs.copyFileSync(process.argv[3],out);
        else execFileSync("ffmpeg",["-loglevel","error","-f","lavfi","-i","testsrc2=size=640x360:rate=12",...(kind==="image"?["-frames:v","1"]:["-t","4","-movflags","+faststart"]),out]);
        args.staged_file=name;
      }
      const {id,url}=tool("create",args);
      try{
        await page.goto(url);const frame=page.frames()[1];
        if(kind==="video"){
          await frame.waitForFunction(()=>document.querySelector("video").readyState>=1);
          await frame.locator("video").evaluate(v=>{v.currentTime=1.5});
          await frame.waitForFunction(()=>!document.querySelector("video").seeking);
        }
        if(kind==="image")await frame.waitForFunction(()=>document.querySelector('img').naturalWidth===640);
        if(kind==="canvas"&&process.argv[3])await frame.getByRole('button',{name:'Orbit'}).click();
        const target=frame.locator(tag).last();
        await page.locator("#add").click();
        await page.waitForTimeout(100);
        const b=await target.boundingBox();
        await page.mouse.click(b.x+b.width*.45,b.y+b.height*.55);
        await page.locator("#message").fill("Review <b>this area</b> please");
        await page.locator("#submit").click();
        await page.locator(".note.active").waitFor();
        const read=tool("read",{id});assert.equal(read.comment_count,1);
        const note=read.comments[0],a=note.anchor;
        assert.equal(a.kind,kind);
        assert(Math.abs(a.x-.45)*b.width<=1 && Math.abs(a.y-.55)*b.height<=1,"within one rendered pixel");
        assert.equal(await page.locator(".message b").count(),0);
        if(kind==="paragraph")assert.equal(a.quote,"Check this specific paragraph");
        if(kind==="image")assert.deepEqual([a.width,a.height],[640,360]);
        if(kind==="video")assert(Math.abs(a.seconds-1.5)<.05);
        if(kind==="canvas")assert.equal(a.view.view,"Orbit");
        await page.goto("about:blank");await page.goto(note.url);
        await page.locator(".note.active").waitFor();
        if(kind==="video")await page.frames()[1].waitForFunction(()=>Math.abs(document.querySelector("video").currentTime-1.5)<.05);
        if(kind==="canvas"&&process.argv[3])await page.frames()[1].waitForFunction(()=>window.__viewerState.view==="Orbit");
        if(process.env.REVIEW_SHOTS)await page.screenshot({path:path.join(process.env.REVIEW_SHOTS,kind+".png")});
        if(kind==="paragraph"){
          const draft={anchor:a,body:"Stale comment",revision:read.revision};
          const headers={"Content-Type":"application/json","X-Artifact-Review":"1"};
          const invalid=await fetch(url+"/comments",{method:"POST",headers,body:JSON.stringify(draft)});
          assert.equal(invalid.status,403);
          tool("update",{id,text:"<p>Replacement</p>"});
          const stale=await page.evaluate(async ({headers,draft})=>
            (await fetch(location.pathname+"/comments",{method:"POST",headers,body:JSON.stringify(draft)})).status,
            {headers,draft});
          assert.equal(stale,409);
          assert.equal(tool("read",{id}).comment_count,1);
          assert.equal(tool("read",{id}).comments[0].current_revision,false);
          await page.reload();await page.getByText("Earlier version",{exact:true}).waitFor();
        }
        console.log(kind,"anchor and reload passed",a.x,a.y,a.seconds);
      }catch(e){console.error(kind,await page.locator('body').innerText(),errors);throw e;}
      const receipt=tool("delete",{id});assert.equal(receipt.receipt.absent,true);
      assert.equal((await fetch(url+"/comments")).status,404);
      assert.equal(fs.readdirSync(path.join(dir,"artifacts","days"),{recursive:true}).filter(f=>f.includes(id)).length,0);
    }
    assert.deepEqual(errors,[]);
  }finally{
    if(browser)await browser.close();
    server.kill();fs.rmSync(dir,{recursive:true,force:true});
  }
}
run().catch(e=>{console.error(e);process.exit(1)});
