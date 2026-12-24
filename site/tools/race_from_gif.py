import json, os, re, subprocess, sys, tempfile
from PIL import Image, ImageOps

GIF = sys.argv[1] if len(sys.argv) > 1 else 'docs/race.gif'
OUT = sys.argv[2] if len(sys.argv) > 2 else 'site/race.json'
SIZE = 268435456
BOXES = {
    'w_t': (860, 12, 1195, 75), 'w_stat': (950, 163, 1200, 190),
    'f_t': (860, 272, 1195, 335), 'f_stat': (725, 410, 915, 437), 'f_line': (10, 443, 1200, 470),
}


def frames_and_times(tmp):
    subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', GIF, '-fps_mode', 'passthrough', os.path.join(tmp, '%03d.png')], check=True)
    pts = subprocess.run(['ffprobe', '-v', 'error', '-show_entries', 'frame=pts_time', '-of', 'csv=p=0', GIF], capture_output=True, text=True, check=True).stdout.split()
    names = sorted(n for n in os.listdir(tmp) if n.endswith('.png'))
    return [Image.open(os.path.join(tmp, n)).convert('RGB') for n in names], [float(x) for x in pts]


def ocr(frames, tmp):
    res = {}
    for k, box in BOXES.items():
        w, h = box[2] - box[0], box[3] - box[1]
        sc = 1 if k.endswith('_t') else 3
        paths = []
        for j, im in enumerate(frames):
            c = im.crop(box).convert('L')
            if sum(c.histogram()[:128]) > w * h * 0.5:
                c = c.crop((30, 8, w - 20, h - 8)).point(lambda v: 0 if v > 180 else 255)
            c = ImageOps.expand(c.resize((c.width * sc, c.height * sc), Image.LANCZOS), border=20, fill=255)
            p = os.path.join(tmp, f'{k}_{j:03d}.png')
            c.save(p)
            paths.append(p)
        lst = os.path.join(tmp, k + '.txt')
        open(lst, 'w').write('\n'.join(paths) + '\n')
        out = subprocess.run(['tesseract', lst, '-', '--psm', '7'], capture_output=True, text=True).stdout
        res[k] = [p.strip() for p in out.split('\f')[:len(frames)]]
    return res


def clock(s):
    m = re.search(r'(\d)\.(\d)', s)
    return float(m.group(1) + '.' + m.group(2)) if m else None


def offset(r, k, pts):
    xs = sorted(pts[i] - clock(r[k][i]) for i in range(1, len(pts)) if clock(r[k][i]) and 'done' not in r[k][i] and clock(r[k][i]) > 0.05)
    return round(xs[len(xs) // 2], 2)


def add(lst, t, *v):
    t = round(max(t, 0.0), 2) if t > 0.1 else 0.0
    if lst and list(lst[-1][1:]) == list(v):
        return
    lst.append([t, *v])


def build(r, pts):
    woff, foff = offset(r, 'w_t', pts), offset(r, 'f_t', pts)
    w, f = [], []
    n = len(pts)
    for i in range(1, n - 1):
        t = pts[i] - woff
        s = r['w_stat'][i]
        if 'done' in r['w_t'][i]:
            add(w, clock(r['w_t'][i]), 100, 'done', '')
            continue
        if s.startswith('Connecting'):
            add(w, t, 0, 'conn', 'Connecting')
        elif s.startswith('Checking'):
            add(w, t, 100, 'check', 'Checking SHA-256...')
        else:
            m = re.match(r'(\d+)%(?:\s+([\d.]+) MB/s ETA (\d\d:\d\d:\d\d))?', s)
            p = int(m.group(1))
            add(w, t, p, 'xfer', f'{p}%' + (f'  {m.group(2)} MB/s  ETA {m.group(3)}' if m.group(2) else ''))
    for i in range(1, n):
        t = pts[i] - foff
        st, ln = r['f_stat'][i], r['f_line'][i]
        if 'done' in r['f_t'][i]:
            add(f, clock(r['f_t'][i]), 100, 'done', '', '', '', '')
            continue
        if st.startswith('Connecting') or (not st and t < 0.5):
            add(f, t, 0, 'conn', 'Connecting', '00:00:00 elapsed', '--:--:-- left', '')
            continue
        m = re.search(r'(\d\d:\d\d:\d\d) elapsed\s+(\d\d:\d\d:\d\d|--:--.--)?\s*left.*?(\d{6,}) bytes \(([^)]*)\)', ln)
        if not m:
            add(f, t, 0, 'xfer0', 'Transferring', '', '', '')
            continue
        b = int(m.group(3))
        left = m.group(2) if m.group(2) and m.group(2)[0] != '-' else '--:--:--'
        add(f, t, int(b * 1000 // SIZE) / 10, 'xfer', 'Transferring', m.group(1) + ' elapsed', left + ' left', f'{b} bytes ({m.group(4)})')
    return {'source': GIF, 'size': SIZE, 'wherry': w, 'filezilla': f}


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp:
        frames, pts = frames_and_times(tmp)
        data = build(ocr(frames, tmp), pts)
    json.dump(data, open(OUT, 'w'), separators=(',', ':'))
    print(OUT, len(data['wherry']), len(data['filezilla']), data['wherry'][-1], data['filezilla'][-1])
