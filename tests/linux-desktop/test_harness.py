"""Small logic checks; these do not claim the full integration gate passed."""
import socket
import subprocess
import configparser
import os
import json
import shutil
import tempfile
import io
import struct
import unittest
from unittest.mock import Mock, patch
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont, ImageOps

from observe_launch import observe, startup_stderr
from pointer import keep_pointer
from smoke import (Smoke, SEAT_HOLD_MS, filtered_menu_result, fuzzel_recorded_launch, install_private_chooser,
                   label, portal_choice_row, rendered_label, rendered_viewer_action, rendered_viewer_waiting, source_footer, words)


def pack(*args):
    return struct.pack("=" + "I" * len(args), *args)


def msg(obj, op, args=b""):
    return pack(obj, (8 + len(args)) << 16 | op) + args


class HarnessTests(unittest.TestCase):
    def test_same_text_only_clicks_the_control_not_help_in_another_region(self):
        text = [("start", 5, 20, 32, 36), ("sharing", 38, 20, 70, 36),
                ("start", 120, 840, 148, 858), ("sharing", 158, 840, 201, 858)]
        self.assertEqual(label(text, "start sharing", (0, 700, 400, 960)), (160, 849))
        self.assertIsNone(label(text, "stop sharing"))
        self.assertIsNone(label([text[0], text[3]], "start sharing"))

    def test_only_a_filtered_result_below_the_query_can_approve_return(self):
        prompt = [("applications", 0, 10, 80, 20), ("screen", 85, 11, 120, 20),
                  ("share", 125, 11, 155, 20)]
        result = [("screen", 5, 28, 40, 39), ("share", 45, 28, 75, 39)]
        self.assertIsNone(filtered_menu_result(prompt))
        self.assertIsNone(filtered_menu_result([prompt[0], *result]))
        self.assertIsNotNone(filtered_menu_result([*prompt, *result]))

    def test_search_and_return_share_one_keyboard_at_the_observed_result(self):
        with tempfile.TemporaryDirectory() as directory:
            test = object.__new__(Smoke)
            test.out = Path(directory)
            test.shot = Mock()
            keyboard, menu = Mock(), Mock()
            keyboard.poll.return_value = menu.poll.return_value = None
            test.start = Mock(return_value=keyboard)
            rows = [("applications", 0, 10, 80, 20), ("screen", 85, 11, 120, 20),
                    ("share", 125, 11, 155, 20), ("screen", 5, 28, 40, 39), ("share", 45, 28, 75, 39)]
            def observe(_):
                keyboard.stdin.close.assert_not_called()  # Return blocked while reading menu pixels
                return rows
            with patch("smoke.words", side_effect=observe), patch("smoke.Image.open"):
                test.confirm_filtered_menu(menu)
            test.start.assert_called_once()
            _, args = test.start.call_args.args
            self.assertEqual(args[args.index("Screen Share")+1:args.index("Return")+1], ["-", "-k", "Return"])
            keyboard.stdin.close.assert_called_once_with()

    def test_popularity_cache_only_reports_a_real_positive_screen_share_entry(self):
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, {"XDG_CACHE_HOME": directory}):
            p = Path(directory) / "fuzzel"
            self.assertFalse(fuzzel_recorded_launch())
            p.write_text("Other app|2\nScreen Share|0\n")
            self.assertFalse(fuzzel_recorded_launch())
            p.write_text("Screen Share|1\n")
            self.assertTrue(fuzzel_recorded_launch())

    def test_source_action_is_read_from_real_mixed_polarity_ci_pixels(self):
        # Lossless left/lower crop of 02-start-window.png, Actions 48254782458,
        # at (0,480) in the actual 1440x960 Sway output. No private screen, no captures.
        with Image.open(Path(__file__).parent / "fixtures/start-footer-noble.png") as crop:
            im = Image.new("RGB", (1440, 960), "#252525")
            im.paste(crop, (0, 480))
        region = source_footer(*im.size)
        point, _ = rendered_label(im, "start sharing", region, footer=True)
        self.assertIsNotNone(point)
        self.assertTrue(150 < point[0] < 255 and 905 < point[1] < 932, point)
        # Wrong state must not click the start button. An identically printed label higher
        # on the page cannot serve as a substitute for a missing footer action either.
        self.assertIsNone(rendered_label(im, "stop sharing", region, footer=True)[0])
        im.paste(im.crop((70, 905, 330, 932)), (70, 145))
        ImageDraw.Draw(im).rectangle((70, 905, 330, 932), fill=im.getpixel((70, 916)))
        self.assertIsNone(rendered_label(im, "start sharing", region, footer=True)[0])

    def test_mixed_button_ink_can_be_read_in_a_large_dark_panel(self):
        with Image.open(Path(__file__).parent / "fixtures/start-footer-noble.png") as crop:
            point, _ = rendered_label(crop, "start sharing")
        self.assertIsNotNone(point)
        self.assertTrue(150 < point[0] < 255 and 425 < point[1] < 452, point)

    def test_admit_reads_real_primary_button_only_in_the_requested_waiting_row(self):
        # Lossless crop at (408,322) from identical 07-pending-viewer.png files in
        # Actions 48282328519 and 48282340994 at 3831fb9, not a personal desktop.
        with Image.open(Path(__file__).parent / "fixtures/pending-viewer-noble.png") as crop:
            im = Image.new("RGB", (1440, 960), "#252525")
            im.paste(crop, (408, 322))
        point, evidence = rendered_viewer_action(im, "v2", "admit")
        self.assertIsNotNone(point, evidence)
        self.assertTrue(1272 < point[0] < 1319 and 334 < point[1] < 354, point)
        self.assertIsNone(rendered_viewer_action(im, "v3", "admit")[0])
        self.assertIsNone(rendered_viewer_action(im, "v2", "remove")[0])

        # One legit-looking label on another row cannot substitute for a missing
        # decision here. The half-occluded actual light button must fail closed.
        im.paste(im.crop((1265, 331, 1325, 357)), (1265, 389))
        ImageDraw.Draw(im).rectangle((1273, 334, 1300, 353), fill="#f2f2f2")
        self.assertIsNone(rendered_viewer_action(im, "v2", "admit")[0])

    def test_pending_row_under_light_polarity_keeps_exact_button_requirement(self):
        # Opposite-polarity derivative of the CI crop, not a second live capture.
        with Image.open(Path(__file__).parent / "fixtures/pending-viewer-noble.png") as crop:
            im = Image.new("RGB", (1440, 960), "#dadada")
            im.paste(ImageOps.invert(crop.convert("RGB")), (408, 322))
        point, evidence = rendered_viewer_action(im, "v2", "admit")
        self.assertIsNotNone(point, evidence)
        self.assertTrue(1272 < point[0] < 1319 and 334 < point[1] < 354, point)
        self.assertIsNone(rendered_viewer_action(im, "v3", "admit")[0])
        ImageDraw.Draw(im).rectangle((1273, 334, 1300, 353), fill="#0d0d0d")
        self.assertIsNone(rendered_viewer_action(im, "v2", "admit")[0])

    def test_fresh_approval_is_visible_even_with_pointer_on_remove(self):
        # Lossless panel from the identical Actions #35/#36 retry screenshots.
        # The pointer masks part of Remove; the exact ID and state are legible.
        with Image.open(Path(__file__).parent / "fixtures/retry-light-noble.png") as crop:
            im = Image.new("RGB", (1440, 960), "#f3f3f4")
            im.paste(crop, (400, 145))
        pending, evidence = rendered_viewer_waiting(im, "v2")
        self.assertTrue(pending, evidence)
        self.assertFalse(rendered_viewer_waiting(im, "v3")[0])
        state = im.crop((1122, 332, 1261, 354))
        ImageDraw.Draw(im).rectangle((1122, 332, 1261, 354), fill="#ffffff")
        im.paste(state, (1122, 400))
        self.assertFalse(rendered_viewer_waiting(im, "v2")[0])  # status off the ID's row

    def test_remove_requires_the_admitted_status_and_same_viewer_row(self):
        im = Image.new("RGB", (1440, 960), "#252525")
        draw = ImageDraw.Draw(im)
        font = ImageFont.truetype("DejaVuSans.ttf", 15)
        draw.text((420, 330), "Viewer ID: v2", fill="#f2f2f2", font=font)
        draw.text((1251, 330), "Admitted", fill="#64e388", font=font)
        draw.text((1340, 330), "Remove", fill="#f2f2f2", font=font)
        point, evidence = rendered_viewer_action(im, "v2", "remove")
        self.assertIsNotNone(point, evidence)
        self.assertTrue(1340 < point[0] < 1404 and 331 < point[1] < 348, point)
        self.assertIsNone(rendered_viewer_action(im, "v3", "remove")[0])
        self.assertIsNone(rendered_viewer_action(im, "v2", "admit")[0])

    def test_portal_offers_the_visible_source_below_its_own_prompt(self):
        # Synthetic visual unit (not a real portal run): same font/size as the private picker.
        im = Image.new("RGB", (600, 130), "#23252b")
        draw = ImageDraw.Draw(im)
        font = ImageFont.truetype("DejaVuSans.ttf", 20)
        draw.text((18, 18), "Share output: ", fill="#efefef", font=font)
        draw.rectangle((12, 50, 588, 80),fill="#3f4350")
        draw.text((24, 52), "HEADLESS-1", fill="#ffffff", font=font)
        rows = words(im)
        self.assertIsNotNone(portal_choice_row(rows, "HEADLESS-1"), rows)
        self.assertIsNone(portal_choice_row(rows, "HEADLESS-2"))
        # Help text elsewhere, or the display name without the chooser, cannot approve.
        self.assertIsNone(portal_choice_row(rows[2:], "HEADLESS-1"))
        displaced = [(t,x,y+200,X,Y+200) if y>48 else (t,x,y,X,Y) for t,x,y,X,Y in rows]
        self.assertIsNone(portal_choice_row(displaced, "HEADLESS-1"))

    def test_chooser_forwards_backend_stdin_and_only_interactive_stdout(self):
        # Make a test-only executable in place of the system menu in a COPY of the generated
        # helper. It stands in for the human decision; the shipping QA config has no stub knob.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            config = root / "config"
            install_private_chooser(root, config)
            ini = configparser.ConfigParser(interpolation=None)
            ini.read(config)
            self.assertEqual(ini["screencast"]["chooser_type"], "dmenu")
            wrapper = Path(ini["screencast"]["chooser_cmd"])
            source = wrapper.read_text()
            self.assertIn("exec /usr/bin/fuzzel --dmenu ", source)
            self.assertNotIn("HEADLESS", source)
            probe = root / "menu-probe"
            probe.write_text('#!/bin/sh\ncat > "$XDG_RUNTIME_DIR/offered"\n'
                             '[ "$1" = --dmenu ] || exit 42\n'
                             '[ "$DECISION" = accept ] || exit 1\n'
                             'sed -n "2p" "$XDG_RUNTIME_DIR/offered"\n')
            probe.chmod(0o700)
            wrapper.write_text(source.replace("/usr/bin/fuzzel", str(probe)))
            offered = b"Display-A\nDisplay-B\n"
            for decision, code, stdout in (("cancel", 1, b""), ("accept", 0, b"Display-B\n")):
                r = subprocess.run([str(wrapper)], input=offered, capture_output=True, timeout=3,
                                   env=dict(os.environ, XDG_RUNTIME_DIR=tmp, DECISION=decision))
                self.assertEqual((r.returncode, r.stdout), (code, stdout))
                self.assertEqual((root/"offered").read_bytes(), offered)
            self.assertEqual(len((root/"picker-pids").read_text().splitlines()), 2)

    def test_picker_decision_requires_live_picker_and_sends_a_real_key(self):
        smoke = object.__new__(Smoke)
        smoke.start = Mock()
        with patch("smoke.pid_alive", side_effect=[True, False]):
            smoke.decide_picker(2, 1234, "Return")
        smoke.start.assert_called_once_with("picker-2-key", ["wtype","-k","Return","-s",SEAT_HOLD_MS])
        with patch("smoke.pid_alive", return_value=False), self.assertRaises(RuntimeError):
            smoke.decide_picker(3, 1234, "Return")
        with self.assertRaises(RuntimeError):
            smoke.decide_picker(3, 1234, "Display-A")

    def test_menu_observer_preserves_selected_command_and_observes_real_exit(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            # Spaces in an installed archive's path must survive as one argument.
            selected = output / "selected app"
            selected.write_text('#!/bin/sh\necho "renderer error $XDG_ACTIVATION_TOKEN" >&2\nexit 17\n')
            selected.chmod(0o755)
            env = dict(os.environ, XDG_ACTIVATION_TOKEN="test-token-value",
                       FUZZEL_DESKTOP_FILE_ID="screen-share.desktop")
            self.assertEqual(observe([str(selected)], output, selected, env), 17)
            result = json.loads((output / "02-menu-exec.json").read_text())
            self.assertEqual((result["stage"], result["code"]), ("exited", 17))
            self.assertEqual(result["command"], str(selected))
            self.assertEqual((output / "02-gpui-stderr.log").read_text(), "renderer error [redacted]\n")

    def test_menu_observer_never_substitutes_expected_for_wrong_command(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            expected = Path(shutil.which("true"))
            for args in (["false"], ["true", "--anything"], ["no-such-executable-qa"]):
                with self.subTest(args=args):
                    env = dict(os.environ, FUZZEL_DESKTOP_FILE_ID="screen-share.desktop")
                    self.assertNotEqual(observe(args, output, expected, env), 0)
                    self.assertEqual(json.loads((output / "02-menu-exec.json").read_bytes())["stage"], "rejected")

    def test_no_post_map_or_token_contents_in_stderr_evidence(self):
        with tempfile.TemporaryDirectory() as directory:
            out, mapped = io.BytesIO(), Path(directory) / "mapped"
            startup_stderr([b"renderer: Bearer fixture-value\n"], out, mapped, [])
            self.assertEqual(out.getvalue(), b"renderer: Bearer [redacted]\n")
            mapped.touch()
            startup_stderr([b"post-map text"], out, mapped, [])
            self.assertNotIn(b"post-map", out.getvalue())

    def test_active_close_precheck_requires_fresh_capture_and_live_publisher(self):
        smoke = object.__new__(Smoke)
        smoke.app_pid = 123
        smoke.monitor_members = ["ScreenCast.OpenPipeWireRemote"]
        smoke.tree = Mock(return_value={"id": 20, "pid": 123})
        smoke.helpers = Mock(return_value={124})
        smoke.video_nodes = Mock(return_value={"51", "52"})
        with patch("smoke.listeners", return_value=["0100007F"]), patch("smoke.urllib.request.urlopen") as open_url:
            response = open_url.return_value.__enter__.return_value
            self.assertIsNone(smoke.reopened_share({"51"}))  # still the first grant
            smoke.monitor_members.append("ScreenCast.OpenPipeWireRemote")
            self.assertIsNone(smoke.reopened_share({"51", "52"}))  # nothing new to close
            open_url.assert_not_called()
            response.read.return_value = '{"publisherConnected":true,"share":{"state":"offline"}}'
            self.assertIsNone(smoke.reopened_share({"51"}))
            response.read.return_value = '{"publisherConnected":true,"share":{"state":"live"}}'
            self.assertEqual(smoke.reopened_share({"51"}), (20, {124}, {"52"}))
            open_url.assert_called_with("http://127.0.0.1:7800/api/info", timeout=2)

    def test_private_pointer_roundtrip_with_fragmented_registry_messages(self):
        name = b"zwlr_virtual_pointer_manager_v1\0"
        buf = bytearray(msg(2, 0, pack(28, len(name)) + name + b"\0" * (-len(name) % 4) + pack(2))
                        + msg(3, 0, pack(1)) + msg(6, 0, pack(2)))
        def fragment(n):
            chunk = bytes(buf[:min(n, 3)])
            del buf[:len(chunk)]
            return chunk
        client = Mock()
        client.recv.side_effect = fragment
        with patch.object(Path, "is_socket", return_value=True), patch.object(socket, "socket", return_value=client):
            self.assertIs(keep_pointer(Path("/tmp/screen-share-qa.fixture/run/wayland-0")), client)
        packets = [a.args[0] for a in client.sendall.call_args_list]
        self.assertEqual(packets[0], msg(1, 1, pack(2)))
        self.assertEqual(packets[3], msg(4, 0, pack(0, 5)))
        self.assertEqual(packets[-1], msg(1, 0, pack(6)))

    def test_pointer_never_opens_the_ordinary_user_session(self):
        with patch.object(socket, "socket", side_effect=AssertionError("socket opened on a real session")):
            with self.assertRaises(ValueError):
                keep_pointer(Path("/run/user/1000/wayland-0"))


if __name__ == "__main__":
    unittest.main()
