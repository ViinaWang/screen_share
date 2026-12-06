import { Exchange, FILE_LIMIT, TEXT_LIMIT } from './exchange';
/** The text box is the fallback when clipboard permissions/secure context are unavailable. */
export function mountExchange(root:HTMLElement,ch:RTCDataChannel,peer:string) {
  const section=document.createElement('section'), title=document.createElement('h3'), status=document.createElement('p');
  title.textContent='Exchange with '+peer;status.setAttribute('role','status');
  const progress=document.createElement('progress'); progress.max=1; progress.value=0;progress.setAttribute('aria-label','Transfer progress');
  const buttons=document.createElement('div'), result=document.createElement('div'), area=document.createElement('textarea');
  area.placeholder='Paste or type text to share';area.setAttribute('aria-label','Shared text');area.maxLength=TEXT_LIMIT;
  const file=document.createElement('input');file.type='file';file.setAttribute('aria-label','Choose a file (up to 32 MiB)');
  const button=(name:string,act:()=>void,parent:HTMLElement=buttons)=>{const b=document.createElement('button');b.type='button';b.textContent=name;b.onclick=act;parent.append(b);return b;};
  const clearResult=()=>{if(url)URL.revokeObjectURL(url);url=undefined;result.replaceChildren();};
  let url:string|undefined;
  const transfer=new Exchange(ch,{
    status:s=>status.textContent=s,
    offer:o=>{clearResult();status.textContent=peer+' offers '+(o.kind==='file'?o.name:'text')+' ('+o.size+' bytes). Accept to receive.';accept.hidden=false;},
    progress:(n,t)=>{progress.value=t?n/t:0;},
    idle:()=>{accept.hidden=true;progress.value=0;},
    received:(o,b)=>{clearResult();status.textContent='Received '+o.name+'. Nothing has been saved or copied automatically.';
      if(o.kind==='file'){url=URL.createObjectURL(b);const link=document.createElement('a');link.href=url;link.download=o.name;link.textContent='Save '+o.name;result.append(link);}
      else{void b.text().then(s=>{if(!section.isConnected)return;area.value=s;});}
    }
  });
  button('Offer file',()=>{const f=file.files?.[0];if(!f){status.textContent='Choose a file first.';return;}if(f.size>FILE_LIMIT){status.textContent='File exceeds 32 MiB.';return;}transfer.offer(f,'file',f.name);});
  button('Offer text',()=>{if(!area.value){status.textContent='Enter text first.';return;}transfer.offer(new Blob([area.value]),'text','Clipboard text');});
  button('Read my clipboard',()=>{if(!navigator.clipboard?.readText){status.textContent='Paste into the text field instead.';area.focus();return;}void navigator.clipboard.readText().then(s=>{if(new Blob([s]).size>TEXT_LIMIT)throw Error();area.value=s;}).catch(()=>{status.textContent='Paste into the text field instead.';});});
  button('Copy text locally',()=>{if(!navigator.clipboard?.writeText){area.focus();area.select();status.textContent='Use your device’s Copy command.';return;}void navigator.clipboard.writeText(area.value).then(()=>status.textContent='Copied locally.').catch(()=>{area.focus();area.select();status.textContent='Use your device’s Copy command.';});});
  const accept=button('Accept offer',()=>{accept.hidden=true;transfer.accept();});accept.hidden=true;
  button('Cancel exchange',()=>transfer.cancel());section.append(title,file,area,buttons,progress,status,result);root.append(section);
  return ()=>{clearResult();transfer.close();section.remove();};
}
