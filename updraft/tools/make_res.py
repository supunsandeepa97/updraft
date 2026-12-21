"""Turn assets/updraft.ico into assets/updraft.res (icon group 1) for the linker.

No resource compiler is needed: the .res format is written directly.
Run: python tools/make_res.py   (from clients/updraft)
"""
import os
import struct

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ICO = os.path.join(HERE, "assets", "updraft.ico")
RES = os.path.join(HERE, "assets", "updraft.res")


def entry(rtype, rid, data, flags):
    hdr = struct.pack("<IIHHHHIHHII", len(data), 32, 0xFFFF, rtype, 0xFFFF, rid, 0, flags, 0x0409, 0, 0)
    pad = b"\0" * ((4 - len(data) % 4) % 4)
    return hdr + data + pad


def main():
    ico = open(ICO, "rb").read()
    _, kind, count = struct.unpack_from("<HHH", ico, 0)
    assert kind == 1, "not an .ico"
    out = struct.pack("<IIHHHHIHHII", 0, 32, 0xFFFF, 0, 0xFFFF, 0, 0, 0, 0, 0, 0)
    group = struct.pack("<HHH", 0, 1, count)
    for i in range(count):
        w, h, cc, rsv, planes, bpp, size, off = struct.unpack_from("<BBBBHHII", ico, 6 + 16 * i)
        out += entry(3, i + 1, ico[off:off + size], 0x1010)  # RT_ICON
        group += struct.pack("<BBBBHHIH", w, h, cc, rsv, planes, bpp, size, i + 1)
    out += entry(14, 1, group, 0x1030)  # RT_GROUP_ICON, id 1
    open(RES, "wb").write(out)
    print(f"{RES}: {count} images, {len(out)} bytes")


if __name__ == "__main__":
    main()
