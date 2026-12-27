"""Draws the cursor pets (assets/pets/<id>.png), made for this app.

Each sheet is one row of 128 x 128 frames, facing right (the app mirrors them for left):
  0 stand, 1-4 run, 5 sit, 6 sleep.
The pets are built from round 3D parts (balls and rounded sticks) seen from a little above,
lit softly, with a light sticker edge. Run: python scripts/make_pets.py [preview.png] [pet ids]
Needs numpy and Pillow (only to make the pictures, not to build the app).
"""
import math
import sys
from pathlib import Path

import numpy as np
from PIL import Image

SIZE = 128          # one frame, in pixels
SS = 4              # drawn this many times bigger, then made smaller (smooth edges)
N = SIZE * SS
UNIT = N / 100.0    # a frame is 100 x 100 units
FRAMES = 7
GROUND_Y = 91.0     # where the feet stand, in frame units (y down)
YAW = math.radians(-38)     # the pet turns this much towards us
PITCH = math.radians(16)    # we look down this much
SOFT = 1.6          # how softly parts melt into each other (units)

_ys, _xs = np.mgrid[0:N, 0:N].astype(np.float64)
SX = (_xs + 0.5) / UNIT
SY = (_ys + 0.5) / UNIT


def hexc(h):
    return np.array([int(h[i:i + 2], 16) / 255.0 for i in (0, 2, 4)])


def norm(v):
    v = np.asarray(v, float)
    return v / np.linalg.norm(v)


def rot_z(a):
    c, s = math.cos(a), math.sin(a)
    return np.array([[c, -s, 0], [s, c, 0], [0, 0, 1.0]])


def rot_y(a):
    c, s = math.cos(a), math.sin(a)
    return np.array([[c, 0, s], [0, 1, 0], [-s, 0, c]])


# Model space: x = the pet's forward, y = its left, z = up; feet at z = 0.
# View space: x right, y up, z towards us.
_yaw = rot_z(YAW)
_view = np.array([[1, 0, 0], [0, math.sin(PITCH), math.cos(PITCH)], [0, -math.cos(PITCH), math.sin(PITCH)]]) @ _yaw
_inv = _view.T


def to_view(p):
    return _view @ np.asarray(p, float)


class Part:
    def __init__(self, name, color, frame=None):
        self.name = name
        self.color = color      # rgb, or f(P model, part) -> rgb array
        self.frame = frame      # for the head: (centre, forward, left, up, radius)


class Scene:
    def __init__(self):
        self.balls = []         # (centre model, radius, part index)
        self.parts = []

    def part(self, name, color, frame=None):
        self.parts.append(Part(name, color, frame))
        return len(self.parts) - 1

    def ball(self, c, r, pi):
        self.balls.append((np.asarray(c, float), r, pi))

    def stick(self, a, b, ra, rb, pi, step=0.45):
        a, b = np.asarray(a, float), np.asarray(b, float)
        n = max(2, int(np.linalg.norm(b - a) / step) + 1)
        for i in range(n):
            t = i / (n - 1)
            self.ball(a + (b - a) * t, ra + (rb - ra) * t, pi)

    def curve(self, pts, ra, rb, pi, step=0.35):
        pts = [np.asarray(p, float) for p in pts]
        # Catmull-Rom through the points
        dense = []
        for i in range(len(pts) - 1):
            p0 = pts[max(i - 1, 0)]
            p1, p2 = pts[i], pts[i + 1]
            p3 = pts[min(i + 2, len(pts) - 1)]
            for k in range(12):
                t = k / 12
                dense.append(0.5 * ((2 * p1) + (-p0 + p2) * t + (2 * p0 - 5 * p1 + 4 * p2 - p3) * t * t + (-p0 + 3 * p1 - 3 * p2 + p3) * t ** 3))
        dense.append(pts[-1])
        total = sum(np.linalg.norm(dense[i + 1] - dense[i]) for i in range(len(dense) - 1))
        run = 0.0
        last = None
        for i, p in enumerate(dense):
            if i:
                run += np.linalg.norm(p - dense[i - 1])
            if last is None or np.linalg.norm(p - last) >= step or i == len(dense) - 1:
                t = run / total
                self.ball(p, ra + (rb - ra) * t, pi)
                last = p


def render(scene, shift, decals, eyes_open=True):
    """Balls -> a soft height field (seen from the front), then light, colours and decals."""
    acc = np.zeros((N, N))
    best = np.full((N, N), -1e9)
    who = np.full((N, N), -1, int)
    ox, oy = shift
    for c, r, pi in scene.balls:
        v = to_view(c)
        cx, cy = v[0] + ox, GROUND_Y - (v[1] + oy)     # frame units, y down
        x0, x1 = int(max(0, (cx - r - 1) * UNIT)), int(min(N, (cx + r + 1) * UNIT + 1))
        y0, y1 = int(max(0, (cy - r - 1) * UNIT)), int(min(N, (cy + r + 1) * UNIT + 1))
        if x0 >= x1 or y0 >= y1:
            continue
        dx = SX[y0:y1, x0:x1] - cx
        dy = SY[y0:y1, x0:x1] - cy
        q = r * r - dx * dx - dy * dy
        inside = q > 0
        h = v[2] + np.sqrt(np.where(inside, q, 0))
        acc[y0:y1, x0:x1] += np.where(inside, np.exp((h - 80) / SOFT), 0)
        win = inside & (h > best[y0:y1, x0:x1])
        best[y0:y1, x0:x1] = np.where(win, h, best[y0:y1, x0:x1])
        who[y0:y1, x0:x1] = np.where(win, pi, who[y0:y1, x0:x1])
    cov = acc > 0
    H = np.where(cov, 80 + SOFT * np.log(np.where(cov, acc, 1)), 0)

    # Normals from the height field (view space)
    gy, gx = np.gradient(H, 1 / UNIT)
    nx, ny, nz = -gx, gy, np.ones_like(H)       # (y in the frame goes down)
    ln = np.sqrt(nx * nx + ny * ny + nz * nz)
    nx, ny, nz = nx / ln, ny / ln, nz / ln

    # Every point back in model space (for colours and markings)
    vx = SX - ox
    vy = GROUND_Y - SY - oy
    vz = H
    P = np.stack([vx, vy, vz], -1) @ _inv.T      # (rows are model points)

    rgb = np.zeros((N, N, 3))
    for pi, part in enumerate(scene.parts):
        m = who == pi
        if not m.any():
            continue
        if callable(part.color):
            rgb[m] = part.color(P[m], part)
        else:
            rgb[m] = part.color

    # Decals (eyes, nose, ...), painted in the head's own frame
    for d in decals:
        d(rgb, P, who, scene, eyes_open)

    # Light: soft key from upper left, a fill from below, darker in creases
    L = norm([-0.5, 0.65, 0.58])
    lam = nx * L[0] + ny * L[1] + nz * L[2]
    wrap = np.clip((lam + 0.45) / 1.45, 0, 1)
    blur = box_blur(H, 9 * SS)
    crease = np.clip((blur - H) / 9.0, 0, 1) * cov
    light = 0.70 + 0.40 * wrap - 0.22 * crease
    rim = np.clip(1 - nz, 0, 1) ** 2 * 0.10
    rgb = np.clip(rgb * light[..., None] + rim[..., None], 0, 1)

    return rgb, cov.astype(float), H


def box_blur(a, r):
    if r < 1:
        return a
    k = 2 * r + 1
    p = np.pad(a, r, mode="edge")
    c = np.cumsum(np.cumsum(p, 0), 1)
    c = np.pad(c, ((1, 0), (1, 0)))
    return (c[k:, k:] - c[:-k, k:] - c[k:, :-k] + c[:-k, :-k]) / (k * k)


def finish(rgb, cov, edge=hexc("EEF0F6"), width=4.2):
    # The light sticker edge: everything grown by `width`, under the pet.
    grow = box_blur(box_blur(cov, int(width * UNIT * 0.6)), int(width * UNIT * 0.5))
    ecov = np.clip((grow - 0.015) * 40.0, 0, 1)
    a = cov + ecov * (1 - cov)
    rgb = rgb * cov[..., None] + edge * (ecov * (1 - cov))[..., None]
    out = np.dstack([rgb, a])
    out = out.reshape(SIZE, SS, SIZE, SS, 4).mean(axis=(1, 3))
    al = out[..., 3:4]
    col = np.where(al > 0, out[..., :3] / np.maximum(al, 1e-6), 0)
    return Image.fromarray((np.dstack([col, al]) * 255 + 0.5).clip(0, 255).astype(np.uint8), "RGBA")


# ---- the pets ----

def head_local(P, frame):
    c, f, l, u, r = frame
    d = P - c
    return np.stack([d @ f, d @ l, d @ u], -1) / r      # forward, left, up, in head radii


def make(pet, pose, t=0.0):
    s = Scene()
    k = pet
    a = t * 2 * math.pi

    # --- skeleton per pose (model units) ---
    bob = 0.0
    if pose == "stand":
        chest, hip = (9, 0, 25), (-11, 0, 24)
        head_c = (19, 0, 47)
        fl = [((13, 6.5, 20), (14, 6.5, 3)), ((13, -6.5, 20), (13, -6.5, 3))]
        hl = [((-13, 6.5, 20), (-13, 6.5, 3)), ((-13, -6.5, 20), (-14, -6.5, 3))]
        tail = [(-22, 0, 28), (-30, 0, 36), (-33, 0, 48), (-29, 0, 57)]
        head_yaw, head_pitch = -0.85, 0.05
    elif pose == "run":
        bob = 2.2 * abs(math.sin(a))
        chest, hip = (10, 0, 25 + bob), (-11, 0, 25 + bob)
        head_c = (21, 0, 46 + bob)
        sw = 9.0
        fl, hl = [], []
        for side, ph in ((6.5, 0.0), (-6.5, math.pi)):
            fl.append(((13, side, 21 + bob), (13 + sw * math.sin(a + ph), side, 3 + 4 * max(0, math.cos(a + ph)))))
        for side, ph in ((6.5, math.pi * 0.5), (-6.5, math.pi * 1.5)):
            hl.append(((-13, side, 21 + bob), (-13 + sw * math.sin(a + ph), side, 3 + 4 * max(0, math.cos(a + ph)))))
        w = 3 * math.sin(a)
        tail = [(-22, 0, 29 + bob), (-31, w * 0.3, 35 + bob), (-37, w, 43 + bob), (-38, w, 51 + bob)]
        head_yaw, head_pitch = -0.6, 0.0
    elif pose == "sit":
        chest, hip = (5, 0, 26), (-7, 0, 13)
        head_c = (10, 0, 46)
        fl = [((9, 6, 20), (11, 6, 3)), ((9, -6, 20), (11, -6, 3))]
        hl = [((-7, 9, 12), (2, 10, 3)), ((-7, -9, 12), (2, -10, 3))]
        tail = [(-17, 0, 5), (-22, -8, 3.5), (-16, -16, 3.5), (-4, -18, 3.5)]
        head_yaw, head_pitch = -0.9, 0.05
    else:  # sleep: a curled-up loaf
        chest, hip = (6, 0, 11), (-10, 0, 11)
        head_c = (13, -7, 16)
        fl = [((12, 4, 6), (22, 3, 3.5)), ((12, -4, 6), (21, -10, 3.5))]
        hl = []
        tail = [(-20, 0, 6), (-18, -12, 4.5), (-4, -18, 4.5), (12, -18, 4.5)]
        head_yaw, head_pitch = -1.0, -0.15

    # --- parts ---
    head_r = k["head_r"]
    hf = norm(rot_z(head_yaw) @ rot_y(-head_pitch) @ np.array([1.0, 0, 0]))
    hl_ = norm(np.cross([0, 0, 1.0], hf))
    hu = norm(np.cross(hf, hl_))
    head_frame = (np.asarray(head_c, float), hf, hl_, hu, head_r)

    fur = k["fur"]
    body = s.part("body", k.get("body_col", fur))
    legs = s.part("legs", k.get("leg_col", k.get("body_col", fur)))
    paws = s.part("paws", k.get("paw_col", k.get("leg_col", fur)))
    tailp = s.part("tail", k.get("tail_col", fur))
    head = s.part("head", k.get("head_col", fur), head_frame)
    muzzle = s.part("muzzle", k.get("muzzle_col", k.get("head_col", fur)), head_frame)
    ears = s.part("ears", k.get("ear_col", fur), head_frame)
    extra = s.part("extra", k.get("extra_col", fur), head_frame)

    def H(f, l, u):
        return head_frame[0] + (hf * f + hl_ * l + hu * u) * head_r

    # Torso, belly and neck
    tr = k.get("torso_r", (11.5, 11.0))
    if pose == "sleep":
        s.stick(hip, chest, 12.5, 11.5, body)
    else:
        s.stick(hip, chest, tr[1], tr[0], body)
        s.stick(chest, np.array(head_c) - np.array([2, 0, 10]), 9.5, 9.0, body)

    # Legs and paws
    lr = k.get("leg_r", 4.6)
    for top, foot in fl + hl:
        s.stick(top, foot, lr, lr * 0.92, legs)
        s.ball(np.array(foot) + np.array([1.4, 0, 0.6]), lr * 1.08, paws)
    if pose == "sit":
        for side in (1, -1):        # big folded thighs
            s.ball((-6, side * 8.5, 10), 9.0, body)

    # Tail
    tr0, tr1 = k.get("tail_r", (4.0, 3.2))
    s.curve(tail, tr0, tr1, tailp)

    # Head, cheeks and muzzle
    s.ball(head_c, head_r, head)
    for side in (1, -1):
        s.ball(H(0.05, side * 0.42, -0.28), head_r * 0.62, head)
    s.ball(H(0.62, 0, -0.30), head_r * 0.36, muzzle)

    # Ears
    if k["ears"] == "cat":
        for side in (1, -1):
            base = H(-0.08, side * 0.55, 0.62)
            tip = H(-0.18, side * 0.80, 1.55)
            s.stick(base, tip, head_r * 0.40, head_r * 0.06, ears, 0.5)
    elif k["ears"] == "round":
        for side in (1, -1):
            s.stick(H(-0.1, side * 0.62, 0.62), H(-0.15, side * 0.80, 0.98), head_r * 0.34, head_r * 0.30, ears, 0.5)
    elif k["ears"] == "floppy":
        for side in (1, -1):
            s.stick(H(-0.05, side * 0.86, 0.45), H(0.05, side * 1.02, -0.45), head_r * 0.30, head_r * 0.34, ears, 0.5)

    # Bow / collar
    if "collar" in k and pose != "sleep":
        col = s.part("collar", k["collar"])
        nb = np.array(head_c) - np.array([1, 0, head_r * 0.92])
        for i in range(24):
            ang = i / 24 * 2 * math.pi
            s.ball(nb + np.array([math.cos(ang) * 9.0, math.sin(ang) * 9.0, 0]), 2.0, col)
        # The front of the neck: between where the body and the head face.
        nf = norm(np.array([1.0, 0, 0]) + hf * 1.5)
        nl = norm(np.cross([0, 0, 1.0], nf))
        if k.get("bowtie"):
            front = nb + nf * 10.5 + np.array([0, 0, 0.5])
            s.ball(front, 3.0, col)
            for side in (1, -1):
                s.stick(front, front + nl * side * 7.5 + np.array([0, 0, 1.2]), 2.6, 4.8, col, 0.3)
        if k.get("tag"):
            tagp = s.part("tag", hexc("F4C542"))
            s.ball(nb + nf * 10.4 + np.array([0, 0, -2.8]), 2.4, tagp)
    if "bow" in k:
        bp = s.part("bow", k["bow"])
        knot = H(0.05, 0.0, 1.02)
        s.ball(knot, head_r * 0.13, bp)
        for side in (1, -1):
            s.stick(knot, knot + hl_ * side * head_r * 0.42 + hu * head_r * 0.12, head_r * 0.10, head_r * 0.22, bp, 0.4)

    decals = [lambda rgb, P, who, sc, op: face(k, rgb, P, who, sc, op, head, muzzle, ears, head_frame)]
    rgb, cov, _ = render(s, k.get("shift", (52, 0)), decals, eyes_open=(pose != "sleep"))
    return finish(rgb, cov)


def face(k, rgb, P, who, sc, eyes_open, head, muzzle, ears, frame):
    hm = (who == head) | (who == muzzle)
    q = head_local(P, frame)            # forward, left, up
    f, l, u = q[..., 0], q[..., 1], q[..., 2]
    front = f > 0.15

    def paint(mask, col, amount=1.0):
        m = mask
        if not m.any():
            return
        a = amount if np.isscalar(amount) else amount[m][..., None]
        rgb[m] = rgb[m] * (1 - a) + np.asarray(col) * a

    # Markings on the head first
    for mark in k.get("marks", []):
        mark(rgb, f, l, u, hm, paint)

    # Inner ears
    em = who == ears
    if k["ears"] == "cat":
        inner = em & (f > -0.05) & (np.abs(np.abs(l) - 0.70) < 0.17 + 0.0 * u)
        fade = np.clip((u - 0.55) / 0.5, 0, 1)
        paint(inner, k.get("ear_in", hexc("F0A0A8")), 0.85 * fade)
    elif k["ears"] == "round":
        inner = em & (f > -0.08)
        paint(inner, k.get("ear_in", hexc("35191A")), 0.9)

    # Eyes
    for side in (1, -1):
        cu, cl = 0.06, side * 0.36
        du, dl = (u - cu) / 0.27, (l - cl) / 0.21
        r = np.sqrt(du * du + dl * dl)
        on = hm & front
        if eyes_open:
            ring = k.get("eye_ring")
            paint(on & (r < 1.0), hexc("1A1414"))
            iris = on & (r < (0.86 if ring is not None else 0.0))
            if ring is not None:
                paint(iris, ring)
                paint(on & (r < 0.66), k["eye"])
            else:
                paint(on & (r < 0.86), k["eye"])
            paint(on & (r < 0.52), hexc("120E0E"))
            # Shine: a big one up-left and a small one down-right
            s1 = np.sqrt(((u - cu - 0.10) / 0.10) ** 2 + ((l - cl - 0.06 * -1) / 0.08) ** 2)
            paint(on & (s1 < 1), hexc("FFFFFF"))
            s2 = np.sqrt(((u - cu + 0.10) / 0.05) ** 2 + ((l - cl + 0.07) / 0.04) ** 2)
            paint(on & (s2 < 1), hexc("FFFFFF"), 0.85)
        else:
            # Closed: a soft curve
            curve = np.abs(du - 0.15 * (dl * dl) + 0.1) < 0.16
            paint(on & curve & (np.abs(dl) < 1.0), k.get("lid", hexc("2A1E1C")))

    # Nose and mouth
    nm = hm & (f > 0.5)
    nr = np.sqrt(((u + 0.16) / 0.075) ** 2 + (l / 0.10) ** 2)
    paint(nm & (nr < 1) & (u > -0.16 - 0.075 + (np.abs(l) * 0.4)), k.get("nose", hexc("F08A9A")))
    for side in (1, -1):
        mr = np.abs(np.sqrt((u + 0.30) ** 2 + (l - side * 0.075) ** 2) - 0.075)
        paint(nm & (mr < 0.018) & (u < -0.30), hexc("3A2A28"), 0.8)

    # Blush
    if k.get("blush", True) and eyes_open:
        for side in (1, -1):
            br = np.sqrt(((u + 0.20) / 0.09) ** 2 + ((l - side * 0.55) / 0.14) ** 2)
            paint(hm & front & (br < 1), hexc("FF8FA3"), 0.45 * np.clip(1 - br, 0, 1) * 2)


def white_muzzle(col, top=0.25, blaze=True):
    def m(rgb, f, l, u, hm, paint):
        zone = hm & (f > 0.2) & (u < -0.02 - 0.35 * np.abs(l))
        if blaze:
            zone |= hm & (f > 0.5) & (np.abs(l) < 0.10 + 0.25 * np.clip(-u, 0, 1)) & (u < top)
        paint(zone, col)
    return m


def siamese_mask(col):
    def m(rgb, f, l, u, hm, paint):
        r = np.sqrt((u + 0.18) ** 2 / 0.30 + l * l / 0.40)
        k = np.clip((1.05 - r) * 1.6, 0, 1) * (f > 0)
        paint(hm, col, k)
    return m


def panda_face(cream, mark):
    def m(rgb, f, l, u, hm, paint):
        paint(hm & (f > 0.3) & (u < -0.05 - 0.3 * np.abs(l)), cream)
        for side in (1, -1):
            br = np.sqrt(((u - 0.32) / 0.08) ** 2 + ((l - side * 0.34) / 0.14) ** 2)
            paint(hm & (f > 0) & (br < 1), cream)
            ch = np.sqrt(((u + 0.12) / 0.26) ** 2 + ((l - side * 0.72) / 0.22) ** 2)
            paint(hm & (ch < 1), cream)
            tear = np.sqrt(((u + 0.08) / 0.16) ** 2 + ((l - side * 0.36) / 0.05) ** 2)
            paint(hm & (f > 0) & (tear < 1) & (u < -0.02), mark, 0.6)
    return m


def puppy_spot(col):
    def m(rgb, f, l, u, hm, paint):
        r = np.sqrt(((u - 0.12) / 0.32) ** 2 + ((l + 0.40) / 0.30) ** 2)
        paint(hm & (r < 1), col)
    return m


def body_marks(fn):
    """Colours that depend on where on the body (model space)."""
    return lambda P, part: fn(P)


TUX_W = hexc("F6F2EC")
TUX_K = hexc("1F1C1E")


def tux_body(P):
    x, y, z = P[:, 0], P[:, 1], P[:, 2]
    white = (x > 10) & (z < 40) & (np.abs(y) < 8 + (z < 20) * 3)
    white |= (x > 2) & (z < 14) & (np.abs(y) < 6)
    return np.where(white[:, None], TUX_W, TUX_K)


def tux_tail(P):
    x, z = P[:, 0], P[:, 2]
    return np.where(((z > 52) | (x < -34) & (z > 46))[:, None], TUX_W, TUX_K)


SIA_FUR = hexc("F1E2CB")
SIA_PT = hexc("4E352C")


def sia_tail(P):
    x, y, z = P[:, 0], P[:, 1], P[:, 2]
    k = np.clip((np.hypot(x + 20, z - 28) + np.abs(y) * 0.6 - 6) / 14, 0, 1)[:, None]
    return SIA_FUR * (1 - k) + SIA_PT * k


def sia_legs(P):
    z = P[:, 2]
    k = np.clip((22 - z) / 12, 0, 1)[:, None]
    return SIA_FUR * (1 - k) + SIA_PT * k


PUP_W = hexc("FAF4EA")
PUP_B = hexc("A8693C")


def pup_body(P):
    x, y, z = P[:, 0], P[:, 1], P[:, 2]
    spot = ((x + 6) / 10) ** 2 + ((z - 33) / 7) ** 2 + ((y - 4) / 14) ** 2 < 1
    spot |= ((x + 14) / 7) ** 2 + ((z - 28) / 8) ** 2 < 1
    return np.where(spot[:, None], PUP_B, PUP_W)


def pup_tail(P):
    z = P[:, 2]
    return np.where((z > 44)[:, None], PUP_B, PUP_W)


RP_FUR = hexc("C65A32")
RP_DARK = hexc("3A1C1A")
RP_RING = hexc("E8A66E")
RP_CREAM = hexc("FDEBD8")


def rp_tail(P):
    x, y, z = P[:, 0], P[:, 1], P[:, 2]
    d = np.hypot(np.hypot(x + 20, y), z - 28)
    ring = np.sin(d * 0.55) > 0.15
    return np.where(ring[:, None], RP_RING, RP_FUR)


def rp_body(P):
    z = P[:, 2]
    return np.where((z < 17)[:, None], RP_DARK, RP_FUR)


PETS = {
    "tuxedo": dict(
        fur=TUX_K, head_r=19.0, ears="cat", eye=hexc("4A3826"), eye_ring=hexc("8BD44A"),
        body_col=body_marks(tux_body), leg_col=TUX_K, paw_col=TUX_W, tail_col=body_marks(tux_tail),
        muzzle_col=TUX_W, marks=[white_muzzle(TUX_W)], ear_in=hexc("F2A0AA"),
        collar=hexc("E0353A"), bowtie=True, blush=False, lid=hexc("BDB6B0"),
    ),
    "siamese": dict(
        fur=SIA_FUR, head_r=19.0, ears="cat", eye=hexc("5AA9EE"), eye_ring=None,
        leg_col=body_marks(sia_legs), paw_col=SIA_PT, tail_col=body_marks(sia_tail), ear_col=SIA_PT,
        muzzle_col=SIA_PT, marks=[siamese_mask(SIA_PT)], ear_in=hexc("8C6658"), nose=hexc("3A2620"), blush=False,
    ),
    "puppy": dict(
        fur=PUP_W, head_r=19.0, ears="floppy", eye=hexc("2B1D16"), eye_ring=None,
        body_col=body_marks(pup_body), tail_col=body_marks(pup_tail), ear_col=PUP_B,
        muzzle_col=PUP_W, marks=[puppy_spot(PUP_B)], nose=hexc("2A1E1C"),
        collar=hexc("3F7BE0"), tag=True, tail_r=(3.4, 2.6),
    ),
    "red-panda": dict(
        fur=RP_FUR, head_r=19.5, ears="round", eye=hexc("2A1512"), eye_ring=None,
        body_col=body_marks(rp_body), leg_col=RP_DARK, paw_col=RP_DARK, tail_col=body_marks(rp_tail),
        ear_col=RP_CREAM, ear_in=RP_DARK, muzzle_col=RP_CREAM, marks=[panda_face(RP_CREAM, hexc("8E3A1E"))],
        nose=hexc("2A1512"), bow=hexc("FF86B8"), tail_r=(5.6, 4.6),
    ),
}


def sheet(pid):
    k = PETS[pid]
    frames = [make(k, "stand")] + [make(k, "run", i / 4) for i in range(4)] + [make(k, "sit"), make(k, "sleep")]
    out = Image.new("RGBA", (SIZE * FRAMES, SIZE))
    for i, f in enumerate(frames):
        out.paste(f, (i * SIZE, 0))
    return out


def main():
    root = Path(__file__).resolve().parent.parent / "assets" / "pets"
    root.mkdir(parents=True, exist_ok=True)
    only = [a for a in sys.argv[1:] if not a.endswith(".png")]
    sheets = []
    for pid in PETS:
        if only and pid not in only:
            continue
        s = sheet(pid)
        s.save(root / f"{pid}.png", optimize=True)
        sheets.append(s)
        print(pid, (root / f"{pid}.png").stat().st_size, "bytes")
    preview = [a for a in sys.argv[1:] if a.endswith(".png")]
    if preview:
        w = SIZE * FRAMES
        bg = Image.new("RGBA", (w, SIZE * len(sheets)), (0x1B, 0x1A, 0x22, 255))
        for i, s in enumerate(sheets):
            bg.alpha_composite(s, (0, i * SIZE))
        bg.save(preview[0])
        sm = Image.new("RGBA", (48 * FRAMES * 2 + 20, 48 * len(sheets) + 10), (0x1B, 0x1A, 0x22, 255))
        sm.paste((235, 235, 235, 255), (48 * FRAMES + 20, 0, sm.width, sm.height))
        for i, s in enumerate(sheets):
            small = s.resize((48 * FRAMES, 48), Image.LANCZOS)
            sm.alpha_composite(small, (0, i * 48 + 5))
            sm.alpha_composite(small, (48 * FRAMES + 20, i * 48 + 5))
        sm.resize((sm.width * 2, sm.height * 2), Image.NEAREST).save(preview[0].replace(".png", "_small.png"))


if __name__ == "__main__":
    main()
