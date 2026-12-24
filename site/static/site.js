(() => {
  const d = document, de = d.documentElement;
  const RM = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const FINE = matchMedia('(pointer: fine)').matches;
  const $ = (s, r = d) => r.querySelector(s);
  const $$ = (s, r = d) => [...r.querySelectorAll(s)];
  const seen = (el, cb, opt) => {
    const io = new IntersectionObserver(es => es.forEach(e => cb(e.isIntersecting, e)), opt || { threshold: 0.15 });
    io.observe(el);
    return io;
  };

  const nav = $('.nav');
  if (nav) {
    const f = () => nav.classList.toggle('scrolled', scrollY > 8);
    addEventListener('scroll', f, { passive: true });
    f();
  }

  const rv = $$('.rv');
  if (RM) rv.forEach(e => e.classList.add('in', 'now'));
  else {
    const io = new IntersectionObserver(es => es.forEach(e => {
      if (e.isIntersecting) { e.target.classList.add('in'); io.unobserve(e.target); }
    }), { threshold: 0.12, rootMargin: '0px 0px -6% 0px' });
    rv.forEach(e => io.observe(e));
  }

  $$('[data-copy]').forEach(b => b.addEventListener('click', async () => {
    const t = b.parentElement.querySelector('code').textContent;
    try { await navigator.clipboard.writeText(t); b.textContent = 'Copied'; b.classList.add('ok'); }
    catch (e) { b.textContent = 'Select and copy'; }
    setTimeout(() => { b.textContent = 'Copy'; b.classList.remove('ok'); }, 1600);
  }));

  const os = (() => {
    const p = ((navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || navigator.userAgent || '').toLowerCase();
    if (/android|iphone|ipad/.test(navigator.userAgent.toLowerCase())) return '';
    if (p.includes('mac')) return 'macos';
    if (p.includes('win')) return 'windows';
    if (p.includes('linux')) return 'linux';
    return '';
  })();
  const REL = 'https://github.com/mikamika06/wherry/releases/latest/download/';
  const OSB = {
    macos: ['Download for Mac', 'Apple silicon, 5.1 MB', REL + 'Wherry-macos-arm64.zip'],
    linux: ['Download for Linux', 'x86_64, 15.2 MB', REL + 'wherry-linux-x86_64.tar.gz'],
    windows: ['Download for Windows', 'x64 zip', REL + 'wherry-windows-x86_64.zip'],
  };
  if (os && OSB[os]) {
    $$('[data-os-btn]').forEach(a => {
      const [l, s, h] = OSB[os];
      a.href = h;
      a.innerHTML = l + ' <small>' + s + '</small>';
    });
    $$('[data-os-alt]').forEach(a => { a.hidden = false; });
    $$('.os[data-os="' + os + '"]').forEach(e => e.classList.add('mine'));
  }

  const tilters = [];
  const tilt = (area, max) => {
    if (!FINE || RM) return;
    let tx = 0, ty = 0, cx = 0, cy = 0, raf = 0, vis = true;
    const step = () => {
      cx += (tx - cx) * 0.08; cy += (ty - cy) * 0.08;
      area.style.setProperty('--rx', cx.toFixed(3) + 'deg');
      area.style.setProperty('--ry', cy.toFixed(3) + 'deg');
      raf = (Math.abs(tx - cx) > 0.01 || Math.abs(ty - cy) > 0.01) && vis ? requestAnimationFrame(step) : 0;
    };
    area.addEventListener('pointermove', e => {
      const r = area.getBoundingClientRect();
      tx = ((e.clientX - r.left) / r.width - 0.5) * 2 * max;
      ty = -((e.clientY - r.top) / r.height - 0.5) * max;
      if (!raf && vis) raf = requestAnimationFrame(step);
    });
    area.addEventListener('pointerleave', () => { tx = 0; ty = 0; if (!raf && vis) raf = requestAnimationFrame(step); });
    seen(area, v => { vis = v; }, { threshold: 0 });
    tilters.push(area);
  };
  $$('[data-tilt]').forEach(a => tilt(a, +a.dataset.tilt || 4));

  const race = $('[data-race]');
  if (race) fetch(race.dataset.race).then(r => r.json()).then(R => {
    const END = { w: 5.5, f: 9.0 };
    const scene = $('[data-scene]');
    const lanes = {};
    for (const k of ['w', 'f']) {
      const el = $('.lane-' + k, race);
      lanes[k] = {
        el, keys: k === 'w' ? R.wherry : R.filezilla, i: -1, off: 0,
        fill: $('.fill', el), flow: $('.flow', el), head: $('.head', el), st: $('.st', el), clock: $('.clock output', el) || $('.clock', el),
      };
    }
    const W = scene && {
      tabs: $$('[data-wtab]', scene), rows: $('[data-wrows]', scene), stat: $('[data-wstat]', scene),
      frows: $('[data-frows]', scene), fst: $('[data-fst]', scene), fel: $('[data-fel]', scene), fleft: $('[data-fleft]', scene),
      fbar: $('[data-fbar]', scene), fpct: $('[data-fpct]', scene), fbytes: $('[data-fbytes]', scene), fline: $('[data-fline]', scene),
    };
    const idx = (keys, t) => { let i = 0; while (i + 1 < keys.length && keys[i + 1][0] <= t) i++; return i; };
    const pct = (keys, i, t) => {
      const a = keys[i], b = keys[i + 1];
      if (!b || a[2] === 'done' || a[2] === 'check' || b[2] === 'done') return a[1];
      const u = Math.min(1, Math.max(0, (t - a[0]) / (b[0] - a[0])));
      return a[1] + (b[1] - a[1]) * u;
    };
    const speed = s => { const m = /([\d.]+) MB\/s/.exec(s || ''); return m ? +m[1] : 0; };
    const fmt = t => t.toFixed(1) + ' s';
    const panel = (k, key) => {
      if (!W) return;
      if (k === 'w') {
        const done = key[2] === 'done';
        W.rows.classList.toggle('gone', done);
        W.tabs[0].textContent = 'Queued files (' + (done ? 0 : 1) + ')';
        W.tabs[2].textContent = 'Successful transfers (' + (done ? 1 : 0) + ')';
        W.tabs[2].classList.toggle('hit', done);
        W.stat.textContent = key[3] || '';
        W.stat.classList.toggle('chk', key[2] === 'check');
        W.stat.style.setProperty('--p', (key[2] === 'xfer' ? key[1] : 0) + '%');
      } else {
        const done = key[2] === 'done';
        W.frows.classList.toggle('gone', done);
        if (done) return;
        W.fst.textContent = key[3];
        const has = key[2] === 'xfer';
        W.fel.textContent = key[2] === 'xfer0' ? 'Transferring' : key[4];
        W.fleft.textContent = key[5];
        W.fbar.hidden = !has;
        W.fbytes.textContent = key[6];
        if (has) { W.fbar.style.setProperty('--p', key[1] + '%'); W.fpct.textContent = key[1].toFixed(1) + '%'; }
      }
    };
    const draw = (t, dt) => {
      for (const k of ['w', 'f']) {
        const L = lanes[k], tt = Math.min(t, END[k]);
        const i = idx(L.keys, tt), key = L.keys[i];
        const p = pct(L.keys, i, tt) / 100;
        L.el.style.setProperty('--p', p.toFixed(4));
        const sp = key[2] === 'xfer' ? speed(k === 'w' ? key[3] : key[6]) : 0;
        L.off = (L.off + sp * dt * 9) % 96;
        L.el.style.setProperty('--o', L.off.toFixed(1) + 'px');
        L.el.style.setProperty('--hv', key[2] === 'xfer' && p > 0.002 ? 1 : 0);
        L.el.classList.toggle('check', key[2] === 'check');
        L.el.classList.toggle('done', key[2] === 'done');
        L.clock.textContent = fmt(key[2] === 'done' ? END[k] : tt);
        if (i !== L.i) {
          L.i = i;
          L.st.textContent = key[2] === 'done' ? 'done in ' + fmt(END[k]) : (k === 'w' ? key[3] : (key[2] === 'xfer' ? key[1].toFixed(1) + '%  ' + key[6] : key[3]));
          panel(k, key);
        }
      }
    };
    let t0 = 0, lastT = 0, pausedAt = 0, raf = 0, vis = false, running = false, started = false;
    const loop = now => {
      const t = Math.max(0, (now - t0) / 1000);
      const dt = Math.min(0.1, Math.max(0, t - lastT));
      lastT = t;
      draw(t, dt);
      if (t >= END.f) { running = false; raf = 0; return; }
      raf = requestAnimationFrame(loop);
    };
    const pause = () => { if (raf) { cancelAnimationFrame(raf); raf = 0; pausedAt = performance.now(); } };
    const go = () => {
      if (!running || raf) return;
      if (!vis || d.hidden) return;
      if (pausedAt) { t0 += performance.now() - pausedAt; pausedAt = 0; }
      raf = requestAnimationFrame(loop);
    };
    const start = () => {
      pause();
      for (const k in lanes) { lanes[k].i = -1; lanes[k].off = 0; }
      draw(0, 0);
      t0 = performance.now(); lastT = 0; pausedAt = 0;
      running = true; started = true;
      go();
    };
    race.classList.add('ready');
    if (scene) scene.classList.add('ready');
    if (RM) { draw(5.5, 0); }
    else { draw(0, 0); }
    seen(race, v => {
      vis = v;
      if (!v) pause();
      else if (!started && !RM) setTimeout(start, 450);
      else go();
    }, { threshold: 0.2 });
    d.addEventListener('visibilitychange', () => (d.hidden ? pause() : go()));
    const again = $('[data-again]', race.parentElement);
    if (again) again.addEventListener('click', () => { vis = true; start(); });
  }).catch(() => { race.classList.add('ready'); const s = $('[data-scene]'); if (s) s.classList.add('ready'); });

  $$('[data-sr]').forEach(box => {
    const a = +box.dataset.a, b = +box.dataset.b, max = Math.max(a, b);
    const out = $('output', box), la = $('.lane-w', box), lb = $('.lane-f', box);
    const set = ms => {
      out.textContent = Math.round(Math.min(ms, max)).toLocaleString('en-US') + ' ms';
      for (const [L, v] of [[la, a], [lb, b]]) {
        const m = Math.min(ms, v);
        L.style.setProperty('--p', (m / max).toFixed(4));
        L.style.setProperty('--hv', ms < v ? 1 : 0);
        L.classList.toggle('done', ms >= v);
        $('.clock', L).textContent = Math.round(m).toLocaleString('en-US') + ' ms';
      }
    };
    box.classList.add('ready');
    if (RM) { set(max); return; }
    set(0);
    let t0 = 0, raf = 0;
    const run = () => {
      cancelAnimationFrame(raf); t0 = 0;
      const f = now => { if (!t0) t0 = now; const ms = now - t0; set(ms); raf = ms < max ? requestAnimationFrame(f) : 0; };
      raf = requestAnimationFrame(f);
    };
    let once = false;
    seen(box, v => { if (v && !once) { once = true; setTimeout(run, 350); } }, { threshold: 0.5 });
    const btn = $('[data-again]', box);
    if (btn) btn.addEventListener('click', run);
  });

  $$('[data-ex]').forEach(wrap => {
    const ex = $('.ex', wrap), sl = $$('.sl', ex), items = $$('[data-sl]', wrap);
    const hi = n => { sl.forEach((s, i) => s.classList.toggle('on', i === n)); items.forEach(li => li.classList.toggle('on', +li.dataset.sl === n)); };
    let pinned = -1;
    items.forEach(li => {
      li.addEventListener('pointerenter', () => { pinned = +li.dataset.sl; hi(pinned); });
      li.addEventListener('pointerleave', () => { pinned = -1; });
    });
    const big = matchMedia('(min-width: 861px)');
    if (RM || !big.matches) {
      ex.style.setProperty('--sp', '0px'); ex.style.setProperty('--ax', '6deg'); ex.style.setProperty('--ay', '-6deg');
      return;
    }
    let raf = 0, vis = false;
    const lerp = (a, b, u) => a + (b - a) * u;
    const ease = u => u < 0 ? 0 : u > 1 ? 1 : u * u * (3 - 2 * u);
    const upd = () => {
      raf = 0;
      const r = wrap.getBoundingClientRect(), h = innerHeight;
      const u = Math.min(1, Math.max(0, (h * 0.85 - r.top) / (r.height - h * 0.35)));
      const a = ease(u / 0.35), b = ease((u - 0.3) / 0.4);
      ex.style.setProperty('--ax', lerp(52, 16, a).toFixed(2) + 'deg');
      ex.style.setProperty('--ay', lerp(-4, -16, a).toFixed(2) + 'deg');
      ex.style.setProperty('--az', lerp(-9, 0, a).toFixed(2) + 'deg');
      ex.style.setProperty('--as', lerp(0.86, 0.92, a).toFixed(3));
      ex.style.setProperty('--sp', lerp(0, 34, b).toFixed(1) + 'px');
      ex.style.setProperty('--lo', ease((u - 0.45) / 0.15).toFixed(2));
      if (pinned < 0) hi(u > 0.6 ? Math.min(sl.length - 1, Math.floor((u - 0.6) / 0.4 * sl.length)) : -1);
    };
    const on = () => { if (vis && !raf) raf = requestAnimationFrame(upd); };
    addEventListener('scroll', on, { passive: true });
    addEventListener('resize', on);
    seen(wrap, v => { vis = v; on(); }, { threshold: 0 });
    upd();
  });

  $$('[data-proto]').forEach(box => {
    const P = JSON.parse(box.dataset.proto);
    const seq = box.dataset.order ? box.dataset.order.split(',').map(Number) : P.map((_, i) => i);
    const f = n => $('[data-f="' + n + '"]', box);
    const btns = $$('.plist button', box);
    const swap = (el, v) => {
      if (!el || el.textContent === v) return;
      if (RM) { el.textContent = v; return; }
      el.classList.add('swap');
      setTimeout(() => { el.textContent = v; el.classList.remove('swap'); }, 160);
    };
    let cur = -1;
    const show = n => {
      if (n === cur) return;
      cur = n;
      const p = P[n];
      swap(f('proto'), p.label);
      swap(f('port'), String(p.port));
      swap(f('user'), p.user);
      swap(f('pass'), p.pass);
      swap(f('logon'), p.logon);
      $$('[data-only]', box).forEach(r => r.classList.toggle('off', r.dataset.only !== p.kind));
      btns.forEach(b => b.setAttribute('aria-pressed', String(b.dataset.g === p.group)));
    };
    let k = 0, timer = 0, vis = false, user = false;
    const tick = () => { k = (k + 1) % seq.length; show(seq[k]); };
    const run = () => { clearInterval(timer); timer = 0; if (vis && !user && !RM && !d.hidden) timer = setInterval(tick, 2400); };
    btns.forEach(b => b.addEventListener('click', () => {
      user = true; clearInterval(timer);
      const n = P.findIndex(p => p.group === b.dataset.g);
      k = Math.max(0, seq.indexOf(n));
      show(n);
    }));
    show(seq[0]);
    seen(box, v => { vis = v; run(); }, { threshold: 0.3 });
    d.addEventListener('visibilitychange', run);
  });

  $$('[data-imp]').forEach(box => {
    const lines = $$('.xml span', box), tree = $('.tree', box);
    const items = new Map($$('[data-at]', tree).map(li => [li.dataset.at, li]));
    if (RM) { tree.classList.add('all'); lines.forEach(l => l.classList.add('rd')); return; }
    const xml = $('.xml', box);
    let done = false;
    const run = () => {
      let i = 0;
      const step = () => {
        if (i > 0) lines[i - 1].classList.replace('cur', 'rd');
        if (i >= lines.length) return;
        const l = lines[i];
        l.classList.add('cur');
        const li = items.get(String(i));
        if (li) li.classList.add('in');
        const top = l.offsetTop - xml.clientHeight * 0.55;
        if (top > 0) xml.scrollTo({ top, behavior: 'smooth' });
        i++;
        setTimeout(step, li ? 380 : 150);
      };
      step();
    };
    seen(box, v => { if (v && !done) { done = true; run(); } }, { threshold: 0.35 });
  });
})();
