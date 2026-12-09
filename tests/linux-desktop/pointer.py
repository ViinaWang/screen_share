"""Keep wl_pointer capability present in the test's one virtual seat (no device, input, or host access)."""
import socket
import struct


def keep_pointer(socket_path):
    # The caller has already verified that this socket belongs to *its* new, headless-only Sway.
    # With no physical pointer, short-lived 'wlrctl pointer click' processes otherwise race app
    # wl_seat.capabilities handlers, leaving identical screenshots but lost clicks/clipboard serials.
    if not str(socket_path.parent).startswith("/tmp/screen-share-qa.") or not socket_path.is_socket():
        raise ValueError("Only the private test compositor is supported")
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.settimeout(5)
        sock.connect(str(socket_path))
        pack = lambda *ints: struct.pack("=" + "I" * len(ints), *ints)

        def send(object_id, opcode, args):
            sock.sendall(pack(object_id, ((8 + len(args)) << 16) | opcode) + args)

        def read(n):
            result = bytearray()
            while len(result) < n:
                chunk = sock.recv(n - len(result))
                if not chunk:
                    raise RuntimeError("Sway stopped while creating private pointer")
                result.extend(chunk)
            return bytes(result)

        # A tiny registry client; no event or input emulation is implemented here. Opcodes/wire
        # layout: wayland.xml (wl_display, wl_registry) and wlr-virtual-pointer-unstable-v1.xml.
        # 1=wl_display, 2=our registry, 3/6=roundtrip callbacks; 4=manager, 5=unused pointer.
        interface = b"zwlr_virtual_pointer_manager_v1\0"
        name = None
        send(1, 1, pack(2))                # wl_display.get_registry
        send(1, 0, pack(3))                # wl_display.sync
        while True:
            obj, hdr = struct.unpack("=II", read(8))
            op, size = hdr & 0xffff, hdr >> 16
            if size < 8 or size % 4:
                raise RuntimeError("Invalid private compositor reply")
            data = read(size - 8)
            if obj == 1 and op == 0:       # wl_display.error
                raise RuntimeError("Compositor refused private fixture pointer")
            if obj == 2 and op == 0:       # wl_registry.global
                global_id, length = struct.unpack_from("=II", data)
                if data[8:8+length] == interface:
                    name = global_id
            if obj == 3 and op == 0:
                if name is None:
                    raise RuntimeError("Sway has no virtual-pointer protocol")
                # wl_registry.bind(name, interface, version=1, new_id=4)
                send(2, 0, pack(name, len(interface)) + interface + b"\0"*(-len(interface) % 4) + pack(1, 4))
                send(4, 0, pack(0, 5))     # manager.create_virtual_pointer(default seat, new_id=5)
                send(1, 0, pack(6))
            if obj == 6 and op == 0:
                return sock
    except BaseException:
        sock.close()
        raise
