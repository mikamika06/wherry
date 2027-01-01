import html
import json
import os
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
OUT = os.path.abspath(sys.argv[sys.argv.index("--out") + 1]) if "--out" in sys.argv else os.path.join(ROOT, "_site")
ORIGIN = "https://mikamika06.github.io"
BASE = "/wherry/"
SITE = ORIGIN + BASE
REPO = "https://github.com/mikamika06/wherry"
REL = REPO + "/releases/latest"
DL = REL + "/download/"
DESIGN5 = REPO + "/blob/main/DESIGN.md#5-measured-against-filezilla"
INDEXNOW = "b9c57c4483a3e0e14773b360f1001bef"
OG_ALT = "Wherry, a free FileZilla alternative with S3 and WebDAV"
LEGAL = "Wherry is not affiliated with FileZilla or Tim Kosse. FileZilla is a registered trademark of Tim Kosse, named here only for comparison."
E = html.escape

RACE = json.load(open(os.path.join(HERE, "race.json")))
CSS = open(os.path.join(HERE, "static", "site.css")).read()

CMD_LINUX = "curl -L https://github.com/mikamika06/wherry/releases/latest/download/wherry-linux-x86_64.tar.gz | tar xz && ./wherry-linux-x86_64/wherry sftp://you@your-server"
CMD_XATTR = "xattr -d com.apple.quarantine /Applications/Wherry.app"
CMD_CARGO = "cargo install --locked --git https://github.com/mikamika06/wherry wherry"
CMD_PPK = "puttygen key.ppk -O private-openssh -o key"

PROTOS = [
    {"label": "SFTP", "port": 22, "kind": "", "group": "sftp", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
    {"label": "FTP", "port": 21, "kind": "ftp", "group": "ftp", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
    {"label": "FTPS (explicit)", "port": 21, "kind": "ftp", "group": "ftp", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
    {"label": "FTPS (implicit)", "port": 990, "kind": "ftp", "group": "ftp", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
    {"label": "S3", "port": 443, "kind": "s3", "group": "s3", "user": "Access key ID:", "pass": "Secret access key:", "logon": "Normal (password)"},
    {"label": "WebDAV", "port": 80, "kind": "", "group": "dav", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
    {"label": "WebDAV (HTTPS)", "port": 443, "kind": "", "group": "dav", "user": "User:", "pass": "Password:", "logon": "Normal (password)"},
]

SLICES = [
    (0, 108, "Menus and toolbar"),
    (108, 160, "Quickconnect bar"),
    (160, 335, "Message log"),
    (335, 395, "Tabs"),
    (395, 920, "Local and remote panes"),
    (920, 1240, "Queue and status bar"),
]


def git_date(path):
    try:
        d = subprocess.run(["git", "log", "-1", "--format=%cI", "--", path], cwd=ROOT, capture_output=True, text=True).stdout.strip()
        return d[:10] if d else None
    except OSError:
        return None


def ld(obj):
    return '<script type="application/ld+json">' + json.dumps(obj, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/") + "</script>"


def faq_html(items):
    out = ['<div class="faq rv">']
    for q, a in items:
        out.append(f"<details><summary>{E(q)}</summary><p>{a}</p></details>")
    out.append("</div>")
    return "".join(out)


def faq_ld(items):
    return {
        "@context": "https://schema.org",
        "@type": "FAQPage",
        "mainEntity": [
            {"@type": "Question", "name": q, "acceptedAnswer": {"@type": "Answer", "text": re.sub(r"<[^>]+>", "", a).replace("&amp;", "&").replace("&#x27;", "'").replace("&quot;", '"')}}
            for q, a in items
        ],
    }


def crumbs_ld(name, path):
    return {
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": [
            {"@type": "ListItem", "position": 1, "name": "Wherry", "item": SITE},
            {"@type": "ListItem", "position": 2, "name": name, "item": SITE + path},
        ],
    }


NAV = [
    ("vs-filezilla/", "Compare", ""),
    ("sftp-client-mac/", "Mac", "opt"),
    ("sftp-client-linux/", "Linux", "opt"),
    ("s3-client/", "S3 and WebDAV", "opt"),
    ("download/", "Download", ""),
]


def nav(path):
    items = "".join(
        f'<li class="{c}"><a href="{BASE}{p}"' + (' aria-current="page"' if p == path else "") + f">{E(t)}</a></li>"
        for p, t, c in NAV
    )
    gh = f'<li><a class="gh" href="{REPO}"><svg width="18" height="18" viewBox="0 0 16 16" aria-hidden="true" fill="currentColor"><path d="M8 0a8 8 0 0 0-2.53 15.59c.4.07.55-.17.55-.38v-1.33c-2.23.48-2.7-1.07-2.7-1.07-.36-.92-.89-1.17-.89-1.17-.73-.5.05-.49.05-.49.8.06 1.23.83 1.23.83.72 1.22 1.88.87 2.34.66.07-.52.28-.87.5-1.07-1.78-.2-3.65-.89-3.65-3.95 0-.87.31-1.59.83-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82a7.6 7.6 0 0 1 4 0c1.53-1.03 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.28.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48v2.2c0 .21.15.46.55.38A8 8 0 0 0 8 0Z"/></svg>GitHub</a></li>'
    return (
        f'<a class="skip" href="#main">Skip to content</a><header class="nav"><div class="wrap">'
        f'<a class="brand" href="{BASE}"><img src="{BASE}favicon.svg" width="30" height="30" alt="">Wherry</a>'
        f"<nav aria-label=\"Site\"><ul>{items}{gh}</ul></nav></div></header>"
    )


def footer():
    return f"""<footer class="foot"><div class="wrap"><div class="cols">
<div><a class="brand" href="{BASE}"><img src="{BASE}favicon.svg" width="30" height="30" alt="">Wherry</a>
<p style="margin-top:14px">A free two-pane client for SFTP, FTP, FTPS, S3 and WebDAV on Linux, macOS and Windows. MIT or Apache-2.0.</p>
<ul><li><a href="{REPO}">Source code on GitHub</a></li><li><a href="{REL}">Releases and SHA-256 sums</a></li><li><a href="{REPO}/issues">Report a server that misbehaves</a></li></ul></div>
<nav aria-label="Pages"><h2>Pages</h2><ul>
<li><a href="{BASE}vs-filezilla/">Wherry vs FileZilla, measured</a></li>
<li><a href="{BASE}winscp-for-mac-and-linux/">WinSCP for Mac and Linux</a></li>
<li><a href="{BASE}sftp-client-mac/">SFTP and FTP client for Mac</a></li>
<li><a href="{BASE}sftp-client-linux/">SFTP and FTP client for Linux</a></li>
<li><a href="{BASE}s3-client/">S3 and WebDAV client</a></li>
<li><a href="{BASE}download/">Download Wherry</a></li></ul></nav>
<div><h2>More native apps for Linux and Mac</h2><ul>
<li><a href="https://github.com/mikamika06/slipway">Slipway, a native GitHub Desktop for Linux</a></li>
<li><a href="https://github.com/mikamika06/ingot">Ingot, a bootable USB maker like Rufus for Mac and Linux</a></li>
<li><a href="https://github.com/mikamika06/kerf">Kerf, a lossless video cutter</a></li></ul></div>
</div><p class="legal">{E(LEGAL)} Wherry contains no FileZilla code or assets.</p></div></footer>"""


def head(p):
    url = SITE + p["path"]
    lds = "".join(ld(x) for x in p.get("ld", []))
    robots = '<meta name="robots" content="noindex">' if p.get("noindex") else ""
    canon = "" if p.get("noindex") else f'<link rel="canonical" href="{url}">'
    return f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{E(p['title'])}</title><meta name="description" content="{E(p['desc'])}">{canon}{robots}
<meta name="theme-color" content="#061119">
<meta property="og:type" content="website"><meta property="og:site_name" content="Wherry"><meta property="og:title" content="{E(p['og_title'])}"><meta property="og:description" content="{E(p['og_desc'])}"><meta property="og:url" content="{url}"><meta property="og:image" content="{SITE}og.png"><meta property="og:image:width" content="1280"><meta property="og:image:height" content="640"><meta property="og:image:alt" content="{E(OG_ALT)}">
<meta name="twitter:card" content="summary_large_image"><meta name="twitter:title" content="{E(p['og_title'])}"><meta name="twitter:description" content="{E(p['og_desc'])}"><meta name="twitter:image" content="{SITE}og.png"><meta name="twitter:image:alt" content="{E(OG_ALT)}">
<link rel="icon" href="{BASE}favicon.svg" type="image/svg+xml"><link rel="icon" href="{BASE}favicon-48.png" sizes="48x48" type="image/png">
<link rel="preload" href="{BASE}archivo.woff2" as="font" type="font/woff2" crossorigin>
<style>{CSS}</style><script>document.documentElement.className='js'</script>{lds}<script data-goatcounter="https://mikamika06.goatcounter.com/count" async src="https://gc.zgo.at/count.js"></script></head>"""


def page(p, body, extra=""):
    return head(p) + f'<body>{nav(p["path"])}<main id="main">{body}</main>{footer()}{extra}<script src="{BASE}site.js" defer></script></body></html>\n'


def race_state(t):
    def at(keys, t):
        i = 0
        while i + 1 < len(keys) and keys[i + 1][0] <= t:
            i += 1
        return keys[i]
    return at(RACE["wherry"], min(t, 5.5)), at(RACE["filezilla"], min(t, 9.0))


def lanes_html(t=5.5, note=True, again=True):
    w, f = race_state(t)
    wp, fp = w[1] / 100, f[1] / 100
    wst = "done in 5.5 s" if w[2] == "done" else w[3]
    fst = "done in 9.0 s" if f[2] == "done" else (f"{f[1]:.1f}%  {f[6]}" if f[2] == "xfer" else f[3])
    wc = "5.5 s" if w[2] == "done" else f"{t:.1f} s"
    fc = "9.0 s" if f[2] == "done" else f"{t:.1f} s"
    wcls = " done" if w[2] == "done" else ""
    fcls = " done" if f[2] == "done" else ""

    def lane(k, name, st, clock, p, cls, fin_label):
        return (
            f'<div class="lane lane-{k}{cls}" style="--p:{p:.4f}"><div class="lane-top"><strong>{E(name)}</strong><span class="st" aria-hidden="true">{E(st)}</span></div>'
            f'<div class="track"><div class="fill"></div><div class="flow"></div><div class="scanb"></div><div class="head"></div><span class="fin">{fin_label}</span></div>'
            f'<div class="clock"><output>{clock}</output><span class="tick" aria-hidden="true"></span></div></div>'
        )

    out = f'<div class="race" data-race="{BASE}race.json" aria-label="Race replayed in real time from one recorded run: Wherry downloads the 268 MB file in 5.5 seconds, FileZilla in 9.0 seconds" role="img"><div class="board"><div class="board-in">'
    out += lane("w", "Wherry", wst, wc, wp, wcls, "268 MB")
    out += lane("f", "FileZilla 3.66.5", fst, fc, fp, fcls, "268 MB")
    out += "</div></div></div>"
    if note:
        btn = '<button class="again" type="button" data-again>Run it again</button>' if again else ""
        out += (
            '<div class="race-note"><p>Real time, not sped up: one recorded run, replayed from the frames of the README\'s GIF. '
            "Both apps download the same 268 MB file from the same OpenSSH server through a link with a 100 ms round trip, default settings. "
            "Each timer runs from the double-click until the row leaves the queue, so Wherry's 5.5 s include its SHA-256 check.</p>"
            f"{btn}</div>"
        )
    return '<div class="racebox">' + out + "</div>"


def scene_html():
    w, f = race_state(5.5)
    wdone = w[2] == "done"
    fx = f[2] == "xfer"
    return f"""<div class="scene" data-scene aria-hidden="true"><div class="rig">
<div class="win win-w"><div class="win-title"><span class="dots"><i></i><i></i><i></i></span>Wherry</div>
<div class="qtabs"><span class="on" data-wtab>Queued files ({0 if wdone else 1})</span><span data-wtab>Failed transfers (0)</span><span data-wtab{' class="hit"' if wdone else ''}>Successful transfers ({1 if wdone else 0})</span></div>
<div class="qhead"><span>Server / Local file</span><span></span><span>Remote file</span><span></span><span></span></div>
<div class="qbody"><div class="rows{' gone' if wdone else ''}" data-wrows>
<div class="qrow srv"><span>sftp://wbench@127.0.0.1:42954</span></div>
<div class="qrow fil"><span>/dev/shm/race/wherry/site-backup.tar</span><span>&larr;</span><span>/dev/shm/race/remote/site-backup.tar</span></div>
<div class="wstat"><span>268,435,456</span><b data-wstat>{E(w[3])}</b></div></div></div></div>
<div class="win win-f"><div class="win-title"><span class="dots"><i></i><i></i><i></i></span>FileZilla 3.66.5</div>
<div class="qhead"><span>Server/Local file</span><span>Direction</span><span>Remote file</span><span>Size</span><span>Priority</span><span>Status</span></div>
<div class="qbody"><div class="rows" data-frows>
<div class="qrow srv"><span>sftp://wbench@127.0....</span></div>
<div class="qrow fil"><span>/dev/shm/race/filezill...</span><span>&lt;&lt;--</span><span>/dev/shm/race/remote/sit...</span><span>268.5 MB</span><span>Normal</span><span data-fst>{E(f[3])}</span></div>
<div class="fline" data-fline><span data-fel>{E(f[4])}</span><span data-fleft>{E(f[5])}</span><span class="fbar" data-fbar style="--p:{f[1]}%"{'' if fx else ' hidden'}><i></i><em data-fpct>{f[1]:.1f}%</em></span><span data-fbytes>{E(f[6])}</span></div>
</div></div></div></div></div>"""


def race_data():
    return ""


def bars(a, b, mx):
    da = max(0.25, a / mx * 1.4)
    db = max(0.25, b / mx * 1.4)
    return f'<span class="bars" aria-hidden="true"><i style="--a:{a / mx * 100:.1f}%;--d:{da:.2f}s"></i><i style="--b:{b / mx * 100:.1f}%;--d:{db:.2f}s"></i></span>'


README_TABLE = [
    ("Upload a website: 600 files in 613 folders, 105 MB, 100 ms round trip", "<strong>154 s</strong>", "591 s", (154, 591)),
    ("Download a website of the same shape, 91 MB, 100 ms round trip", "<strong>95 s</strong>", "676 s", (95, 676)),
    ("Download one 268 MB file, 100 ms round trip", "<strong>76 MB/s</strong>", "38 MB/s", (76, 38)),
    ("Upload one 268 MB file, 100 ms round trip", "20 MB/s", "20 MB/s", (20, 20)),
    ("Upload one 1.07 GB file over loopback", "<strong>705 MB/s</strong>", "355 MB/s", (705, 355)),
    ("Download one 1.07 GB file over loopback", "<strong>686 MB/s</strong>", "503 MB/s", (686, 503)),
    ("What you install on Linux", "one 15.2 MB file", "8 packages, 38.7 MB, on top of GTK 3", None),
]
README_NOTE = (
    "Medians of 2 to 5 runs on one Linux machine. The defaults differ: Wherry moves 4 files at a time and checks each "
    "with SHA-256, FileZilla moves 2 and does not check. Set to 2 at a time, Wherry took 308 s for the website upload and "
    "204 s for the download. Both single-file uploads over 100 ms stop at the 20 MB/s that OpenSSH's 2 MiB window allows. "
    f'Method and every run: <a href="{DESIGN5}">DESIGN.md</a>.'
)


def readme_table():
    rows = []
    for label, w, z, nums in README_TABLE:
        b = bars(nums[0], nums[1], max(nums)) if nums else ""
        rows.append(f'<tr><td>{E(label)}{b}</td><td class="w">{w}</td><td class="z">{z}</td></tr>')
    return (
        '<table class="mtable rv"><thead><tr><th scope="col">Same machine, same OpenSSH server, default settings</th><th scope="col">Wherry</th><th scope="col">FileZilla 3.66.5</th></tr></thead>'
        f'<tbody>{"".join(rows)}</tbody></table><p class="fine">{README_NOTE}</p>'
    )


def explode_html():
    sl = []
    for i, (a, b, lab) in enumerate(SLICES):
        top = a / 1240 * 100
        h = (b - a) / 1240 * 100
        pos = a / (1240 - (b - a)) * 100 if b - a < 1240 else 0
        sl.append(f'<div class="sl" style="top:{top:.3f}%;height:{h:.3f}%;background-position:0 {pos:.3f}%;--z:{i}"><span class="lb">{E(lab)}</span></div>')
    items = [
        (0, "<strong>Menus show their shortcuts</strong>, with the toolbar under them."),
        (1, "<strong>The quickconnect bar</strong>: protocol, host, username, password and port in one row."),
        (2, "<strong>The message log</strong>, with a time on every line."),
        (3, "<strong>Tabs</strong> for several servers at once (Ctrl+T, Ctrl+W, Ctrl+Tab; Cmd on a Mac)."),
        (4, "<strong>Local and remote panes</strong> with folder trees. <strong>Directory comparison</strong> by size or date, <strong>synchronized browsing</strong> and <strong>filename filters</strong>. Here <code>about.html</code> exists only on the server and is marked."),
        (5, "<strong>The queue</strong> with its Queued, Failed and Successful tabs, and speed limits for each direction."),
        (-1, "<strong>View/Edit:</strong> open a remote file in your editor and Wherry uploads it each time you save."),
        (-1, "<strong>When a file already exists:</strong> overwrite, overwrite if newer, overwrite if the size differs, resume, rename or skip, once or for the rest of the queue."),
        (-1, "<strong>Checks its work:</strong> each file is verified by SHA-256 when the server allows it, or by size when it doesn't. Broken connections resume where the protocol allows instead of starting over."),
        (-1, "<strong>Site Manager</strong> with folders. Passwords go to the macOS Keychain, the Windows Credential Manager or the Secret Service. On Linux without a keyring they go to a file locked with a master password, never into the site file."),
    ]
    lis = "".join(f'<li{f" data-sl={chr(34)}{n}{chr(34)}" if n >= 0 else ""}>{t}</li>' for n, t in items)
    return f"""<div class="split ex-wrap" data-ex><div class="ex-list"><ul class="ticks-list">{lis}</ul></div>
<div class="ex-stage"><div class="ex" style="--img:url({BASE}img/main-window.webp)" role="img" aria-label="Wherry connected to two servers in two tabs, with directory comparison on: about.html exists only on the server and is marked">{''.join(sl)}</div></div></div>"""


def proto_form(order=None, with_list=True):
    rows = f"""<div class="sm"><div class="sm-in"><div class="sm-tabs"><span>General</span><span>Advanced</span></div><div class="sm-grid">
<div class="fr"><span>Protocol:</span><span class="fld dd"><span class="v" data-f="proto">SFTP</span></span></div>
<div class="fr"><span>Host:</span><span class="port"><span class="fld">example.com</span><span class="fld"><span class="v" data-f="port">22</span></span></span></div>
<div class="fr off" data-only="s3"><span>Region:</span><span class="fld">us-east-1</span></div>
<div class="fr off" data-only="s3"><span>URL style:</span><span class="fld dd">Automatic</span></div>
<div class="fr off" data-only="s3"><span></span><span class="chkb"><i></i>Use plain HTTP (no TLS)</span></div>
<div class="fr off" data-only="ftp"><span>Transfer mode:</span><span class="radio"><span class="sel"><i></i>Passive</span><span><i></i>Active</span></span></div>
<div class="fr"><span>Logon type:</span><span class="fld dd"><span class="v" data-f="logon">Normal (password)</span></span></div>
<div class="fr"><span class="v" data-f="user">User:</span><span class="fld"></span></div>
<div class="fr"><span class="v" data-f="pass">Password:</span><span class="fld"></span></div>
</div></div></div>"""
    lst = ""
    if with_list:
        g = [
            ("sftp", "SFTP", "Passwords, keyboard-interactive, OpenSSH and PEM keys, and ssh-agent; host keys are checked against <code>known_hosts</code>."),
            ("ftp", "FTP and FTPS", "Explicit and implicit TLS, passive and active."),
            ("s3", "S3 and S3-compatible stores", "Endpoint, region, path or virtual-host style, with multipart uploads that resume."),
            ("dav", "WebDAV", "Over HTTP and HTTPS, Basic and Digest."),
        ]
        lst = '<ul class="plist">' + "".join(f'<li><button type="button" data-g="{k}" aria-pressed="false"><strong>{t}</strong>{d}</button></li>' for k, t, d in g) + "</ul>"
    o = f' data-order="{order}"' if order else ""
    data = E(json.dumps(PROTOS, separators=(",", ":")))
    if with_list:
        return f'<div class="proto" data-proto="{data}"{o}><div>{lst}</div>{rows}</div>'
    return f'<div data-proto="{data}"{o}>{rows}</div>'


def import_html():
    src = open(os.path.join(ROOT, "crates/wherry/tests/fixtures/filezilla/sitemanager-full.xml"), encoding="utf-8").read()
    raw = src.splitlines()
    names = {0: "FTP", 6: "FTP", 1: "SFTP", 3: "FTPS (implicit)", 4: "FTPS (explicit)", 7: "S3", 9: "WebDAV (HTTPS)", 19: "WebDAV"}
    keep = re.compile(r"^\s*(<Folder|</Folder>|<Server>|</Server>|<Host>|<Protocol>|<Name>)")
    lines, stack, tree, cur, depth_end = [], [], [], None, False
    for ln in raw:
        if "Cloud services" in ln:
            break
        if not keep.match(ln):
            continue
        s = ln.replace("\t", "  ")
        idx = len(lines)
        m = re.match(r"\s*<Folder[^>]*>(.*)", ln)
        if m:
            node = {"t": "f", "name": m.group(1).strip(), "kids": [], "at": idx}
            (stack[-1]["kids"] if stack else tree).append(node)
            stack.append(node)
        elif ln.strip() == "</Folder>":
            stack.pop()
        elif ln.strip() == "<Server>":
            cur = {"t": "s", "proto": "", "name": ""}
        elif "<Protocol>" in ln:
            cur["proto"] = names.get(int(re.search(r">(\d+)<", ln).group(1)), "")
        elif "<Name>" in ln:
            cur["name"] = re.search(r"<Name>(.*)</Name>", ln).group(1)
            cur["at"] = idx
            (stack[-1]["kids"] if stack else tree).append(cur)
        lines.append(s)
    for _ in stack:
        lines.append("  " * (len(stack)) + "</Folder>")
        stack.pop()

    def hl(s):
        s = re.sub(r"(&lt;/?[A-Za-z0-9]+)", r'<i class="tg">\1</i>', E(s, quote=False))
        return s.replace("&gt;", '<i class="tg">&gt;</i>')

    xml = "".join(f"<span>{hl(l)}</span>" for l in lines)

    def tr(nodes):
        out = "<ul>"
        for n in nodes:
            if n["t"] == "f":
                out += f'<li data-at="{n["at"]}"><span class="nm fo">{E(n["name"])}</span>{tr(n["kids"])}</li>'
            else:
                out += f'<li data-at="{n["at"]}"><span class="nm si">{E(n["name"])}<em>{E(n["proto"])}</em></span></li>'
        return out + "</ul>"

    return f"""<div class="imp" data-imp><div><pre class="xml" aria-label="Lines from FileZilla's sitemanager.xml">{xml}</pre>
<p class="fine">The file is <a href="{REPO}/blob/main/crates/wherry/tests/fixtures/filezilla/sitemanager-full.xml">sitemanager-full.xml</a> from Wherry's import tests; only the lines the tree needs are shown.</p></div>
<div class="tree"><h3>Site Manager</h3>{tr(tree)}</div></div>"""


def os_cards(level="h3", compact=False):
    t = level
    return f"""<div class="dl">
<div class="os rv" data-os="linux"><{t} id="linux">Linux</{t}><div class="sz">x86_64: one 15.2 MB binary, or a .deb</div>
<div class="cmd"><code>{E(CMD_LINUX)}</code><button class="copy" type="button" data-copy>Copy</button></div>
<div class="links"><a href="{DL}wherry-linux-x86_64.tar.gz">Linux tarball</a><a href="{DL}wherry-linux-x86_64.deb">.deb package</a></div>
{'' if compact else '<p class="fine"><code>./wherry-linux-x86_64/install.sh</code> adds a menu entry.</p>'}</div>
<div class="os rv" data-os="macos"><{t} id="macos">macOS</{t}><div class="sz">Apple silicon or Intel: a 5.1 MB zip</div>
<div class="links"><a href="{DL}Wherry-macos-arm64.zip">Wherry for Apple silicon</a><a href="{DL}Wherry-macos-x86_64.zip">Wherry for Intel Macs</a></div>
<p class="fine">Unzip, move <code>Wherry.app</code> to Applications, then clear the download flag once, because the app is not notarized:</p>
<div class="cmd"><code>{E(CMD_XATTR)}</code><button class="copy" type="button" data-copy>Copy</button></div></div>
<div class="os rv" data-os="windows"><{t} id="windows">Windows</{t}><div class="sz">x64: one 11.4 MB .exe in a zip</div>
<div class="links"><a href="{DL}wherry-windows-x86_64.zip">wherry-windows-x86_64.zip</a></div>
<p class="fine">Unzip and run <code>wherry.exe</code>. The build is unsigned, so SmartScreen will warn.</p></div>
</div>"""


def cta(alt=True):
    a = f'<span class="alt">Free for Linux, macOS and Windows. <a href="{BASE}download/">All downloads</a></span>' if alt else ""
    return f'<div class="cta"><a class="btn btn-main" href="{BASE}download/" data-os-btn>Download Wherry</a>{a}</div>'


def start_race(a, b, title, note):
    mx = max(a, b)
    def lane(k, name, v):
        return (
            f'<div class="lane lane-{k} done" style="--p:{v / mx:.4f}"><div class="lane-top"><strong>{E(name)}</strong></div>'
            f'<div class="track"><div class="fill"></div><div class="flow"></div><div class="head"></div></div>'
            f'<div class="clock">{v:,} ms</div></div>'
        )
    return (
        f'<div class="sr race" data-sr data-a="{a}" data-b="{b}"><div class="sr-top"><span>{E(title)}</span><output>{mx:,} ms</output></div>'
        + lane("w", "Wherry", a) + lane("f", "FileZilla", b)
        + f'<div class="race-note"><p>{note}</p><button class="again" type="button" data-again>Start both again</button></div></div>'
    )


HOME_FAQ = [
    ("Is Wherry a free FileZilla alternative?", "Yes. Wherry is free and open source (MIT or Apache-2.0) and has FileZilla's layout: local and remote panes, quickconnect, message log and transfer queue. It includes S3 and WebDAV, which FileZilla sells as FileZilla Pro, and runs on Linux, macOS and Windows."),
    ("Can Wherry import my FileZilla sites?", "Yes. On first start Wherry looks for FileZilla's <code>sitemanager.xml</code> and offers to bring your sites over, with their folders. Passwords then go to your system keychain, not into the site file."),
    ("Is Wherry faster than FileZilla?", "In our runs on one Linux machine, yes for many files and for downloads: a 600-file website uploaded in 154 s against 591 s and downloaded in 95 s against 676 s. A single large upload over a 100 ms link was equal, 20 MB/s each."),
    ("Does Wherry check that files arrived intact?", "Yes. Each file is checked with SHA-256 when the server allows it, or by size when it does not, and broken transfers resume where the protocol allows instead of starting over."),
    ("Which servers has Wherry been tested with?", "OpenSSH for SFTP, vsftpd and pyftpdlib for FTP and FTPS, MinIO and rclone for S3, and wsgidav for WebDAV. Other servers have their quirks, so if one misbehaves, please open an issue on GitHub with the server's name and the message log."),
]

SOFTWARE_LD = {
    "@context": "https://schema.org",
    "@type": "SoftwareApplication",
    "name": "Wherry",
    "description": "A free, native file transfer client for SFTP, FTP, FTPS, S3 and WebDAV with FileZilla's two-pane layout, for Linux, macOS and Windows.",
    "applicationCategory": "UtilitiesApplication",
    "applicationSubCategory": "File transfer client",
    "operatingSystem": "Linux, macOS, Windows",
    "softwareVersion": "0.1.0",
    "fileSize": "15.2 MB",
    "downloadUrl": "https://github.com/mikamika06/wherry/releases/latest",
    "installUrl": SITE + "download/",
    "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
    "isAccessibleForFree": True,
    "license": "https://github.com/mikamika06/wherry/blob/main/LICENSE-MIT",
    "url": SITE,
    "sameAs": ["https://github.com/mikamika06/wherry"],
    "image": SITE + "og.png",
    "screenshot": [SITE + "img/main-window.png", SITE + "img/race.gif"],
    "featureList": "SFTP, FTP, FTPS, S3 and S3-compatible storage, WebDAV, tabs, transfer queue, resume, SHA-256 checks, directory comparison, synchronized browsing, FileZilla site import",
    "author": {"@type": "Person", "name": "mikamika06", "url": "https://github.com/mikamika06"},
}


def home():
    p = {
        "path": "",
        "title": "Wherry: a free FileZilla alternative with S3 and WebDAV",
        "desc": "Wherry is a free FileZilla-style client for SFTP, FTP, S3 and WebDAV on Linux, Mac and Windows. It uploaded a 600-file site 3.8x faster than FileZilla.",
        "og_title": "Wherry: a free FileZilla alternative with S3 and WebDAV",
        "og_desc": "SFTP, FTP, S3 and WebDAV in FileZilla's two-pane layout. Uploaded a 600-file site 3.8 times faster than FileZilla. Linux, Mac, Windows.",
        "ld": [SOFTWARE_LD, faq_ld(HOME_FAQ)],
    }
    body = f"""<section class="hero" data-tilt="5"><div class="wrap">
<div class="hero-copy"><h1>A FileZilla alternative with S3 and WebDAV, free</h1></div>
<div class="hero-text"><p class="lede">Wherry is a free file transfer client with FileZilla's two-pane window for SFTP, FTP, FTPS, S3 and WebDAV, on Linux, macOS and Windows. Over SFTP it uploaded a 600-file website in 154 s where FileZilla 3.66.5 took 591 s. S3 and WebDAV are included, with no paid tier, in one 15 MB file.</p>
{cta()}</div>
{scene_html()}
{lanes_html()}
</div></section>

<section class="blk" id="measured" aria-labelledby="h-measured"><div class="wrap">
<div class="blk-head rv"><h2 id="h-measured">Measured against FileZilla</h2><p>Same machine, same OpenSSH server, default settings in both apps. Every run, the method and where FileZilla wins are on <a href="{BASE}vs-filezilla/">Wherry vs FileZilla</a>.</p></div>
{readme_table()}
</div></section>

<section class="blk" id="window" aria-labelledby="h-window"><div class="wrap">
<div class="blk-head rv"><h2 id="h-window">What a FileZilla user will find</h2><p>The same window, taken apart: this is a real screenshot of Wherry connected to two servers, with directory comparison on. Point at a line to find its part.</p></div>
{explode_html()}
</div></section>

<section class="blk" id="protocols" aria-labelledby="h-protocols"><div class="wrap">
<div class="blk-head rv"><h2 id="h-protocols">Protocols</h2><p>Four protocols in one Site Manager. The form on the right changes the way Wherry's does: S3 asks for a region and URL style, FTP for the transfer mode. More on buckets and shares: <a href="{BASE}s3-client/">the S3 and WebDAV client</a>.</p></div>
{proto_form()}
</div></section>

<section class="blk" id="import" aria-labelledby="h-import"><div class="wrap">
<div class="blk-head rv"><h2 id="h-import">Bring your FileZilla sites</h2><p>Already use FileZilla? On first start Wherry finds its <code>sitemanager.xml</code> and offers to bring your sites over, folders included. Passwords then go to your system keychain, not into the site file.</p></div>
{import_html()}
</div></section>

<section class="blk" id="not-yet" aria-labelledby="h-notyet"><div class="wrap">
<div class="blk-head rv"><h2 id="h-notyet">Not yet</h2><p>What Wherry 0.1.0 does not do, so you know before you download.</p></div>
<ul class="notyet rv">
<li>PuTTY <code>.ppk</code> keys (convert them with <code>puttygen key.ppk -O private-openssh</code>).</li>
<li>Bookmarks, remote search, proxies, FXP and translations.</li>
<li>Dragging files out of the window into Finder or Explorer (dragging in works).</li>
<li>Signed builds: the macOS app is signed ad hoc and the Windows build is unsigned, so SmartScreen will warn.</li>
<li>Tested against OpenSSH, vsftpd, pyftpdlib, MinIO, rclone and wsgidav. Other servers have their quirks; please <a href="{REPO}/issues">open an issue</a> when one misbehaves.</li>
</ul></div></section>

<section class="blk" id="questions" aria-labelledby="h-questions"><div class="wrap">
<div class="blk-head rv"><h2 id="h-questions">Questions</h2><p>Coming from WinSCP? Read <a href="{BASE}winscp-for-mac-and-linux/">WinSCP for Mac and Linux</a>. On a Mac: <a href="{BASE}sftp-client-mac/">the free SFTP client for Mac</a>. On Linux: <a href="{BASE}sftp-client-linux/">the SFTP client for Linux</a>.</p></div>
{faq_html(HOME_FAQ)}
</div></section>

<section class="band" id="download" aria-labelledby="h-download"><div class="wrap">
<div class="blk-head rv"><h2 id="h-download">Download Wherry 0.1.0</h2><div><p>One file per system, from <a href="{REL}">GitHub releases</a>, with SHA-256 sums in the notes. From source, with Rust 1.95 or newer:</p><div class="cmd"><code>{E(CMD_CARGO)}</code><button class="copy" type="button" data-copy>Copy</button></div></div></div>
{os_cards(compact=True)}
</div></section>"""
    return p, page(p, body, race_data())


def sub(path, title, desc, og_title, og_desc, h1, crumb, lede, visual, sections, faq=None, extra=""):
    lds = [crumbs_ld(crumb, path)]
    if faq:
        lds.append(faq_ld(faq))
    p = {"path": path, "title": title, "desc": desc, "og_title": og_title, "og_desc": og_desc, "ld": lds}
    body = f"""<section class="page-hero"{' data-tilt="4"' if 'tilt-in' in visual else ''}><div class="wrap"><div>
<nav class="crumbs" aria-label="Breadcrumb"><a href="{BASE}">Wherry</a> / <span aria-current="page">{E(crumb)}</span></nav>
<h1>{E(h1)}</h1><p class="lede">{lede}</p>{cta()}</div>
<div>{visual}</div></div></section>"""
    for sid, h2, inner in sections:
        body += f'<section class="blk prose" id="{sid}" aria-labelledby="h-{sid}"><div class="wrap"><div class="rv"><h2 id="h-{sid}">{E(h2)}</h2>{inner}</div></div></section>'
    if faq:
        body += f'<section class="blk" id="questions" aria-labelledby="h-questions"><div class="wrap"><h2 id="h-questions" class="rv" style="margin-bottom:30px">Questions</h2>{faq_html(faq)}</div></section>'
    return p, page(p, body, extra)


def tilt_img(alt):
    return f"""<div class="tilt"><div class="tilt-in"><picture><source media="(max-width: 700px)" srcset="{BASE}img/main-window-1200.webp"><img src="{BASE}img/main-window.webp" width="2000" height="1240" alt="{E(alt)}" fetchpriority="high"></picture></div></div>"""


def table(head_cells, rows, cls="mtable"):
    h = "".join(f'<th scope="col">{c}</th>' for c in head_cells)
    b = "".join("<tr>" + "".join(f'<td{" class=" + chr(34) + ("w" if i == 1 else "z") + chr(34) if i in (1, 2) else ""}>{c}</td>' for i, c in enumerate(r)) + "</tr>" for r in rows)
    return f'<table class="{cls}"><thead><tr>{h}</tr></thead><tbody>{b}</tbody></table>'


def vs_page():
    faq = [
        ("FileZilla or WinSCP?", "WinSCP runs only on Windows; FileZilla runs on Windows, macOS and Linux. WinSCP includes S3 and WebDAV for free, while FileZilla puts them in the paid Pro edition. On Mac or Linux, Wherry gives you a two-pane client with SFTP, FTP, S3 and WebDAV for free."),
        ("Is Cyberduck better than FileZilla?", "They differ in layout: Cyberduck is a single-pane browser with S3 and WebDAV free, FileZilla is two-pane with S3 and WebDAV only in Pro. Cyberduck's Linux version is a command line tool. Wherry keeps the two panes and adds S3 and WebDAV on all three systems."),
        ("Is FileZilla safe?", "FileZilla is open-source software used for decades. Download it only from filezilla-project.org: security firms have reported fake FileZilla sites serving malware, for example Malwarebytes in March 2026. Wherry is a separate project; its downloads come only from its GitHub releases page."),
        ("Why is FileZilla slow with many small files?", "With many small files, the time goes into round trips per file and per folder, not bandwidth. FileZilla runs 2 transfers at a time by default; Wherry runs 4 and lists up to 32 folders at once while it transfers."),
    ]
    transfers = table(
        ["SFTP, default settings in both apps", "Wherry", "FileZilla 3.66.5", "Runs"],
        [
            ["Upload a website: 600 files in 613 folders (105.0 MB), 100 ms round trip" + bars(153.7, 590.6, 590.6), "<strong>153.7 s</strong>", "590.6 s", "3 and 2"],
            ["Download a website: 600 files in 613 folders (90.6 MB), 100 ms round trip" + bars(94.7, 676.5, 676.5), "<strong>94.7 s</strong>", "676.5 s", "3 and 2"],
            ["The same upload and download, Wherry set to 2 transfers at a time", "307.7 s and 204.2 s", "", "1 each"],
            ["Download one 268 MB file, 100 ms round trip" + bars(76.2, 38.3, 76.2), "<strong>76.2 MB/s</strong>", "38.3 MB/s", "5 and 5"],
            ["Upload one 268 MB file, 100 ms round trip" + bars(19.8, 19.9, 19.9), "19.8 MB/s", "19.9 MB/s", "5 and 5"],
            ["Download one 1,074 MB file over loopback" + bars(686, 503, 686), "<strong>686 MB/s</strong>", "503 MB/s", "5 and 5"],
            ["Upload one 1,074 MB file over loopback" + bars(705, 355, 705), "<strong>705 MB/s</strong>", "355 MB/s", "5 and 5"],
        ],
        "mtable rv",
    )
    how = """<ul>
<li>Server: OpenSSH sshd 9.6p1 on 127.0.0.1, key login through ssh-agent for both clients, files of random bytes, both sides in RAM, so the disk does not limit either app.</li>
<li>The 100 ms round trip comes from a TCP proxy in front of sshd that holds every chunk for 50 ms in each direction. It does not cap bandwidth.</li>
<li>Each app starts with a fresh config folder and its default settings. Wherry runs up to 4 transfers at once and checks each file with SHA-256 after it arrives; FileZilla runs up to 2 at once and does not check. One file uses one connection in both apps.</li>
<li>Each app is driven through its own window by xdotool. The time runs from the first byte on disk to the last byte of the last file. The apps take turns, and the order flips each run.</li>
<li>Both apps stop at about 20 MB/s on the 100 ms upload: OpenSSH's SSH channel window of 2 MiB allows 21 MB/s at a 100 ms round trip.</li>
<li>The website trees are 600 files of 2 KB to 2.9 MB (median 26 KB) in 613 folders. Wherry lists up to 32 folders at once on one connection and starts transferring while it lists.</li>
<li>The machine: a shared AMD EPYC 7B13 Linux machine, Ubuntu 24.04.5 in a container, with a load average of 4 to 24 from other jobs. FileZilla 3.66.5 came from Ubuntu's own package.</li>
<li>The race at the top is one recorded run, the README's GIF: its timers run from the double-click to the frame where the file's row leaves the queue, so Wherry's 5.5 s include its SHA-256 check and FileZilla's 9.0 s include the second connection it opens for the transfer. First byte to last byte in that run: Wherry 76.1 MB/s, FileZilla 38.1 MB/s.</li>
</ul>"""
    size = table(
        ["", "Wherry", "FileZilla"],
        [
            ["Linux: what you install", "one 15,205,616-byte binary", "8 packages, 37,790 KiB (38.7 MB) installed by dpkg, on top of GTK 3"],
            ["macOS: what you install", "one 10,420,592-byte binary in a 5,075,554-byte zip", "a 42,838,005-byte .app (13,804,907-byte download)"],
            ["Windows", "one 11,398,144-byte .exe", "not measured"],
            ["Linux: window on screen, first start / median of 5 more" + bars(278, 465, 465), "278 / 248 ms", "465 / 340 ms"],
            ["macOS: window on screen, first start / median of the next 11" + bars(506, 1685, 1685), "506 / 645 ms", "1,685 / 1,127 ms"],
            ["Linux: memory 8 s after start (PSS, median of 6)", "94,037 KiB", "<strong>87,218 KiB</strong>, less than Wherry"],
            ["macOS: memory 8 s after start (footprint, median of 12)", "125 MB", "136 MB"],
        ],
        "mtable rv",
    )
    sections = [
        ("transfers", "Transfers", transfers + f'<p class="fine">Medians, Linux, 23.12.2026. A FileZilla website run takes about ten minutes, so it ran twice per direction; its two runs differ by less than 0.4 %. Every run is listed in <a href="{DESIGN5}">DESIGN.md</a>.</p><h3>How</h3>' + how),
        ("size", "Size, start time and memory", size + '<p class="fine">Start time and memory are from 22.12.2026; FileZilla on macOS is the official 3.72.1 build for Apple silicon. Idle memory is about the same as FileZilla\'s, not better, and on Linux FileZilla uses less. During start-up Wherry\'s footprint on macOS peaks at 297 to 339 MB (FileZilla 140 to 143 MB) before it settles.</p>'),
        ("filezilla-better", "What FileZilla does better", "<ul><li>PuTTY <code>.ppk</code> keys, bookmarks, remote search, proxies, FXP and translations, none of which Wherry has yet.</li><li>Dragging files out of the window into Finder or Explorer.</li><li>Signed builds, and packages in every major Linux distribution.</li><li>Decades of compatibility with odd servers.</li><li>FileZilla Pro's extra cloud services.</li><li>Lower memory on Linux in our run: 87,218 KiB against 94,037 KiB.</li></ul>"),
        ("wherry-adds", "What Wherry adds", f"<ul><li>S3 and WebDAV, free, in the same two-pane window (<a href=\"{BASE}s3-client/\">the S3 and WebDAV client</a>).</li><li>A SHA-256 check of every file when the server allows it, or a size check when it doesn't.</li><li>Tabs for several servers at once.</li><li>4 transfers at a time by default, and folder listings batched up to 32 at once while it transfers.</li><li>One file to install: 15.2 MB on Linux, a 5.1 MB zip on a Mac.</li></ul>"),
        ("moving", "Moving from FileZilla", f"<p>On first start Wherry finds FileZilla's <code>sitemanager.xml</code> and offers to bring your sites over, folders included. Passwords go to the macOS Keychain, the Windows Credential Manager or the Secret Service, or on Linux without a keyring to a file locked with a master password, never into the site file. The window has the same parts in the same places: panes, quickconnect, message log and queue, and the menus show their shortcuts. Coming from WinSCP instead? Read <a href=\"{BASE}winscp-for-mac-and-linux/\">WinSCP for Mac and Linux</a>.</p>"),
    ]
    visual = lanes_html()
    return sub(
        "vs-filezilla/",
        "Wherry vs FileZilla: measured on the same SFTP server",
        "Same machine, same SFTP server, default settings: Wherry uploaded a 600-file site in 154 s, FileZilla in 591 s. All numbers, and where FileZilla wins.",
        "Wherry vs FileZilla, measured",
        "Same server, default settings: 154 s against 591 s for a 600-file upload, 95 s against 676 s for the download. And what FileZilla does better.",
        "Wherry vs FileZilla",
        "Wherry vs FileZilla",
        "We ran Wherry and FileZilla 3.66.5 on one Linux machine against the same OpenSSH server with default settings. Wherry uploaded a 600-file website in 154 s against 591 s and downloaded one in 95 s against 676 s. A single large upload was equal, and FileZilla used a little less memory on Linux.",
        visual,
        sections,
        faq,
        race_data(),
    )


def winscp_page():
    faq = [
        ("Is there WinSCP for Mac?", "No. WinSCP is a Windows program, and its author has not released a macOS version. On a Mac, Wherry gives you a similar two-pane SFTP and FTP client, free, with S3 and WebDAV, as a 5.1 MB download for Apple silicon or Intel."),
        ("Is there WinSCP for Linux?", "Not a native one. Some distributions package WinSCP to run under Wine. A native option is Wherry: one 15.2 MB binary with two panes, SFTP with OpenSSH keys and ssh-agent, FTP, S3 and WebDAV."),
        ("Can I use my PuTTY .ppk key?", f"Not directly yet. Convert it once with <code>{E(CMD_PPK)}</code> and point Wherry at the new file; OpenSSH and PEM keys work. Or load the key into ssh-agent, which Wherry uses for SFTP logins, so the key never has to be converted on disk."),
    ]
    sections = [
        ("carries-over", "What carries over from WinSCP", "<ul><li><strong>Two panes:</strong> local on the left, remote on the right, each with a folder tree.</li><li><strong>Keys and agent:</strong> SFTP with passwords, keyboard-interactive, OpenSSH and PEM keys, and ssh-agent; host keys are checked against <code>known_hosts</code>.</li><li><strong>A transfer queue</strong> with Queued, Failed and Successful tabs, 4 transfers at a time, and resume where the protocol allows.</li><li><strong>Directory comparison</strong> by size or date, and <strong>synchronized browsing</strong>.</li><li><strong>Edit and upload on save:</strong> open a remote file in your editor and Wherry uploads it each time you save.</li></ul>"),
        ("different", "What is different", f"<ul><li>No PuTTY <code>.ppk</code> keys yet: convert them with <code>puttygen key.ppk -O private-openssh</code>.</li><li>No bookmarks, remote search, proxies or FXP.</li><li>Dragging files out of the window into Finder or a file manager does not work yet; dragging in works.</li><li>Builds are not signed: the macOS app is signed ad hoc and the Windows build is unsigned.</li><li>S3 and WebDAV are in the same window, free (<a href=\"{BASE}s3-client/\">more on S3 and WebDAV</a>).</li></ul>"),
        ("install-mac", "Install on Mac", f'<p>Download <a href="{DL}Wherry-macos-arm64.zip">Wherry for Apple silicon</a> or <a href="{DL}Wherry-macos-x86_64.zip">for Intel</a>, unzip it and move <code>Wherry.app</code> to Applications. The app is not notarized, so clear the download flag once:</p><div class="cmd"><code>{E(CMD_XATTR)}</code><button class="copy" type="button" data-copy>Copy</button></div><p>More on the Mac version: <a href="{BASE}sftp-client-mac/">a free SFTP and FTP client for Mac</a>.</p>'),
        ("install-linux", "Install on Linux", f'<p>One command downloads, unpacks and starts Wherry on x86_64:</p><div class="cmd"><code>{E(CMD_LINUX)}</code><button class="copy" type="button" data-copy>Copy</button></div><p>Or install the <a href="{DL}wherry-linux-x86_64.deb">.deb package</a>. <code>./wherry-linux-x86_64/install.sh</code> adds a menu entry. More on the Linux version: <a href="{BASE}sftp-client-linux/">an SFTP and FTP client for Linux</a>; every download is on <a href="{BASE}download/">the download page</a>.</p>'),
    ]
    return sub(
        "winscp-for-mac-and-linux/",
        "WinSCP for Mac and Linux? A two-pane SFTP client: Wherry",
        "WinSCP runs only on Windows. Wherry is a free two-pane SFTP, FTP, S3 and WebDAV client for Mac and Linux, with a transfer queue and directory comparison.",
        "WinSCP for Mac and Linux",
        "WinSCP is Windows-only. Wherry is a free two-pane SFTP, FTP, S3 and WebDAV client for Mac and Linux.",
        "WinSCP for Mac and Linux",
        "WinSCP for Mac and Linux",
        "WinSCP is made for Windows only; on Mac and Linux it runs at best through Wine. If you want the same two-pane way of working, Wherry is a free native client for macOS and Linux with local and remote panes, SFTP with keys and ssh-agent, FTP and FTPS, S3 and WebDAV, a transfer queue and directory comparison.",
        tilt_img("Wherry connected to two servers in two tabs, with directory comparison on: about.html exists only on the server and is marked"),
        sections,
        faq,
    )


def mac_page():
    faq = [
        ("What is a good free SFTP client for Mac?", "Wherry is free and open source, has FileZilla's two-pane layout, and adds S3 and WebDAV. It checks every file with SHA-256 where the server allows, resumes broken transfers, and stores passwords in the macOS Keychain. The download is 5.1 MB."),
        ("What is a good alternative to FileZilla for Mac?", "If you like FileZilla's layout, Wherry keeps it on macOS as a native app of 10.4 MB, against FileZilla's 42.8 MB app, and includes S3 and WebDAV for free. It can import your FileZilla sites on first start."),
        ("Why does macOS block Wherry the first time?", f"The app is signed ad hoc but not notarized by Apple yet, so macOS quarantines it after a browser download. Move it to Applications, run <code>{E(CMD_XATTR)}</code> once in Terminal, then open it normally from then on."),
    ]
    measured = table(
        ["Measured on an Apple silicon MacBook", "Wherry", "FileZilla 3.72.1"],
        [
            ["Download" + bars(5.1, 13.8, 13.8), "5.1 MB zip", "13.8 MB"],
            ["Installed" + bars(10.4, 42.8, 42.8), "one 10.4 MB binary", "a 42.8 MB .app"],
            ["Window on screen, first start" + bars(506, 1685, 1685), "506 ms", "1,685 ms"],
            ["Window on screen, median of the next 11 starts" + bars(645, 1127, 1127), "645 ms", "1,127 ms"],
            ["Memory 8 s after start (footprint, median of 12)" + bars(125, 136, 136), "125 MB", "136 MB"],
        ],
        "mtable rv",
    )
    sections = [
        ("download-mac", "Download for Apple silicon or Intel", f'<p><a href="{DL}Wherry-macos-arm64.zip">Wherry for Apple silicon</a> or <a href="{DL}Wherry-macos-x86_64.zip">Wherry for Intel Macs</a>. Unzip, move <code>Wherry.app</code> to Applications, then clear the download flag once:</p><div class="cmd"><code>{E(CMD_XATTR)}</code><button class="copy" type="button" data-copy>Copy</button></div><p>The app is signed ad hoc but not notarized by Apple yet, so macOS quarantines it after a browser download; the command lifts that flag for this one app.</p>'),
        ("what-you-get", "What you get", f'<ul><li>FileZilla\'s two-pane window: local and remote panes with folder trees, the quickconnect bar, the message log and the queue.</li><li>Tabs for several servers at once (Cmd+T, Cmd+W).</li><li>SFTP with keys and ssh-agent, FTP and FTPS, S3 and S3-compatible stores, WebDAV over HTTP and HTTPS.</li><li>Passwords in the macOS Keychain, never in the site file.</li><li>View/Edit with upload on save, directory comparison, synchronized browsing, filename filters, speed limits.</li><li>A SHA-256 or size check of every file, and resume where the protocol allows.</li></ul><p>Coming from Windows? Read <a href="{BASE}winscp-for-mac-and-linux/">WinSCP for Mac and Linux</a>. For buckets: <a href="{BASE}s3-client/">the S3 and WebDAV client</a>.</p>'),
        ("measured-mac", "Measured on a Mac", measured + '<p class="fine">22.12 and 23.12.2026. Start time: a launcher polled the window list every 2 to 3 ms until a window of the program was on screen; each app got a fresh settings folder, and the apps were alternated. The Mac\'s load average was 17 to 45 during those runs, which is why the macOS times are higher than Linux\'s. During start-up Wherry\'s footprint peaks at 297 to 339 MB (FileZilla 140 to 143 MB) before it settles.</p>'),
        ("import-mac", "Bring your FileZilla sites", "<p>On first start Wherry finds FileZilla's <code>sitemanager.xml</code> and offers to bring your sites over, folders included. Passwords then go to the macOS Keychain, not into the site file.</p>"),
    ]
    visual = start_race(506, 1685, "Window on screen, first start on a Mac", "Real time: each app's first start with a fresh settings folder, one start each, measured on 22.12.2026. The medians of the next 11 starts were 645 and 1,127 ms.")
    return sub(
        "sftp-client-mac/",
        "Free SFTP and FTP client for Mac: Wherry",
        "A free, native SFTP, FTP, S3 and WebDAV client for macOS with FileZilla's two-pane layout: a 5.1 MB download for Apple silicon or Intel, Keychain logins.",
        "A free SFTP and FTP client for Mac",
        "Native, 5.1 MB, FileZilla's layout, Keychain passwords, S3 and WebDAV included.",
        "A free SFTP and FTP client for Mac",
        "SFTP and FTP client for Mac",
        "Wherry is a free SFTP and FTP client for macOS, with S3 and WebDAV in the same window. It has FileZilla's two-pane layout, tabs for several servers and a transfer queue, keeps passwords in the macOS Keychain, and downloads as a 5.1 MB zip for Apple silicon or Intel. Its window appeared in 506 ms on first start, against 1,685 ms for FileZilla.",
        visual,
        sections,
        faq,
    )


def linux_page():
    faq = [
        ("Is there a graphical SFTP client for Linux?", "Yes. FileZilla is the best known; Wherry is a newer free option with the same two-pane layout that also handles S3 and WebDAV. Wherry installs as one 15.2 MB file, while FileZilla on Ubuntu installs 8 packages on top of GTK 3."),
        ("Does Cyberduck run on Linux?", "Only as a command line tool, duck. The graphical Cyberduck app is for macOS and Windows. For a graphical client on Linux with S3 and WebDAV, Wherry is free and runs as one binary."),
        ("Where does Wherry store passwords on Linux?", "In the Secret Service keyring, the one GNOME Keyring and KDE Wallet provide. On a system without a keyring, Wherry keeps them in a file locked with a master password. Passwords never go into the site file itself, so you can copy or share site lists safely."),
    ]
    sections = [
        ("install", "Install", f'<p>One command downloads, unpacks and starts Wherry on x86_64:</p><div class="cmd"><code>{E(CMD_LINUX)}</code><button class="copy" type="button" data-copy>Copy</button></div><p>Or install the <a href="{DL}wherry-linux-x86_64.deb">.deb package</a>. <code>./wherry-linux-x86_64/install.sh</code> adds a menu entry. The binary links only system OpenGL, X11 or Wayland: no GTK, Qt or webview runtime.</p>'),
        ("measured-linux", "Measured on Linux", readme_table()),
        ("keys", "Keys and passwords", "<ul><li>SFTP logins with passwords, keyboard-interactive, OpenSSH and PEM keys, and ssh-agent.</li><li>Host keys are checked against <code>~/.ssh/known_hosts</code> and Wherry's own <code>known_hosts</code> file; a new or changed key asks first.</li><li>Passwords go to the Secret Service. Without a keyring they go to a file locked with a master password, never into the site file.</li></ul>"),
        ("s3-webdav", "S3 and WebDAV from the same window", f'<p>The Site Manager that holds your SFTP and FTP sites also holds S3 buckets (endpoint, region, path or virtual-host style; multipart uploads that resume) and WebDAV shares over HTTP and HTTPS. Details: <a href="{BASE}s3-client/">a free S3 and WebDAV client</a>. Coming from Windows? <a href="{BASE}winscp-for-mac-and-linux/">WinSCP for Mac and Linux</a>. Every download is on <a href="{BASE}download/">the download page</a>.</p>'),
    ]
    visual = start_race(278, 465, "Window on screen, first start on Linux", "Real time: each app's first start with a fresh config folder, one start each, measured on 22.12.2026. The medians of 5 more starts were 248 and 340 ms.")
    return sub(
        "sftp-client-linux/",
        "SFTP and FTP client for Linux with S3 and WebDAV: Wherry",
        "A free graphical SFTP, FTP, S3 and WebDAV client for Linux: one 15.2 MB file, no GTK packages, FileZilla's layout and SHA-256 checks on every file.",
        "An SFTP and FTP client for Linux",
        "One 15.2 MB file, no GTK packages, S3 and WebDAV included, SHA-256 checks on every file.",
        "An SFTP and FTP client for Linux, with S3 and WebDAV",
        "SFTP and FTP client for Linux",
        "Wherry is a free graphical SFTP and FTP client for Linux that also speaks S3 and WebDAV. It is one 15.2 MB file that runs without installing GTK or other packages, has FileZilla's two-pane window, and on our test machine downloaded a 600-file website over SFTP in 95 s where FileZilla took 676 s.",
        visual,
        sections,
        faq,
    )


def s3_page():
    faq = [
        ("Does FileZilla support S3?", "Only FileZilla Pro, the paid edition, supports S3 and WebDAV. The free FileZilla client handles FTP, FTPS and SFTP. Wherry includes S3 and WebDAV for free in the same two-pane layout."),
        ("Is there S3 Browser for Mac or Linux?", "S3 Browser is a Windows program. On Mac and Linux, Wherry gives you a free graphical S3 client with folder panes, a transfer queue and resumable multipart uploads, and it also handles SFTP, FTP and WebDAV."),
        ("Which S3-compatible services work?", "Any store that speaks the S3 API with an endpoint, a region and path or virtual-host addressing. Wherry's tests run against MinIO and rclone; other providers are expected to work, and an issue on GitHub helps if one does not."),
    ]
    sections = [
        ("connect", "Connect to S3", "<p>In the Site Manager, choose <strong>S3</strong> as the protocol and fill in:</p><ul><li><strong>Host</strong>: the S3 endpoint, port 443 by default.</li><li><strong>Region</strong>, for example <code>us-east-1</code>.</li><li><strong>URL style</strong>: Automatic, Path style or Virtual-hosted style.</li><li><strong>Access key ID</strong> and <strong>Secret access key</strong>. The secret goes to your system keychain, never into the site file.</li><li><strong>Use plain HTTP (no TLS)</strong> for a store that has no TLS.</li></ul><p>Buckets then open in the right-hand pane like folders on a server, and uploads go through the same queue as SFTP and FTP, with multipart uploads that resume.</p>"),
        ("compatible", "S3-compatible stores", f'<p>Wherry speaks the S3 API with hand-written SigV4 signing, so any store with an endpoint, a region and path or virtual-host addressing should work. Its tests run against MinIO and rclone. If your provider misbehaves, please <a href="{REPO}/issues">open an issue</a> with its name and the message log.</p>'),
        ("webdav", "WebDAV", "<p>Choose <strong>WebDAV</strong> (port 80) or <strong>WebDAV (HTTPS)</strong> (port 443) as the protocol. Wherry logs in with Basic or Digest authentication, and its tests run against wsgidav. Shares open in the same two panes, with the same queue, conflict handling and checks.</p>"),
        ("why-not", "Why not FileZilla for S3", f'<p>FileZilla sells S3 and WebDAV as FileZilla Pro; the free FileZilla client handles FTP, FTPS and SFTP. Wherry includes both in the free app on Linux, macOS and Windows. The measured comparison is on <a href="{BASE}vs-filezilla/">Wherry vs FileZilla</a>.</p>'),
    ]
    visual = proto_form(order="4,5,6", with_list=False) + '<p class="fine" style="margin-top:18px">The General tab of Wherry\'s Site Manager, rebuilt from its source: S3 asks for a region and a URL style, WebDAV only for the host and port.</p>'
    return sub(
        "s3-client/",
        "Free S3 and WebDAV client for Mac, Linux, Windows: Wherry",
        "Browse S3 buckets and WebDAV shares in FileZilla's two-pane layout, free: resumable multipart uploads, any S3-compatible endpoint, Basic and Digest WebDAV.",
        "A free S3 and WebDAV client",
        "Buckets and WebDAV shares in a two-pane window, resumable multipart uploads, any S3-compatible endpoint.",
        "A free S3 and WebDAV client for Mac, Linux and Windows",
        "S3 and WebDAV client",
        "Wherry opens S3 buckets and WebDAV shares in the same two-pane window it uses for SFTP and FTP, for free. It speaks the S3 API, for Amazon S3 and S3-compatible stores (set the endpoint, region and path or virtual-host style; tested against MinIO and rclone), resumes multipart uploads, and speaks WebDAV over HTTP and HTTPS with Basic or Digest login.",
        visual,
        sections,
        faq,
    )


def download_page():
    p = {
        "path": "download/",
        "title": "Download Wherry for Linux, macOS and Windows",
        "desc": "Download Wherry 0.1.0, a free SFTP, FTP, S3 and WebDAV client: a 15.2 MB Linux binary or .deb, 5.1 MB Mac zips for Apple silicon and Intel, a Windows zip.",
        "og_title": "Download Wherry",
        "og_desc": "Linux binary or .deb, Mac zips for Apple silicon and Intel, Windows zip.",
        "ld": [crumbs_ld("Download", "download/")],
    }
    body = f"""<section class="page-hero"><div class="wrap" style="grid-template-columns:1fr"><div>
<nav class="crumbs" aria-label="Breadcrumb"><a href="{BASE}">Wherry</a> / <span aria-current="page">Download</span></nav>
<h1>Download Wherry</h1><p class="lede">Wherry is one file per system. On Linux, unpack the tarball and run it, or install the .deb. On a Mac, unzip, move Wherry.app to Applications and clear the download flag once. On Windows, unzip and run wherry.exe. Every download is on the <a href="{REL}">GitHub releases page</a>, with SHA-256 sums in the notes.</p></div></div></section>
<section class="blk" style="padding-top:20px" aria-label="Downloads for each system"><div class="wrap">{os_cards(level="h2")}</div></section>
<section class="blk prose" id="source" aria-labelledby="h-source"><div class="wrap"><div class="rv"><h2 id="h-source">Build from source</h2><p>With Rust 1.95 or newer:</p><div class="cmd"><code>{E(CMD_CARGO)}</code><button class="copy" type="button" data-copy>Copy</button></div><p>Or clone the repository and run <code>cargo build --release -p wherry</code>.</p></div></div></section>
<section class="blk prose" id="verify" aria-labelledby="h-verify"><div class="wrap"><div class="rv"><h2 id="h-verify">Verify the download</h2><p>Each release's notes list the SHA-256 of every file under "SHA-256". Compare the file you downloaded with <code>sha256sum</code> on Linux or <code>shasum -a 256</code> on macOS:</p><div class="cmd"><code>shasum -a 256 Wherry-macos-arm64.zip</code><button class="copy" type="button" data-copy>Copy</button></div><p>Then read on: <a href="{BASE}">what Wherry does</a>, or <a href="{BASE}vs-filezilla/">how it measured against FileZilla</a>.</p></div></div></section>"""
    return p, page(p, body)


def not_found():
    p = {
        "path": "404.html",
        "title": "Page not found: Wherry",
        "desc": "This page does not exist. Wherry is a free two-pane client for SFTP, FTP, S3 and WebDAV on Linux, macOS and Windows.",
        "og_title": "Wherry",
        "og_desc": "A free FileZilla alternative with S3 and WebDAV.",
        "noindex": True,
    }
    body = f"""<section class="page-hero"><div class="wrap" style="grid-template-columns:1fr"><div>
<h1>This page did not make the crossing</h1><p class="lede">There is nothing at this address. Wherry, the free two-pane client for SFTP, FTP, S3 and WebDAV, is one click away.</p>
<div class="cta"><a class="btn btn-main" href="{BASE}">Go to the Wherry home page</a><a class="btn btn-ghost" href="{BASE}download/">Download Wherry</a></div>
<p style="margin-top:28px">Or open <a href="{REPO}">the repository on GitHub</a>.</p></div></div></section>"""
    return p, page(p, body)


LLMS = f"""# Wherry

> Wherry is a free, native dual-pane file transfer client for SFTP, FTP, FTPS, S3 and WebDAV, with FileZilla's window layout, for Linux, macOS and Windows. Over SFTP it uploaded a 600-file website in 154 s where FileZilla 3.66.5 took 591 s (same machine, same OpenSSH server, default settings). S3 and WebDAV are included, with no paid tier, in one 15 MB file. MIT or Apache-2.0. Not affiliated with FileZilla or Tim Kosse.

## Docs

- [Home]({SITE}): what Wherry is, the measured table, protocols, FileZilla site import, what it does not do yet, FAQ
- [Wherry vs FileZilla]({SITE}vs-filezilla/): every measured number, the method, and what FileZilla does better
- [WinSCP for Mac and Linux]({SITE}winscp-for-mac-and-linux/): a two-pane SFTP client where WinSCP does not run
- [SFTP and FTP client for Mac]({SITE}sftp-client-mac/): Apple silicon and Intel, Keychain, start time on a Mac
- [SFTP and FTP client for Linux]({SITE}sftp-client-linux/): one 15.2 MB binary, keys, Secret Service
- [S3 and WebDAV client]({SITE}s3-client/): S3-compatible stores (tested against MinIO and rclone), WebDAV with Basic and Digest
- [Download]({SITE}download/): every file and how to verify it
- [README]({REPO}#readme)
- [Design notes and measurements]({DESIGN5})

## Install

- Linux x86_64: `{CMD_LINUX}`
- Linux .deb: {DL}wherry-linux-x86_64.deb
- macOS Apple silicon: {DL}Wherry-macos-arm64.zip (Intel: {DL}Wherry-macos-x86_64.zip); move Wherry.app to Applications, then `{CMD_XATTR}` once (not notarized)
- Windows x64: {DL}wherry-windows-x86_64.zip, unzip and run wherry.exe (unsigned)
- From source, Rust 1.95+: `{CMD_CARGO}`

## Optional

- [Repository]({REPO})
- [Releases with SHA-256 sums]({REL})
"""

FAVICON = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024"><defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#237690"/><stop offset="1" stop-color="#164866"/></linearGradient><clipPath id="c"><rect x="40" y="40" width="944" height="944" rx="200"/></clipPath></defs><g clip-path="url(#c)"><rect x="40" y="40" width="944" height="944" fill="url(#g)"/><path d="M30 842c90 22 160-40 240-40s150 50 240 50 150-50 240-50 150 30 270 50" fill="none" stroke="#78C2DE" stroke-width="44"/></g><path d="M225 583 527 150v433zM578 215l240 368H578z" fill="#F0963A"/><path fill="#3D2E22" d="M527 102h51v533h-51z"/><path d="M163 635h697L737 778H287z" fill="#F8F8F4"/></svg>
"""


def write(rel, text):
    path = os.path.join(OUT, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def check_assets():
    missing = []
    for dp, _, fs in os.walk(OUT):
        for fn in fs:
            if not fn.endswith((".html", ".css", ".js")):
                continue
            text = open(os.path.join(dp, fn), encoding="utf-8").read()
            refs = re.findall(r'(?:src|href|srcset|content)="(/wherry/[^"#?\s]*)', text)
            refs += re.findall(r"url\((/wherry/[^)\s]+)\)", text)
            refs += re.findall(r'(?:content|href|src)="https://mikamika06\.github\.io(/wherry/[^"#?\s]*)', text)
            for r in refs:
                rel = r[len(BASE):]
                target = os.path.join(OUT, rel)
                if rel == "" or rel.endswith("/"):
                    target = os.path.join(target, "index.html")
                if not os.path.exists(target):
                    missing.append(f"{os.path.relpath(os.path.join(dp, fn), OUT)} -> {r}")
    if missing:
        sys.exit("missing assets:\n" + "\n".join(sorted(set(missing))))


def main():
    if os.path.exists(OUT):
        shutil.rmtree(OUT)
    os.makedirs(OUT)
    st = os.path.join(HERE, "static")
    for fn in ["archivo.woff2", "site.js", "favicon-48.png", "og.png"]:
        shutil.copy(os.path.join(st, fn), os.path.join(OUT, fn))
    os.makedirs(os.path.join(OUT, "img"))
    for fn in os.listdir(os.path.join(st, "img")):
        shutil.copy(os.path.join(st, "img", fn), os.path.join(OUT, "img", fn))
    shutil.copy(os.path.join(ROOT, "docs", "main-window.png"), os.path.join(OUT, "img", "main-window.png"))
    shutil.copy(os.path.join(ROOT, "docs", "race.gif"), os.path.join(OUT, "img", "race.gif"))
    write("favicon.svg", FAVICON)
    pages = [home(), vs_page(), winscp_page(), mac_page(), linux_page(), s3_page(), download_page()]
    for p, text in pages:
        write(os.path.join(p["path"], "index.html"), text)
    write("404.html", not_found()[1])
    write("llms.txt", LLMS)
    write("race.json", json.dumps({"source": "docs/race.gif", "wherry": RACE["wherry"], "filezilla": RACE["filezilla"]}, separators=(",", ":")))
    write(f"{INDEXNOW}.txt", INDEXNOW + "\n")
    lastmod = git_date("site") or git_date(".")
    urls = "".join(
        f"<url><loc>{SITE}{p['path']}</loc>" + (f"<lastmod>{lastmod}</lastmod>" if lastmod else "") + "</url>"
        for p, _ in pages
    )
    write("sitemap.xml", f'<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">{urls}</urlset>\n')
    write(".nojekyll", "")
    check_assets()
    print("built", OUT, len(pages), "pages")


if __name__ == "__main__":
    main()
