#!/usr/bin/env python3
"""Compares g-text's glyphs with HarfBuzz's own (spike g, plan-linux.md §20).

Usage: g-text --dump ... | hb-check.py

Neighbouring glyphs with one font, one direction and one script form a run; HarfBuzz (the system's libharfbuzz, through ctypes)
shapes the text of that run with the same font file, and both must give the
same glyphs in the same order with the same widths. Prints one line per
difference and a summary; exits 1 if there was a difference or a missing
glyph.
"""
import ctypes as c
import ctypes.util
import functools
import itertools
import json
import sys
import unicodedata

hb = c.CDLL(ctypes.util.find_library("harfbuzz") or "libharfbuzz.so.0")


class Info(c.Structure):
    _fields_ = [("gid", c.c_uint32), ("mask", c.c_uint32), ("cluster", c.c_uint32),
                ("v1", c.c_uint32), ("v2", c.c_uint32)]


class Position(c.Structure):
    _fields_ = [("xa", c.c_int32), ("ya", c.c_int32), ("xo", c.c_int32),
                ("yo", c.c_int32), ("v", c.c_uint32)]


class Variation(c.Structure):
    _fields_ = [("tag", c.c_uint32), ("value", c.c_float)]


P = c.c_void_p
for name, result, args in [
    ("hb_blob_create_from_file", P, [c.c_char_p]),
    ("hb_face_create", P, [P, c.c_uint]),
    ("hb_face_get_upem", c.c_uint, [P]),
    ("hb_font_create", P, [P]),
    ("hb_font_set_variations", None, [P, c.POINTER(Variation), c.c_uint]),
    ("hb_buffer_create", P, []),
    ("hb_buffer_destroy", None, [P]),
    ("hb_buffer_add_utf8", None, [P, c.c_char_p, c.c_int, c.c_uint, c.c_int]),
    ("hb_buffer_set_direction", None, [P, c.c_int]),
    ("hb_buffer_set_language", None, [P, P]),
    ("hb_language_from_string", P, [c.c_char_p, c.c_int]),
    ("hb_buffer_guess_segment_properties", None, [P]),
    ("hb_shape", None, [P, P, P, c.c_uint]),
    ("hb_buffer_get_glyph_infos", c.POINTER(Info), [P, c.POINTER(c.c_uint)]),
    ("hb_buffer_get_glyph_positions", c.POINTER(Position), [P, c.POINTER(c.c_uint)]),
]:
    function = getattr(hb, name)
    function.restype, function.argtypes = result, args

LTR, RTL = 4, 5


@functools.cache
def font(path, index, weight):
    face = hb.hb_face_create(hb.hb_blob_create_from_file(path.encode()), index)
    result = hb.hb_font_create(face)
    wght = Variation(int.from_bytes(b"wght", "big"), weight)
    hb.hb_font_set_variations(result, c.byref(wght), 1)
    return result, hb.hb_face_get_upem(face)


def shape(path, index, weight, text, start, end, rtl):
    """Shapes text[start:end] (bytes); the rest is context, as in a line."""
    handle, upem = font(path, index, weight)
    buffer = hb.hb_buffer_create()
    hb.hb_buffer_add_utf8(buffer, text, len(text), start, end - start)
    hb.hb_buffer_set_direction(buffer, RTL if rtl else LTR)
    # cosmic-text sets no language. Without this line HarfBuzz takes the one
    # of the terminal, and in a Turkish one every "i" is another glyph.
    hb.hb_buffer_set_language(buffer, hb.hb_language_from_string(b"und", -1))
    hb.hb_buffer_guess_segment_properties(buffer)
    hb.hb_shape(handle, buffer, None, 0)
    count = c.c_uint()
    infos = hb.hb_buffer_get_glyph_infos(buffer, c.byref(count))
    places = hb.hb_buffer_get_glyph_positions(buffer, c.byref(count))
    result = [(infos[i].gid, places[i].xa / upem, places[i].xo / upem, places[i].yo / upem)
              for i in range(count.value)]
    hb.hb_buffer_destroy(buffer)
    return result


def scripts(text):
    """The script of every character (by its Unicode name). Signs and spaces
    take the one before them, opening brackets and leading signs the next."""
    own = [unicodedata.name(ch, "").split(" ")[0] if ch.isalpha() else None for ch in text]
    result = []
    for i, ch in enumerate(text):
        following = next((script for script in own[i:] if script), "")
        if own[i] or not result or unicodedata.category(ch) == "Ps":
            result.append(own[i] or following or (result[-1] if result else ""))
        else:
            result.append(result[-1])
    return result


def main():
    labels = runs = bad = missing = substituted = 0
    for line in sys.stdin:
        label = json.loads(line)
        labels += 1
        text = label["text"].encode()
        missing += sum(g["id"] == 0 for g in label["glyphs"])
        by_byte = {}
        at = 0
        for ch, script in zip(label["text"], scripts(label["text"])):
            by_byte[at] = script
            at += len(ch.encode())
        key = lambda g: (g["file"], g["index"], g["level"] % 2, by_byte[g["start"]])
        # HarfBuzz answers from left to right, as drawn. So does cosmic-text,
        # except in a right-to-left line; there, marks without a width of
        # their own come after the letter they stand on.
        places = []
        for n, g in enumerate(label["glyphs"]):
            reading_order = label["rtl"] and g["level"] % 2
            places.append((round(g["x"], 2), -n if reading_order else n, g))
        drawn = [g for _, _, g in sorted(places, key=lambda p: p[:2])]
        for (path, index, rtl, _), group in itertools.groupby(drawn, key):
            group = list(group)
            start = min(g["start"] for g in group)
            end = max(g["end"] for g in group)
            ours = [(g["id"], g["w"], g["dx"], g["dy"]) for g in group]
            theirs = shape(path, index, label["weight"], text, start, end, rtl)
            runs += 1
            # Shaped glyphs (joined, reordered, ligated) differ from the
            # letters taken one by one; proves that the check is not trivial.
            single = []
            for i, ch in enumerate(text[start:end].decode()):
                single += [g[0] for g in shape(path, index, label["weight"], ch.encode(),
                                               0, len(ch.encode()), rtl)]
            substituted += sorted(single) != sorted(g[0] for g in ours)
            same = len(ours) == len(theirs) and all(
                a[0] == b[0] and all(abs(x - y) < 2e-3 for x, y in zip(a[1:], b[1:]))
                for a, b in zip(ours, theirs))
            if not same:
                bad += 1
                print(f"differs: {text[start:end].decode()!r} in {label['text']!r} ({path})")
                print("  g-text  ", [(g[0], *(round(v, 3) for v in g[1:])) for g in ours])
                print("  harfbuzz", [(g[0], *(round(v, 3) for v in g[1:])) for g in theirs])
    print(f"labels={labels} runs={runs} shaped_runs={substituted} different={bad} "
          f"missing_glyphs={missing}")
    sys.exit(1 if bad or missing or not labels else 0)


main()
