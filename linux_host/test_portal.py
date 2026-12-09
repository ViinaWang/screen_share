import os
import unittest
from unittest.mock import AsyncMock, patch
from types import SimpleNamespace
from dbus_next import Variant
from portal import Portal, PortalUnavailable, RD, SC, desktop_kind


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


    async def test_embedded_cursor_is_opt_in_and_limited_to_advertised_portal_mode(self):
        def fixture(mask):
            p=Portal()
            p.read_uint=AsyncMock(return_value=mask)
            p.request=AsyncMock(side_effect=[
                {'session_handle':'/session/cursor'}, {},
                {'streams':[(22,{'source_type':Variant('u',1)})]},
            ])
            p.call=AsyncMock(return_value=SimpleNamespace(body=[0],unix_fds=[77]))
            return p
        p=fixture(3)
        await p.start(False,show_cursor=True)
        self.assertEqual(p.request.await_args_list[1].kwargs['cursor_mode'].value,2)
        self.assertEqual(p.request.await_args_list[1].kwargs['types'].value,1)
        self.assertTrue(all(c.args[0]==SC for c in p.request.await_args_list))
        no_cursor=fixture(5)
        with self.assertRaisesRegex(PortalUnavailable,'without --show-cursor'):
            await no_cursor.start(False,show_cursor=True)
        no_cursor.request.assert_not_awaited()
        default=fixture(3)
        await default.start(False)
        default.read_uint.assert_not_awaited()
        self.assertNotIn('cursor_mode',default.request.await_args_list[1].kwargs)

    async def test_wrong_source_never_opens_pipewire(self):
        p=Portal()
        p.request=AsyncMock(side_effect=[
            {'session_handle':'/session/window'}, {}, {'streams':[(22,{'source_type':Variant('u',2)})]},
        ])
        p.call=AsyncMock()
        with self.assertRaisesRegex(PortalUnavailable,'non-monitor'):
            await p.start(False)
        p.call.assert_not_awaited()
        self.assertFalse(p.controls)


class WindowPicker(unittest.IsolatedAsyncioTestCase):
    def setup_portal(self, advertises, actual):
        p=Portal()
        p.read_uint=AsyncMock(return_value=advertises)
        props={} if actual is None else {'source_type':Variant('u',actual)}
        p.request=AsyncMock(side_effect=[{'session_handle':'/session/window'}, {}, dict(streams=[(28,props)])])
        p.call=AsyncMock(return_value=SimpleNamespace(body=[0],unix_fds=[77]))
        return p

    async def test_only_advertised_window_chooser_no_input(self):
        p=self.setup_portal(3,2)
        await p.start_window_checked()
        self.assertEqual([(c.args[0],c.args[1]) for c in p.request.call_args_list],
                         [(SC,'CreateSession'),(SC,'SelectSources'),(SC,'Start')])
        self.assertEqual(p.request.call_args_list[1].kwargs['types'].value,2)
        self.assertFalse(p.controls)

    async def test_unavailable_never_opens_picker_or_falls_back(self):
        for mask in (None,0,1):
            p=self.setup_portal(mask,None)
            with self.assertRaisesRegex(PortalUnavailable,'does not advertise'):
                await p.start_window_checked()
            p.request.assert_not_awaited()

    async def test_rejects_wrong_or_unknown_result_before_pipewire(self):
        for actual in (None,1,4):
            p=self.setup_portal(3,actual)
            with self.assertRaisesRegex(PortalUnavailable,'did not confirm'):
                await p.start_window_checked()
            p.call.assert_not_awaited()


class StartupPolicy(unittest.IsolatedAsyncioTestCase):
    @staticmethod
    def fake():
        p=Portal()
        p.read_uint=AsyncMock(return_value=3)
        p.watch_lock=AsyncMock()
        p.start=AsyncMock()
        return p

    async def test_hyprland_even_with_advertised_input_stays_one_time_view_only(self):
        original = self.fake()
        with patch.dict(os.environ,{'XDG_CURRENT_DESKTOP':'Hyprland','XDG_SESSION_TYPE':'wayland'},clear=True):
            with self.assertRaisesRegex(PortalUnavailable,'Hyprland'):
                await original.start_checked(True)
            with self.assertRaisesRegex(PortalUnavailable,'Hyprland'):
                await original.start_checked(False,monitor_lock=True)
            original.start.assert_not_awaited()
            original.watch_lock.assert_not_awaited()
            await original.start_checked(False)
            original.start.assert_awaited_once_with(False,show_cursor=False)
            original.read_uint.assert_not_awaited()
        self.assertEqual(desktop_kind({'XDG_CURRENT_DESKTOP':'wlroots:Hyprland'}),'hyprland')
        self.assertEqual(desktop_kind({'XDG_CURRENT_DESKTOP':'KDE','HYPRLAND_INSTANCE_SIGNATURE':'fixture'}),'hyprland')

    async def test_advertisement_is_not_permission_and_partial_input_never_starts_share(self):
        p=self.fake()
        with patch.dict(os.environ,{'XDG_CURRENT_DESKTOP':'KDE','XDG_SESSION_TYPE':'wayland'},clear=True):
            p.read_uint.return_value=1
            with self.assertRaisesRegex(PortalUnavailable,'did not advertise'):
                await p.start_checked(True)
            p.start.assert_not_awaited()
            p.read_uint.return_value=3
            p.watch_lock.side_effect=RuntimeError('locked')
            with self.assertRaisesRegex(RuntimeError,'locked'):
                await p.start_checked(True)
            p.start.assert_not_awaited()
            p.watch_lock.side_effect=None
            with self.assertRaisesRegex(PortalUnavailable,'did not grant'):
                await p.start_checked(True)
            p.start.assert_awaited_once_with(True,show_cursor=False)

    async def test_explicit_denial_never_switches_to_screencast(self):
        p=self.fake()
        p.start.side_effect=RuntimeError('declined')
        with patch.dict(os.environ,{'XDG_CURRENT_DESKTOP':'GNOME','XDG_SESSION_TYPE':'wayland'},clear=True):
            with self.assertRaisesRegex(RuntimeError,'declined'):
                await p.start_checked(True)
        p.start.assert_awaited_once_with(True,show_cursor=False)
        p.watch_lock.assert_awaited_once()

    async def test_missing_and_malformed_properties_stay_unknown(self):
        p=Portal()
        p.call=AsyncMock(side_effect=[SimpleNamespace(body=[Variant('s','3')]),
            RuntimeError('unknown interface'), SimpleNamespace(body=[Variant('u',2)]),
            SimpleNamespace(body=[Variant('u',3)])])
        self.assertIsNone(await p.read_uint(RD,'AvailableDeviceTypes'))
        self.assertIsNone(await p.read_uint(RD,'AvailableDeviceTypes'))
        self.assertEqual(await p.read_uint(SC,'AvailableCursorModes'),2)
        self.assertEqual(await p.read_uint(RD,'AvailableDeviceTypes'),3)
        p.dead.set()
        self.assertIsNone(await p.read_uint(RD,'AvailableDeviceTypes'))
        self.assertEqual(p.call.await_count,4)
