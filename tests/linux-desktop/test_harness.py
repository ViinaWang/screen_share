"""Small logic checks; these do not claim the full integration gate passed."""
import socket
import struct
import unittest
from unittest.mock import Mock, patch
from pathlib import Path

from pointer import keep_pointer
from smoke import label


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
