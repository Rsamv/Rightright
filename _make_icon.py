from PIL import Image, ImageDraw, ImageFont
import os

HERE = os.path.dirname(os.path.abspath(__file__))
ASSETS = os.path.join(HERE, "assets")
os.makedirs(ASSETS, exist_ok=True)

TOP = (56, 132, 255)
BOT = (24, 78, 214)
FLAT = (37, 99, 235)
SIZES = [16, 24, 32, 48, 64, 128, 256]

font_path = r"C:\Windows\Fonts\segoeuib.ttf"
if not os.path.exists(font_path):
    font_path = r"C:\Windows\Fonts\arialbd.ttf"


def render(S):
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m = max(1, round(S * 0.045))
    rad = max(2, round(S * 0.22))
    if S >= 64:
        line = Image.new("RGBA", (1, S))
        for y in range(S):
            t = y / (S - 1)
            line.putpixel((0, y), (
                int(TOP[0] + (BOT[0] - TOP[0]) * t),
                int(TOP[1] + (BOT[1] - TOP[1]) * t),
                int(TOP[2] + (BOT[2] - TOP[2]) * t), 255))
        grad = line.resize((S, S))
        mask = Image.new("L", (S, S), 0)
        ImageDraw.Draw(mask).rounded_rectangle([m, m, S - m, S - m], radius=rad, fill=255)
        img.paste(grad, (0, 0), mask)
        hl = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        ImageDraw.Draw(hl).rounded_rectangle([m, m, S - m, S - m], radius=rad,
                                             outline=(255, 255, 255, 70), width=max(1, S // 100))
        img.alpha_composite(hl)
    else:
        ImageDraw.Draw(img).rounded_rectangle([m, m, S - m, S - m], radius=rad, fill=FLAT + (255,))

    d = ImageDraw.Draw(img)
    fs = max(6, round(S * 0.56))
    font = ImageFont.truetype(font_path, fs)
    text = "RR"
    bbox = d.textbbox((0, 0), text, font=font)
    w = bbox[2] - bbox[0]
    h = bbox[3] - bbox[1]
    x = round((S - w) / 2 - bbox[0])
    y = round((S - h) / 2 - bbox[1])
    d.text((x, y), text, font=font, fill=(255, 255, 255, 255))
    return img


imgs = {S: render(S) for S in SIZES}
imgs[256].save(os.path.join(ASSETS, "icon_preview.png"))
imgs[256].save(os.path.join(ASSETS, "icon.ico"), format="ICO", sizes=[(s, s) for s in SIZES])
print("WROTE", os.path.join(ASSETS, "icon.ico"))
print("ICO bytes:", os.path.getsize(os.path.join(ASSETS, "icon.ico")))