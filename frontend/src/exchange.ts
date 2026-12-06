/** Versioned reliable WebRTC data channel. Both sides require an explicit human action per offer.
 * No filesystem paths, automatic clipboard access, retransmit commands, or dynamic code. */
export const EXCHANGE_LABEL = 'exchange-v1';
export const FILE_LIMIT = 32 * 1024 * 1024, TEXT_LIMIT = 64 * 1024, CHUNK = 16 * 1024;
export type Offer = { id: string; name: string; kind: 'file'|'text'; size: number };
export function validOffer(v: unknown): v is Offer {
  if (!v || typeof v !== 'object') return false;
  const o = v as Partial<Offer>;
  return typeof o.id === 'string' && /^[a-f0-9-]{36}$/i.test(o.id)
    && (o.kind==='text'||o.kind==='file') && typeof o.name==='string' && o.name.length>0 && o.name.length<=128
    && !/[\\/\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/u.test(o.name) && o.name!=='.' && o.name!=='..'
    && Number.isSafeInteger(o.size) && o.size!>=0 && o.size!<=(o.kind==='text'?TEXT_LIMIT:FILE_LIMIT);
}
export class Incoming {
  private chunks: ArrayBuffer[]=[];
  received=0; approved=false;
  constructor(readonly offer: Offer) {}
  append(data:ArrayBuffer):boolean {
    if (!this.approved || !data.byteLength || data.byteLength!==Math.min(CHUNK,this.offer.size-this.received)) return false;
    this.chunks.push(data); this.received+=data.byteLength; return true;
  }
  finish():Blob|undefined {
    if (!this.approved || this.received!==this.offer.size) return;
    return new Blob(this.chunks,{type:this.offer.kind==='text'?'text/plain;charset=utf-8':'application/octet-stream'});
  }
}
type Callbacks = {
  offer(o:Offer):void; progress(n:number,total:number):void; received(o:Offer,blob:Blob):void;
  status(s:string):void; idle():void;
};
export class Exchange {
  private incoming?:Incoming;
  private outgoing?:{offer:Offer;data:Blob;phase:'offered'|'sending'|'done'};
  private timer?:ReturnType<typeof setTimeout>;
  constructor(private readonly ch:RTCDataChannel,private readonly ui:Callbacks) {
    ch.binaryType='arraybuffer'; ch.onmessage=e=>this.onMessage(e.data);
    ch.onclose=()=>{this.reset();ui.status('Peer disconnected.');};
    ch.onerror=()=>{this.reset();ui.status('Data channel interrupted.');};
  }
  get busy(){return !!(this.incoming||this.outgoing);}
  private send(o:unknown){if(this.ch.readyState!=='open')return false;try{this.ch.send(JSON.stringify(o));return true;}catch{return false;}}
  private reset(){clearTimeout(this.timer);this.incoming=undefined;this.outgoing=undefined;this.ui.idle();}
  private touch(){clearTimeout(this.timer);this.timer=setTimeout(()=>this.cancel('Transfer timed out.'),90_000);}
  close(){this.reset();this.ch.close();}
  cancel(status='Transfer cancelled.'){const id=this.incoming?.offer.id??this.outgoing?.offer.id;if(id)this.send({op:'cancel',id});this.reset();this.ui.status(status);}
  offer(data:Blob,kind:Offer['kind'],name:string):boolean {
    if(this.busy){this.ui.status('Finish or cancel the current exchange first.');return false;}
    const o:Offer={id:crypto.randomUUID(),name,kind,size:data.size};
    if(!validOffer(o)){this.ui.status('Unsupported name or size (32 MiB per file, 64 KiB per text).');return false;}
    if(!this.send({op:'offer',...o})){this.ui.status('Exchange is disconnected.');return false;}
    this.outgoing={offer:o,data,phase:'offered'};this.touch();this.ui.status('Waiting for the other person to accept.');return true;
  }
  accept(){const i=this.incoming;if(!i||i.approved)return;i.approved=true;
    if(!this.send({op:'accept',id:i.offer.id})){this.cancel('Disconnected.');return;}this.touch();this.ui.status('Receiving…');}
  private onMessage(v:unknown){
    const i=this.incoming;
    if(v instanceof ArrayBuffer){if(!i || !i.append(v)){this.cancel('Unexpected data; transfer discarded.');return;}this.touch();this.ui.progress(i.received,i.offer.size);return;}
    if(typeof v!=='string'||v.length>1024){this.cancel('Invalid exchange message.');return;}
    let m: Record<string,unknown>;try{m=JSON.parse(v);if(!m||typeof m!=='object')return;}catch{return;}
    if(m.op==='offer'){
      if(!validOffer(m))return;
      if(this.busy){this.send({op:'cancel',id:m.id});return;}
      this.incoming=new Incoming(m);this.touch();this.ui.offer(m);return;
    }
    if(m.op==='cancel'&&(i?.offer.id===m.id||this.outgoing?.offer.id===m.id)){this.reset();this.ui.status('Other person cancelled.');return;}
    if(m.op==='accept'&&this.outgoing?.offer.id===m.id&&this.outgoing?.phase==='offered'){void this.transmit();return;}
    if(m.op==='end'&&i&&i.offer.id===m.id){
      const blob=i.finish();if(!blob){this.cancel('Incomplete transfer discarded.');return;}
      this.send({op:'ack',id:m.id});this.reset();this.ui.received(i.offer,blob);return;
    }
    if(m.op==='ack'&&this.outgoing?.offer.id===m.id&&this.outgoing?.phase==='done'){this.reset();this.ui.status('Received by the other person.');}
  }
  private async transmit(){
    const out=this.outgoing;if(!out)return;out.phase='sending';this.ui.status('Sending…');
    try{
      for(let pos=0;pos<out.data.size;pos+=CHUNK){
        while(this.ch.bufferedAmount>256*1024){if(this.outgoing!==out)return;await new Promise(r=>setTimeout(r,15));}
        const bytes=await out.data.slice(pos,pos+CHUNK).arrayBuffer();if(this.outgoing!==out)return;
        this.ch.send(bytes);this.touch();this.ui.progress(pos+bytes.byteLength,out.data.size);
      }
      if(this.outgoing!==out)return;out.phase='done';if(!this.send({op:'end',id:out.offer.id}))throw Error();
      this.touch();this.ui.status('Waiting for delivery confirmation.');
    }catch{if(this.outgoing===out)this.cancel('Send failed.');}
  }
}
