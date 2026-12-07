"""OS-independent grant checks and bounded input mapping. No OS I/O."""
import math
import time
# Linux input-event-codes.h (evdev), not X11 keycodes.
KEYS=dict(zip('KeyQ KeyW KeyE KeyR KeyT KeyY KeyU KeyI KeyO KeyP'.split(),range(16,26)))
KEYS.update(zip('KeyA KeyS KeyD KeyF KeyG KeyH KeyJ KeyK KeyL'.split(),range(30,39)))
KEYS.update(zip('KeyZ KeyX KeyC KeyV KeyB KeyN KeyM'.split(),range(44,51)))
KEYS.update(zip(['Digit'+c for c in '1234567890'],range(2,12)))
KEYS.update(zip(['F'+str(i) for i in range(1,11)],range(59,69)))
KEYS.update(Escape=1,Minus=12,Equal=13,Backspace=14,Tab=15,BracketLeft=26,BracketRight=27,Enter=28,ControlLeft=29,
 Semicolon=39,Quote=40,Backquote=41,ShiftLeft=42,Backslash=43,Comma=51,Period=52,Slash=53,ShiftRight=54,AltLeft=56,
 Space=57,CapsLock=58,F11=87,F12=88,NumpadEnter=96,ControlRight=97,AltRight=100,Home=102,ArrowUp=103,
 PageUp=104,ArrowLeft=105,ArrowRight=106,End=107,ArrowDown=108,PageDown=109,Insert=110,Delete=111,MetaLeft=125,MetaRight=126)
BUTTONS={'left':272,'right':273,'middle':274,'back':275,'forward':276}
def finite(x):return type(x) in (int,float) and math.isfinite(x)
def translate(e,node,size):
    if not isinstance(e,dict):return []
    k=e.get('k')
    if k=='move':
        x,y=e.get('x'),e.get('y')
        if not(finite(x) and finite(y) and 0<=x<=1 and 0<=y<=1):return []
        return [('NotifyPointerMotionAbsolute','udd',node,x*(size[0]-1),y*(size[1]-1))]
    if k in ('key','button'):
        code=e.get('code' if k=='key' else 'b')
        n=(KEYS if k=='key' else BUTTONS).get(code) if isinstance(code,str) else None
        if n is None or type(e.get('down')) is not bool:return []
        return [('NotifyKeyboardKeycode' if k=='key' else 'NotifyPointerButton','iu',n,int(e['down']))]
    if k=='wheel':
        x,y=e.get('dx'),e.get('dy')
        if not(finite(x) and finite(y)):return []
        return [('NotifyPointerAxis','dd',max(-1000,min(1000,x/12)),max(-1000,min(1000,y/12)))]
    if k=='text' and isinstance(e.get('text'),str) and len(e['text'])<=64:
        res=[]
        for c in e['text']:
            cp=ord(c)
            if cp<32 or cp==127 or 0xd800<=cp<=0xdfff:continue
            sym=cp if cp<=255 else 0x1000000|cp
            res.extend([('NotifyKeyboardKeysym','iu',sym,1),('NotifyKeyboardKeysym','iu',sym,0)])
        return res
    return []


class Grants:
    def __init__(self,clock=time.monotonic):
        self.clock=clock;self.owner=None;self.generation=0;self.pending={};self.denied={}
    def request(self,peer):
        self.prune()
        if self.owner==peer or self.denied.get(peer,0)>self.clock():return False
        self.pending.setdefault(peer,self.clock()+30);return True
    def prune(self):
        now=self.clock()
        self.pending={p:t for p,t in self.pending.items() if t>now}
        self.denied={p:t for p,t in self.denied.items() if t>now}
    def approve(self,peer):
        self.prune()
        if self.owner is not None or peer not in self.pending:return False
        self.pending.pop(peer);self.owner=peer;self.generation+=1;return True
    def revoke(self):
        self.owner=None;self.generation+=1
    def deny(self,peer):
        self.pending.pop(peer,None);self.denied[peer]=self.clock()+3
    def leave(self,peer):
        self.pending.pop(peer,None);self.denied.pop(peer,None)
        if self.owner==peer:self.revoke()
    def accepts(self,peer,grant):
        return self.owner is not None and self.owner==peer and type(grant) is int and grant==self.generation
