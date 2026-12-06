//! One bounded reliable data channel per locally enabled viewer. No filesystem/clipboard access here.
use serde::{Serialize,Deserialize};
use serde_json::{Value,json};
use std::{collections::VecDeque,sync::Arc,time::{Duration,Instant}};

pub const LABEL:&str="exchange-v1";
pub const CHUNK:usize=16*1024;
pub const FILE_LIMIT:usize=32*1024*1024;
pub const TEXT_LIMIT:usize=64*1024;
const TTL:Duration=Duration::from_secs(90);
#[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="lowercase")]
pub enum Kind {File,Text}
#[derive(Debug,Clone,Serialize,Deserialize)]
pub struct Offer {pub id:String,pub kind:Kind,pub name:String,pub size:usize}
impl Offer {
 pub fn valid(&self)->bool {
    self.id.len()==36 && self.id.bytes().all(|b|b.is_ascii_hexdigit()||b==b'-') &&
    !self.name.is_empty() && self.name.chars().count()<=128 && self.name!="." && self.name!=".." &&
    !self.name.chars().any(|c| c.is_control()||"/\\:*?\"<>|".contains(c)||('\u{202a}'..='\u{202e}').contains(&c)||('\u{2066}'..='\u{2069}').contains(&c)) &&
    self.size<=match self.kind {Kind::File=>FILE_LIMIT,Kind::Text=>TEXT_LIMIT}
 }
}
#[derive(Debug,Clone)]
pub enum Action {Enable, Disable, Accept(String), Cancel, Offer(Offer,Arc<[u8]>)}
#[derive(Debug,Clone)]
pub struct Delivery {pub offer:Offer,pub bytes:Arc<[u8]>}
#[derive(Debug,Clone,Serialize,Default)]
pub struct Summary {pub pending:Option<Offer>,pub message:String,pub bytes:usize,pub total:usize}
#[derive(Debug)]
enum Transfer {Incoming(Offer,Option<Vec<u8>>),Outgoing(Offer,Arc<[u8]>,usize,bool,bool)}
#[derive(Debug,Default)]
pub struct Exchange {state:Option<Transfer>,messages:VecDeque<Vec<u8>>,deadline:Option<Instant>,pub summary:Summary}
impl Exchange {
 fn touch(&mut self){self.deadline=Some(Instant::now()+TTL);}
 fn queue(&mut self,m:Value){if self.messages.len()<8{self.messages.push_back(serde_json::to_vec(&m).unwrap());}}
 fn clear(&mut self,msg:&str){self.state=None;self.deadline=None;self.summary=Summary{message:msg.to_owned(),..Default::default()};}
 fn id(&self)->Option<&str>{match self.state.as_ref()?{Transfer::Incoming(o,_)|Transfer::Outgoing(o,..)=>Some(&o.id)}}
 pub fn cancel(&mut self,msg:&str){if let Some(id)=self.id().map(str::to_owned){self.queue(json!({"op":"cancel","id":id}));}self.clear(msg);}
 pub fn action(&mut self,action:Action){
   match action {
    Action::Offer(o,data) if self.state.is_none() && o.valid() && o.size==data.len()=>{
      let mut m=serde_json::to_value(&o).unwrap();m["op"]=json!("offer");self.queue(m);
      self.summary=Summary{message:"Waiting for recipient".into(),total:o.size,..Default::default()};
      self.state=Some(Transfer::Outgoing(o,data,0,false,false));self.touch();
    }
    Action::Accept(id)=>{
      if let Some(Transfer::Incoming(o,buf))=&mut self.state && o.id==id && buf.is_none(){
        *buf=Some(Vec::new());self.queue(json!({"op":"accept","id":id}));self.summary.pending=None;self.summary.message="Receiving".into();self.touch();
      }
    }
    Action::Cancel=>self.cancel("Cancelled"),_=>{}
   }
 }
 pub fn receive(&mut self,binary:bool,bytes:&[u8])->Option<Delivery>{
   if binary{
      if let Some(Transfer::Incoming(o,Some(buf)))=&mut self.state &&
         !bytes.is_empty() && bytes.len()==CHUNK.min(o.size-buf.len()){
         buf.extend_from_slice(bytes);self.summary.bytes=buf.len();self.touch();
      }else{self.cancel("Unexpected chunk; discarded");}
      return None;
   }
   if bytes.len()>1024{self.cancel("Invalid message");return None;}
   let Ok(v)=serde_json::from_slice::<Value>(bytes)else{return None};
   let op=v.get("op").and_then(Value::as_str)?;let id=v.get("id").and_then(Value::as_str)?;
   if op=="offer" {
      let Ok(o)=serde_json::from_value::<Offer>(v.clone())else{return None};
      if !o.valid()||self.state.is_some(){self.queue(json!({"op":"cancel","id":id}));return None;}
      self.summary=Summary{pending:Some(o.clone()),message:"Awaiting your approval".into(),bytes:0,total:o.size};
      self.state=Some(Transfer::Incoming(o,None));self.touch();return None;
   }
   if Some(id)!=self.id(){return None;}
   match op{
     "cancel"=>self.clear("Peer cancelled"),
     "accept"=>{if let Some(Transfer::Outgoing(_,_,_,approved,false))=&mut self.state && !*approved{*approved=true;self.summary.message="Sending".into();self.touch();}},
     "ack"=>{if matches!(self.state,Some(Transfer::Outgoing(_,_,_,true,true))){self.clear("Peer confirmed receipt");}},
     "end"=>{
       if !matches!(&self.state,Some(Transfer::Incoming(o,Some(buf))) if o.size==buf.len()){self.cancel("Incomplete transfer");return None;}
       if let Some(Transfer::Incoming(offer,Some(buf)))=self.state.take(){
         if offer.kind==Kind::Text && std::str::from_utf8(&buf).is_err(){self.queue(json!({"op":"cancel","id":id}));self.clear("Invalid text");return None;}
         self.queue(json!({"op":"ack","id":id}));self.clear("Received; choose Save or Copy");
         return Some(Delivery{offer,bytes:buf.into()});
       }
     }
     _=>{}
   }
   None
 }
 /// Never advance on a full SCTP send buffer. Keep control/media responsive (at most four chunks per drive).
 pub fn pump(&mut self,mut send:impl FnMut(bool,&[u8])->bool){
   if self.deadline.is_some_and(|d|Instant::now()>=d){self.cancel("Timed out");}
   while let Some(m)=self.messages.front(){if !send(false,m){return;}self.messages.pop_front();}
   for _ in 0..4 {
     let Some(Transfer::Outgoing(o,data,offset,true,ended))=&mut self.state else{return;};
     if *ended{return;}
     if *offset==data.len(){if send(false,&serde_json::to_vec(&json!({"op":"end","id":o.id})).unwrap()){*ended=true;self.summary.message="Waiting for delivery confirmation".into();self.touch();}return;}
     let end=(*offset+CHUNK).min(data.len());if !send(true,&data[*offset..end]){return;}
     *offset=end;self.summary.bytes=end;self.touch();
   }
 }
}

#[cfg(test)]
mod tests{
 use super::*;
 fn offer(n:usize)->Offer{Offer{id:"01010101-0101-4101-8101-010101010101".into(),name:"demo.txt".into(),kind:Kind::File,size:n}}
 fn send(o:&Offer,op:&str)->Vec<u8>{let mut v=serde_json::to_value(o).unwrap();v["op"]=json!(op);serde_json::to_vec(&v).unwrap()}
 #[test] fn no_write_before_consent(){let o=offer(2);let mut x=Exchange::default();x.receive(false,&send(&o,"offer"));x.receive(true,&[1,2]);assert!(x.receive(false,&send(&o,"end")).is_none());assert!(x.state.is_none());}
 #[test] fn bounded_roundtrip_with_backpressure(){let o=offer(CHUNK+9);let data:Arc<[u8]>=vec![7;CHUNK+9].into();let mut a=Exchange::default();let mut b=Exchange::default();
 a.action(Action::Offer(o.clone(),data.clone()));a.pump(|k,v|{b.receive(k,v);true});b.action(Action::Accept(o.id.clone()));b.pump(|k,v|{a.receive(k,v);true});
 a.pump(|_,_|false);assert_eq!(a.summary.bytes,0);let mut got=None;
 a.pump(|k,v|{if let Some(d)=b.receive(k,v){got=Some(d);}true});assert_eq!(got.unwrap().bytes,data);
 b.pump(|k,v|{a.receive(k,v);true});assert!(a.state.is_none());}
 #[test] fn invalid_and_stale_offers(){let mut o=offer(FILE_LIMIT+1);assert!(!o.valid());o.size=0;o.name="../x".into();assert!(!o.valid());o.name="a".into();let mut x=Exchange::default();x.receive(false,&send(&o,"offer"));x.action(Action::Accept("wrong".into()));assert!(x.receive(false,&send(&o,"end")).is_none());}
}
