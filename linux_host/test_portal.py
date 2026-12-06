import unittest
from unittest.mock import AsyncMock
from types import SimpleNamespace
from dbus_next import Variant
from portal import Portal,RD,SC


class Picker(unittest.IsolatedAsyncioTestCase):
    async def start(self,control,granted=3,size=True):
        p=Portal();props={'source_type':Variant('u',1)}
        if size:props['size']=Variant('(ii)',[100,200])
        vals=[{'session_handle':'/session/test'}]+([{}] if control else [])+[{},dict(streams=[(22,props)],devices=granted)]
        p.request=AsyncMock(side_effect=vals);p.call=AsyncMock(return_value=SimpleNamespace(body=[0],unix_fds=[77]))
        await p.start(control);return p
    async def test_combined_picker_uses_one_session(self):
        p=await self.start(True);self.assertTrue(p.controls)
        self.assertEqual([(c.args[0],c.args[1]) for c in p.request.call_args_list],[(RD,'CreateSession'),(RD,'SelectDevices'),(SC,'SelectSources'),(RD,'Start')])
        self.assertEqual(p.fd,77);self.assertEqual(p.node,22)
    async def test_view_only_never_requests_devices(self):
        p=await self.start(False);self.assertFalse(p.controls)
        self.assertTrue(all(c.args[0]==SC for c in p.request.call_args_list))
    async def test_partial_permission_and_unknown_geometry_fail_closed(self):
        self.assertFalse((await self.start(True,1)).controls);self.assertFalse((await self.start(True,size=False)).controls)
    async def test_denial_does_not_try_another_backend(self):
        p=Portal();p.request=AsyncMock(side_effect=RuntimeError('denied'));p.call=AsyncMock()
        with self.assertRaises(RuntimeError):await p.start(True)
        self.assertFalse(p.controls);p.call.assert_not_called()
