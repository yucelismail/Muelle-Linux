#!/usr/bin/env python3
"""Opens a window of X11 with the class that is given, until it is killed.

For test-live.sh. Speaks the protocol itself, so it needs no library.
"""

import os
import socket
import struct
import sys

name = sys.argv[1].encode()
number = os.environ["DISPLAY"].split(":")[1].split(".")[0]
x = socket.socket(socket.AF_UNIX)
x.connect(f"/tmp/.X11-unix/X{number}")


def padded(data):
    return data + bytes(-len(data) % 4)


def read(length):
    data = b""
    while len(data) < length:
        part = x.recv(length - len(data))
        if not part:
            sys.exit("the X server is gone")
        data += part
    return data


# The cookie, if the compositor made one: Xwayland of KWin asks for it.
kind = cookie = b""
if path := os.environ.get("XAUTHORITY"):
    with open(path, "rb") as file:
        data = file.read()
    fields, at = [], 2
    for _ in range(4):
        (length,) = struct.unpack_from(">H", data, at)
        fields.append(data[at + 2 : at + 2 + length])
        at += 2 + length
    kind, cookie = fields[2:]
x.sendall(struct.pack("<BxHHHHxx", ord("l"), 11, 0, len(kind), len(cookie)) + padded(kind) + padded(cookie))
accepted, length = struct.unpack("<B5xH", read(8))
setup = read(length * 4)
if accepted != 1:
    sys.exit(f"the X server refuses: {setup!r}")
(base,) = struct.unpack_from("<I", setup, 4)
(vendor,) = struct.unpack_from("<H", setup, 16)
formats = setup[21]
(root,) = struct.unpack_from("<I", setup, 32 + vendor + -vendor % 4 + 8 * formats)
WM_CLASS, STRING = 67, 31
value = b"instance\0" + name + b"\0"
# CreateWindow, ChangeProperty and MapWindow. With a background, or nothing
# would be drawn and the compositor would not get to see it.
BACKGROUND = 2
x.sendall(struct.pack("<BBHIIhhHHHHIII", 1, 0, 9, base, root, 0, 0, 64, 64, 0, 1, 0, BACKGROUND, 0))
x.sendall(struct.pack("<BBHIIIBxxxI", 18, 0, 6 + len(padded(value)) // 4, base, WM_CLASS, STRING, 8, len(value)) + padded(value))
x.sendall(struct.pack("<BBHI", 8, 0, 2, base))
print("mapped", flush=True)
while True:
    event = read(32)
    if event[0] == 0:
        sys.exit(f"X error {event[1]}")
