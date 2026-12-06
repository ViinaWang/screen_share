import unittest
from consent import Grants,translate


class ConsentTests(unittest.TestCase):
    def setUp(self):
        self.now=0
        self.g=Grants(lambda:self.now)

    def test_no_unrequested_or_expired_control(self):
        self.assertFalse(self.g.approve('v1'))
        self.assertTrue(self.g.request('v1'));self.now=30
        self.assertFalse(self.g.approve('v1'))

    def test_reconnect_and_handover_invalidate_old_grants(self):
        self.g.request('one');self.g.approve('one');old=self.g.generation
        self.assertTrue(self.g.accepts('one',old))
        self.assertFalse(self.g.accepts('two',old));self.assertFalse(self.g.accepts('one',True))
        self.g.leave('one');self.assertFalse(self.g.accepts('one',old))
        self.g.request('two');self.g.approve('two');self.assertFalse(self.g.accepts('two',old))

    def test_pending_requests_do_not_extend_deadlines(self):
        self.g.request('v');self.now=29;self.g.request('v');self.now=31
        self.assertFalse(self.g.approve('v'))

    def test_denial_and_cooldown(self):
        self.g.request('v');self.g.deny('v');self.assertFalse(self.g.request('v'))
        self.now=3;self.assertTrue(self.g.request('v'))

    def test_absolute_uses_logical_not_pixel_extent(self):
        self.assertEqual(translate({'k':'move','x':1,'y':0},123,(1280,720)),[('NotifyPointerMotionAbsolute','udd',123,1279,0)])

    def test_invalid_events(self):
        for event in [None,{'k':'move','x':float('nan'),'y':0},{'k':'move','x':-100,'y':0},{'k':'button','b':{},'down':True},{'k':'key','code':'KeyA','down':1},{'k':'text','text':'x'*65}]:
            self.assertEqual(translate(event,2,(10,10)),[])

    def test_chords_and_unicode(self):
        self.assertEqual(translate({'k':'key','code':'ControlRight','down':False},1,(10,10)),[('NotifyKeyboardKeycode','iu',97,0)])
        self.assertEqual(translate({'k':'text','text':'甲'},1,(10,10)),[('NotifyKeyboardKeysym','iu',0x1000000|ord('甲'),1),('NotifyKeyboardKeysym','iu',0x1000000|ord('甲'),0)])
