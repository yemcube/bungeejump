// The logo as a live visualiser: drop, then rebounds whose height follows the voice level.
function wavePath(w, h, amp, phase, mode) {
  // geometry from the logo (256 grid): drop x=44, baseline 118, radii 40/26/16, dot r15; scaled to w x h box
  const s = Math.min(w / 200, h / 150), ox = (w - 190 * s) / 2 - 32 * s, oy = (h - 142 * s) / 2 - 28 * s;
  const X = x => ox + x * s, Y = y => oy + y * s;
  const k = i => {
    if (mode === 'idle') return 1;
    if (mode === 'travel') return 0.55 + 0.45 * Math.sin(phase * 6 - i * 1.3);
    return Math.max(0.25, Math.min(1.25, amp * (1 - i * 0.12) + 0.2 * Math.sin(phase * 9 + i)));
  };
  const r = [40, 26, 16], base = 118;
  let d = `M${X(44)} ${Y(40)} V${Y(base)}`;
  let x = 44, dir = [0, 1, 0];
  r.forEach((ri, i) => { d += ` A${ri * s} ${ri * s * k(i)} 0 0 ${dir[i]} ${X(x + 2 * ri)} ${Y(base)}`; x += 2 * ri; });
  return { d, dot: [X(208), Y(base)], s };
}
function mountWaves() {
  document.querySelectorAll('svg[data-wave]').forEach(svg => {
    const w = +svg.getAttribute('width'), h = +svg.getAttribute('height');
    const mode = svg.dataset.wave, col = svg.dataset.color || 'currentColor', sw = +(svg.dataset.stroke || 24);
    svg.innerHTML = `<path fill="none" stroke="${col}" stroke-linecap="round" stroke-linejoin="round"/><circle fill="${col}"/>`;
    const p = svg.querySelector('path'), c = svg.querySelector('circle');
    const t0 = performance.now();
    function frame(t) {
      const ph = (t - t0) / 1000, amp = 0.55 + 0.45 * Math.abs(Math.sin(ph * 2.3) * Math.sin(ph * 5.1 + 1));
      const g = wavePath(w, h, amp, ph, mode);
      p.setAttribute('d', g.d); p.setAttribute('stroke-width', sw * g.s);
      c.setAttribute('cx', g.dot[0]); c.setAttribute('cy', g.dot[1]); c.setAttribute('r', 15 * g.s * (sw / 24));
      if (mode !== 'idle') requestAnimationFrame(frame);
    }
    frame(t0 + 700);
  });
}
addEventListener('DOMContentLoaded', mountWaves);
