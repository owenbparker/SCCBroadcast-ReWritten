"""Writes Pillow reference results for the Rust pil module's parity test:
random pictures resized with every filter and size, converted, as raw files.
    python pil_vectors.py OUT_DIR"""
import os, random, sys, json
from PIL import Image
out = sys.argv[1]
os.makedirs(out, exist_ok=True)
rnd = random.Random(5)
cases = []
F = {"box": Image.BOX, "bilinear": Image.BILINEAR, "bicubic": Image.BICUBIC, "lanczos": Image.LANCZOS}
i = 0
for mode in ("L", "RGB", "RGBA"):
    for _ in range(14):
        w, h = rnd.randint(1, 60), rnd.randint(1, 60)
        img = Image.frombytes(mode, (w, h), bytes(rnd.getrandbits(8) for _ in range(w * h * len(mode))))
        for fname, f in F.items():
            ow, oh = rnd.choice([max(1, w // 3), w, w * 2 + 1, rnd.randint(1, 90)]), rnd.choice([max(1, h // 4), h, h * 3, rnd.randint(1, 90)])
            r = img.resize((ow, oh), f)
            name = f"c{i}"
            open(os.path.join(out, name + ".in"), "wb").write(img.tobytes())
            open(os.path.join(out, name + ".out"), "wb").write(r.tobytes())
            cases.append({"name": name, "mode": mode, "w": w, "h": h, "ow": ow, "oh": oh, "filter": fname})
            i += 1
json.dump(cases, open(os.path.join(out, "cases.json"), "w"))
print(len(cases), "cases")
