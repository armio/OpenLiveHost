#!/usr/bin/env python3
"""Draw the OpenLiveHost app icon and write it in the forms the app needs.

    python3 packaging/macos/make_icon.py

writes packaging/macos/OpenLiveHost.icns (the macOS app icon) and
crates/olh-app/assets/icon-256.png (the window icon). It needs Pillow.

The icon is a chain as the app draws one: three plugin rows, each with its
power light on, joined by the signal, on the app's dark ground. Colours are
the design system's (docs/DESIGN.md): GROUND, ROW, SIGNAL, INK.
"""

import io
import struct
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parents[2]
SCALE = 2  # drawn at twice the size, then reduced, for smooth edges
SIZE = 1024 * SCALE

SIGNAL = (31, 244, 49)
INK = (232, 232, 232)


def s(v):
    return int(round(v * SCALE))


def vertical_gradient(size, top, bottom):
    image = Image.new("RGB", (1, size))
    for y in range(size):
        t = y / (size - 1)
        image.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    return image.resize((size, size))


def draw():
    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))

    # The macOS icon grid: an 824-point rounded square in a 1024 canvas.
    box = (s(100), s(100), s(924), s(924))
    radius = s(185)
    mask = Image.new("L", (SIZE, SIZE), 0)
    ImageDraw.Draw(mask).rounded_rectangle(box, radius, fill=255)

    # A soft shadow under it.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (box[0], box[1] + s(14), box[2], box[3] + s(14)), radius, fill=(0, 0, 0, 110)
    )
    canvas.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(s(18))))

    # The ground: the app's dark, a little lighter at the top.
    ground = vertical_gradient(SIZE, (46, 46, 46), (20, 20, 20)).convert("RGBA")
    ground.putalpha(mask)
    canvas.alpha_composite(ground)

    # A hairline round the edge, brighter at the top.
    edge = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(box, radius, outline=(255, 255, 255, 40), width=s(3))
    fade = vertical_gradient(SIZE, (255, 255, 255), (60, 60, 60)).convert("L")
    edge.putalpha(Image.composite(edge.getchannel("A"), Image.new("L", (SIZE, SIZE), 0), fade))
    canvas.alpha_composite(edge)

    rows = [330, 512, 694]
    left, right, half = 222, 802, 66
    light_x = left + 84
    light_r = 36

    # The signal, running through the power lights, behind the rows.
    glow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.rounded_rectangle(
        (s(light_x - 9), s(rows[0]), s(light_x + 9), s(rows[-1])), s(9), fill=SIGNAL + (150,)
    )
    canvas.alpha_composite(glow.filter(ImageFilter.GaussianBlur(s(10))))
    line = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(line).rounded_rectangle(
        (s(light_x - 6), s(rows[0]), s(light_x + 6), s(rows[-1])), s(6), fill=SIGNAL + (255,)
    )
    canvas.alpha_composite(line)

    for y in rows:
        layer = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
        d = ImageDraw.Draw(layer)
        # The row, a shade lighter than the ground, with a hairline.
        d.rounded_rectangle(
            (s(left), s(y - half), s(right), s(y + half)),
            s(40),
            fill=(58, 58, 58, 255),
            outline=(84, 84, 84, 255),
            width=s(3),
        )
        # The plugin's name, as a bar.
        d.rounded_rectangle(
            (s(light_x + 76), s(y - 15), s(light_x + 76 + 300), s(y + 15)), s(15), fill=INK + (255,)
        )
        canvas.alpha_composite(layer)

        # Its power light, on, with a glow.
        halo = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
        ImageDraw.Draw(halo).ellipse(
            (s(light_x - light_r - 14), s(y - light_r - 14), s(light_x + light_r + 14), s(y + light_r + 14)),
            fill=SIGNAL + (120,),
        )
        canvas.alpha_composite(halo.filter(ImageFilter.GaussianBlur(s(14))))
        dot = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
        ImageDraw.Draw(dot).ellipse(
            (s(light_x - light_r), s(y - light_r), s(light_x + light_r), s(y + light_r)), fill=SIGNAL + (255,)
        )
        canvas.alpha_composite(dot)

    return canvas.resize((1024, 1024), Image.LANCZOS)


def png(image, size):
    data = io.BytesIO()
    image.resize((size, size), Image.LANCZOS).save(data, "PNG", optimize=True)
    return data.getvalue()


def icns(image):
    # PNG-encoded entries, as iconutil writes them.
    entries = [
        (b"icp4", 16), (b"icp5", 32), (b"ic11", 32), (b"ic12", 64), (b"ic07", 128),
        (b"ic13", 256), (b"ic08", 256), (b"ic14", 512), (b"ic09", 512), (b"ic10", 1024),
    ]
    body = b"".join(
        kind + struct.pack(">I", 8 + len(data)) + data
        for kind, data in ((kind, png(image, size)) for kind, size in entries)
    )
    return b"icns" + struct.pack(">I", 8 + len(body)) + body


def main():
    image = draw()
    (ROOT / "packaging/macos/OpenLiveHost.icns").write_bytes(icns(image))
    window_icon = ROOT / "crates/olh-app/assets/icon-256.png"
    window_icon.parent.mkdir(parents=True, exist_ok=True)
    window_icon.write_bytes(png(image, 256))
    print("wrote packaging/macos/OpenLiveHost.icns and", window_icon.relative_to(ROOT))


if __name__ == "__main__":
    main()
