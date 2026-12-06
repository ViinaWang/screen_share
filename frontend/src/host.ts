import { EXCHANGE_LABEL } from './exchange';
import { mountExchange } from './exchange-ui';
import { allowHevc,preferCodecs } from './media-policy';
import type {IceServer} from './protocol';
const el=<T extends HTMLElement>(id:string)=>document.getElementById(id) as T;
const form=el<HTMLFormElement>('host-form'),start=el<HTMLButtonElement>('start'),stop=el<HTMLButtonElement>('stop'),preview=el<HTMLVideoElement>('preview'),status=el<HTMLElement>('status');
const peers=new Map<string,Peer>(); let stream:MediaStream|undefined, sock:WebSocket|undefined, generation=0, ice:IceServer[]=[];
type Peer={id:string;row:HTMLElement;state:HTMLElement;view:boolean;exchange:boolean;pc?:RTCPeerConnection;exchangeCh?:RTCDataChannel;attempt:number;dispose?:()=>void;epoch:number;queue:RTCIceCandidateInit[];busy:boolean};
const send=(o:unknown)=>{if(sock?.readyState===WebSocket.OPEN)sock.send(JSON.stringify(o));};
function closePc(p:Peer){p.epoch++;p.busy=false;p.queue=[];p.dispose?.();p.dispose=undefined;p.exchangeCh?.close();p.exchangeCh=undefined;if(p.pc){p.pc.onconnectionstatechange=null;p.pc.close();p.pc=undefined;}}
function drop(p:Peer){closePc(p);p.row.remove();peers.delete(p.id);}
function shutdown(reason:string){generation++;const s=sock;sock=undefined;if(s?.readyState===WebSocket.OPEN)s.send(JSON.stringify({type:'shareState',share:{state:'idle',hasAudio:false}}));s?.close();
 for(const p of [...peers.values()])drop(p);for(const t of stream?.getTracks()??[])t.stop();stream=undefined;preview.srcObject=null;start.disabled=false;stop.disabled=true;status.textContent=reason;}
function peer(id:string){
 const existing=peers.get(id);if(existing)return existing;
 const row=document.createElement('article'), title=document.createElement('h3'),state=document.createElement('p');
 title.textContent='Viewer '+id;state.textContent='Waiting for admission.';row.append(title,state);el('peers').append(row);
 const p:Peer={id,row,state,view:false,exchange:false,attempt:0,epoch:0,queue:[],busy:false};peers.set(id,p);
 const btn=(name:string,fn:()=>void)=>{const b=document.createElement('button');b.type='button';b.textContent=name;b.onclick=fn;row.append(b);return b;};
 const allow=btn('Allow viewing',()=>{if(p.view)return;p.view=true;allow.disabled=true;enable.disabled=false;void offer(p);});
 const enable=btn('Enable file/text exchange',()=>{if(!p.view)return;p.exchange=!p.exchange;enable.textContent=p.exchange?'Disable exchange':'Enable file/text exchange';
   if(!p.exchange){p.dispose?.();p.dispose=undefined;p.exchangeCh?.close();p.exchangeCh=undefined;}
   else if(p.pc)openExchange(p,p.pc);});enable.disabled=true;
 btn('Disconnect / deny',()=>{drop(p);send({type:'viewerError',viewerId:id,code:'unauthorized',message:'The host declined or ended this viewer session.'});});
 return p;
}
function gather(pc:RTCPeerConnection){return new Promise<void>((resolve,reject)=>{
 const done=()=>{clearTimeout(timer);pc.removeEventListener('icegatheringstatechange',on);};
 const on=()=>{if(pc.iceGatheringState==='complete'){done();resolve();}};
 const timer=setTimeout(()=>{done();if(pc.localDescription?.sdp.includes('a=candidate:'))resolve();else reject(new Error('No ICE route gathered.'));},8000);
 pc.addEventListener('icegatheringstatechange',on);on();
});}
function openExchange(p:Peer,pc:RTCPeerConnection){
  if(p.exchangeCh || p.pc!==pc || !p.exchange)return;
  const ch=pc.createDataChannel(EXCHANGE_LABEL,{ordered:true});p.exchangeCh=ch;
  ch.onopen=()=>{if(p.pc===pc && p.exchangeCh===ch && p.exchange)p.dispose=mountExchange(p.row,ch,'viewer '+p.id);else ch.close();};
}
async function offer(p:Peer){
 if(!stream || !p.view)return;closePc(p);const epoch=p.epoch;const pc=new RTCPeerConnection({iceServers:ice,bundlePolicy:'max-bundle'});p.pc=pc;p.busy=true;
 try{
  for(const track of stream.getTracks()){
    const tr=pc.addTransceiver(track,{direction:'sendonly',streams:[stream]});if(track.kind!=='video')continue;
    const a=RTCRtpSender.getCapabilities?.('video')?.codecs??[],b=RTCRtpReceiver.getCapabilities?.('video')?.codecs??[];
    const hevc=allowHevc(p.attempt,el<HTMLInputElement>('hevc').checked,a,b);
    if(tr.setCodecPreferences&&a.length){try{tr.setCodecPreferences(preferCodecs(a,hevc));}catch{/* platform API unsupported */}}
  }
  const meta=pc.createDataChannel('meta');meta.onopen=()=>{if(pc!==p.pc)return;meta.send(JSON.stringify({t:'control',available:false,you:'none',grant:0,paused:false,keyEnabled:false}));};
  meta.onmessage=e=>{if(pc!==p.pc || typeof e.data!=='string'||e.data.length>256)return;try{const m=JSON.parse(e.data);if(m.t==='ping'&&Number.isSafeInteger(m.id)&&Number.isFinite(m.c))meta.send(JSON.stringify({t:'pong',id:m.id,c:m.c,serverUs:Math.round((performance.timeOrigin+performance.now())*1000)}));}catch{/* not a clock probe */}};
  if(p.exchange)openExchange(p,pc);
  pc.onconnectionstatechange=()=>{if(pc!==p.pc)return;p.state.textContent='Viewing: '+pc.connectionState;if(pc.connectionState==='failed' && p.attempt===0){p.attempt++;void offer(p);}};
  await pc.setLocalDescription(await pc.createOffer());await gather(pc);if(p.pc!==pc)return;
  send({type:'offer',viewerId:p.id,sdp:pc.localDescription!.sdp});p.state.textContent='Connecting…';
 }catch(err){if(p.epoch===epoch){closePc(p);p.state.textContent='Could not start media: '+String(err);}}
 finally{if(p.epoch===epoch)p.busy=false;}
}
type Signal={type:string;viewerId?:string;sdp?:string;candidate?:RTCIceCandidateInit;message?:string;iceServers?:IceServer[]};
async function signal(m:Signal){
 if(m.type==='welcome'){ice=m.iceServers??[];send({type:'shareState',share:{state:'live',title:'Shared screen',hasAudio:!!stream?.getAudioTracks().length}});status.textContent='Sharing is on. Approve each viewer below.';return;}
 if(m.type==='error'){shutdown('Signaling refused: '+(m.message??'unknown error'));return;}
 const id=m.viewerId;if(!id||typeof id!=='string')return;
 if(m.type==='viewerLeft'){const p=peers.get(id);if(p)drop(p);return;}
 if(m.type==='viewerWantsOffer'){const p=peer(id);if(p.view&&!p.busy){p.attempt++;void offer(p);}return;}
 const p=peers.get(id),pc=p?.pc;if(!p||!pc)return;
 if(m.type==='answer'&&m.sdp&&pc.signalingState==='have-local-offer'){await pc.setRemoteDescription({type:'answer',sdp:m.sdp});if(p.pc!==pc)return;for(const c of p.queue.splice(0))await pc.addIceCandidate(c);}
 if(m.type==='candidate'&&m.candidate){if(pc.remoteDescription)await pc.addIceCandidate(m.candidate);else if(p.queue.length<128)p.queue.push(m.candidate);}
}
form.onsubmit=async e=>{
 e.preventDefault();if(start.disabled)return;start.disabled=true;const here=++generation;
 try{
  if(!window.isSecureContext||!navigator.mediaDevices?.getDisplayMedia)throw Error('Use trusted HTTPS or localhost and a browser with screen capture support.');
  const captured=await navigator.mediaDevices.getDisplayMedia({video:{frameRate:{ideal:30,max:60}},audio:el<HTMLInputElement>('sound').checked});
  if(here!==generation){captured.getTracks().forEach(t=>t.stop());return;}
  stream=captured;preview.srcObject=stream;const track=stream.getVideoTracks()[0];if(!track)throw Error('Picker returned no video.');
  track.onended=()=>shutdown('System sharing stopped.');track.contentHint='detail';
  const url=new URL('/ws',location.href);url.protocol=location.protocol==='https:'?'wss:':'ws:';url.searchParams.set('role','publisher');
  const token=el<HTMLInputElement>('token');if(token.value)url.searchParams.set('token',token.value);token.value='';
  const ws=new WebSocket(url);sock=ws;
  ws.onmessage=e=>{if(ws!==sock)return;try{void signal(JSON.parse(String(e.data))).catch(()=>{status.textContent='A peer negotiation failed. Retry viewing.';});}catch{/* bad envelope */}};
  ws.onclose=()=>{if(sock===ws)shutdown('Signaling disconnected. Sharing stopped.');};stop.disabled=false;status.textContent='Connecting to signaling…';
 }catch(err){if(here===generation)shutdown(String(err));}
};
stop.onclick=()=>shutdown('Sharing stopped.');window.addEventListener('pagehide',()=>shutdown('Sharing stopped.'));
