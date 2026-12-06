import {describe,expect,it} from 'vitest';
import {CHUNK, FILE_LIMIT, Incoming,TEXT_LIMIT,validOffer, Exchange} from './exchange';
const base={id:'01010101-0101-4101-8101-010101010101',kind:'file' as const,name:'abc.bin',size:2};
describe('bounded offers',()=>{
it.each(['..','/home/test','a\\b','abc\u0000','\u202ese.txt',''])('rejects unsafe name %j',name=>expect(validOffer({...base,name})).toBe(false));
it.each([-1,1.3,NaN,Infinity,FILE_LIMIT+1])('rejects size %s',size=>expect(validOffer({...base,size})).toBe(false));
it('bounds clipboard text independently',()=>{expect(validOffer({...base,kind:'text',size:TEXT_LIMIT+1})).toBe(false);expect(validOffer({...base,size:0})).toBe(true);});
it('needs consent, exact length, and whole chunks',()=>{const x=new Incoming({...base,size:CHUNK+1});expect(x.append(new ArrayBuffer(CHUNK))).toBe(false);x.approved=true;expect(x.append(new ArrayBuffer(1))).toBe(false);expect(x.finish()).toBeUndefined();expect(x.append(new ArrayBuffer(CHUNK))).toBe(true);expect(x.append(new ArrayBuffer(2))).toBe(false);expect(x.append(new ArrayBuffer(1))).toBe(true);expect(x.finish()?.size).toBe(CHUNK+1);});
it('requires consent even for an empty file',()=>{const x=new Incoming({...base,size:0});expect(x.finish()).toBeUndefined();x.approved=true;expect(x.finish()?.size).toBe(0);});
it('receiver does not read or acknowledge any payload before approval',()=>{
 const sent:string[]=[];const dc={readyState:'open',send:(v:string)=>sent.push(v),close:()=>{},onmessage:null as unknown as (e:{data:unknown})=>void};
 let received=0;const x=new Exchange(dc as unknown as RTCDataChannel,{offer(){},progress(){},received(){received++;},status(){},idle(){}});
 dc.onmessage({data:JSON.stringify({...base,op:'offer'})});expect(sent).toEqual([]);dc.onmessage({data:new ArrayBuffer(2)});expect(received).toBe(0);expect(JSON.parse(sent[0]).op).toBe('cancel');x.close();
});});
