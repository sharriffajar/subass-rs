//! Self-contained interactive HTML heatmap report generator for `ass-diff-test`.

use std::fmt::Write as _;

use crate::ReportRow;

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Render a standalone interactive HTML heatmap report from parity `rows`.
pub(crate) fn render_html_report(rows: &[ReportRow], save_all: bool) -> String {
    let total = rows.len();
    let passed = rows.iter().filter(|r| r.passed).count();
    let failed = total - passed;
    let min_ssim = rows
        .iter()
        .map(|r| r.ssim_rgb)
        .fold(1.0f64, f64::min);
    let mean_ssim = if total > 0 {
        rows.iter().map(|r| r.ssim_rgb).sum::<f64>() / total as f64
    } else {
        1.0
    };
    let max_bbox = rows
        .iter()
        .filter_map(|r| r.bbox_delta_px)
        .max()
        .unwrap_or(0);

    let mut json_rows = String::from("[");
    for (idx, r) in rows.iter().enumerate() {
        if idx > 0 {
            json_rows.push(',');
        }
        let has_png = !r.passed || save_all;
        let png_name = if has_png {
            format!("\"{}_{}ms_diff.png\"", html_escape(&r.fixture), r.t_ms)
        } else {
            "null".to_string()
        };
        let bbox_str = match r.bbox_delta_px {
            Some(d) => d.to_string(),
            None => "null".to_string(),
        };
        let _ = write!(
            json_rows,
            "{{\"fixture\":\"{}\",\"category\":\"{}\",\"t_ms\":{},\"ssim\":{:.6},\"bbox\":{},\"passed\":{},\"png\":{}}}",
            html_escape(&r.fixture),
            html_escape(&r.category),
            r.t_ms,
            r.ssim_rgb,
            bbox_str,
            r.passed,
            png_name
        );
    }
    json_rows.push(']');

    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>subass-rs Parity Heatmap</title>
<style>
  :root {{
    color-scheme: dark;
    --bg: #0f1117;
    --panel: #161b26;
    --border: #2a3244;
    --text: #e6ebf5;
    --muted: #93a1b8;
    --ok: #22c55e;
    --bad: #ef4444;
    --accent: #60a5fa;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; font-family: system-ui, -apple-system, sans-serif; background: var(--bg); color: var(--text); padding: 20px; }}
  h1 {{ margin: 0 0 4px; font-size: 20px; }}
  .sub {{ color: var(--muted); font-size: 13px; margin-bottom: 16px; }}
  .kpis {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: 10px; margin-bottom: 16px; }}
  .kpi {{ background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 12px; }}
  .kpi .label {{ font-size: 11px; color: var(--muted); text-transform: uppercase; letter-spacing: .04em; }}
  .kpi .val {{ font-size: 22px; font-weight: 700; margin-top: 4px; }}
  .controls {{ display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-bottom: 14px; }}
  .controls button, .controls input, .controls select {{
    background: var(--panel); color: var(--text); border: 1px solid var(--border); border-radius: 6px; padding: 6px 10px; font-size: 13px;
  }}
  .controls button {{ cursor: pointer; }}
  .controls button.active {{ border-color: var(--accent); color: var(--accent); }}
  .heatmap {{ display: grid; grid-template-columns: repeat(auto-fill, minmax(18px, 1fr)); gap: 3px; background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 10px; margin-bottom: 16px; }}
  .cell {{ height: 18px; border-radius: 3px; cursor: pointer; border: 1px solid rgba(0,0,0,.25); }}
  .cell:hover {{ outline: 2px solid #fff; }}
  table {{ width: 100%; border-collapse: collapse; background: var(--panel); border: 1px solid var(--border); border-radius: 8px; overflow: hidden; font-size: 13px; }}
  th, td {{ padding: 8px 10px; border-bottom: 1px solid var(--border); text-align: left; }}
  th {{ cursor: pointer; user-select: none; color: var(--muted); font-size: 12px; position: sticky; top: 0; background: var(--panel); }}
  tr:hover td {{ background: rgba(96,165,250,.07); }}
  .bar {{ height: 8px; border-radius: 4px; background: #263042; overflow: hidden; width: 120px; display: inline-block; vertical-align: middle; margin-right: 8px; }}
  .bar > span {{ display: block; height: 100%; }}
  .badge {{ font-size: 11px; font-weight: 700; padding: 2px 6px; border-radius: 4px; }}
  .badge.pass {{ background: rgba(34,197,94,.16); color: var(--ok); }}
  .badge.fail {{ background: rgba(239,68,68,.18); color: var(--bad); }}
  dialog {{ background: var(--panel); color: var(--text); border: 1px solid var(--border); border-radius: 10px; padding: 16px; max-width: 96vw; }}
  dialog::backdrop {{ background: rgba(0,0,0,.72); }}
  dialog img {{ max-width: 90vw; max-height: 75vh; display: block; margin-top: 10px; border: 1px solid var(--border); }}
</style>
</head>
<body>
  <h1>subass-rs Parity Heatmap</h1>
  <div class="sub">Comparison vs system <code>libass.so.9</code> · click any heatmap tile or row with a diff PNG to inspect.</div>
  <div class="kpis">
    <div class="kpi"><div class="label">Total Rows</div><div class="val">{total}</div></div>
    <div class="kpi"><div class="label">Passed</div><div class="val" style="color:var(--ok)">{passed}</div></div>
    <div class="kpi"><div class="label">Failed</div><div class="val" style="color:{fail_color}">{failed}</div></div>
    <div class="kpi"><div class="label">Min SSIM</div><div class="val">{min_ssim:.4}</div></div>
    <div class="kpi"><div class="label">Mean SSIM</div><div class="val">{mean_ssim:.4}</div></div>
    <div class="kpi"><div class="label">Max BBox Δ</div><div class="val">{max_bbox} px</div></div>
  </div>
  <div class="controls">
    <input id="q" type="search" placeholder="Filter fixture name...">
    <select id="cat"><option value="all">All categories</option><option value="dialogue">dialogue</option><option value="typesetting">typesetting</option></select>
    <button id="f-all" class="active" data-s="all">All</button>
    <button id="f-pass" data-s="pass">Pass</button>
    <button id="f-fail" data-s="fail">Fail</button>
  </div>
  <div id="heatmap" class="heatmap" title="SSIM heatmap (green = 1.00, red = <= 0.95)"></div>
  <table>
    <thead>
      <tr>
        <th data-k="fixture">Fixture</th>
        <th data-k="category">Category</th>
        <th data-k="t_ms">t (ms)</th>
        <th data-k="ssim">SSIM_RGB</th>
        <th data-k="bbox">BBox Δ (px)</th>
        <th data-k="passed">Status</th>
        <th>Diff PNG</th>
      </tr>
    </thead>
    <tbody id="tbody"></tbody>
  </table>
  <dialog id="dlg">
    <div style="display:flex;justify-content:space-between;align-items:center;gap:16px">
      <strong id="dlg-title"></strong>
      <button onclick="document.getElementById('dlg').close()">Close</button>
    </div>
    <img id="dlg-img" alt="ref | rust | diff">
  </dialog>
<script>
const ROWS = {json_rows};
let statusFilter = 'all', sortKey = 'ssim', sortAsc = true;
function ssimColor(v) {{
  const t = Math.max(0, Math.min(1, (v - 0.95) / 0.05));
  const hue = t * 120;
  return `hsl(${{hue}}, 78%, 46%)`;
}}
function showPng(row) {{
  if (!row.png) return;
  document.getElementById('dlg-title').textContent = `${{row.fixture}} @ ${{row.t_ms}}ms · SSIM=${{row.ssim.toFixed(4)}}`;
  document.getElementById('dlg-img').src = row.png;
  document.getElementById('dlg').showModal();
}}
function render() {{
  const q = document.getElementById('q').value.trim().toLowerCase();
  const cat = document.getElementById('cat').value;
  const filtered = ROWS.filter(r =>
    (cat === 'all' || r.category === cat) &&
    (statusFilter === 'all' || (statusFilter === 'pass' ? r.passed : !r.passed)) &&
    (!q || r.fixture.toLowerCase().includes(q))
  );
  filtered.sort((a, b) => {{
    const av = a[sortKey] ?? 999999, bv = b[sortKey] ?? 999999;
    return (av < bv ? -1 : av > bv ? 1 : 0) * (sortAsc ? 1 : -1);
  }});
  const hm = document.getElementById('heatmap');
  hm.innerHTML = '';
  for (const r of filtered) {{
    const d = document.createElement('div');
    d.className = 'cell';
    d.style.background = ssimColor(r.ssim);
    d.title = `${{r.fixture}} @ ${{r.t_ms}}ms | SSIM=${{r.ssim.toFixed(4)}} | bbox Δ=${{r.bbox ?? '-'}}`;
    d.onclick = () => showPng(r);
    hm.appendChild(d);
  }}
  const tb = document.getElementById('tbody');
  tb.innerHTML = '';
  for (const r of filtered) {{
    const tr = document.createElement('tr');
    const col = ssimColor(r.ssim);
    const pct = Math.max(0, Math.min(100, ((r.ssim - 0.90) / 0.10) * 100));
    const link = r.png ? `<a href="${{r.png}}" onclick="event.preventDefault()" style="color:var(--accent)">view</a>` : '<span style="color:var(--muted)">—</span>';
    tr.innerHTML = `<td>${{r.fixture}}</td><td>${{r.category}}</td><td>${{r.t_ms}}</td>` +
      `<td><span class="bar"><span style="width:${{pct}}%;background:${{col}}"></span></span>${{r.ssim.toFixed(4)}}</td>` +
      `<td>${{r.bbox ?? '—'}}</td><td><span class="badge ${{r.passed ? 'pass' : 'fail'}}">${{r.passed ? 'PASS' : 'FAIL'}}</span></td><td>${{link}}</td>`;
    if (r.png) tr.style.cursor = 'pointer', tr.onclick = () => showPng(r);
    tb.appendChild(tr);
  }}
}}
document.getElementById('q').oninput = render;
document.getElementById('cat').onchange = render;
for (const btn of document.querySelectorAll('.controls button[data-s]')) {{
  btn.onclick = () => {{
    statusFilter = btn.dataset.s;
    document.querySelectorAll('.controls button[data-s]').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    render();
  }};
}}
for (const th of document.querySelectorAll('th[data-k]')) {{
  th.onclick = () => {{
    const k = th.dataset.k;
    if (sortKey === k) sortAsc = !sortAsc; else {{ sortKey = k; sortAsc = k === 'ssim' || k === 'fixture'; }}
    render();
  }};
}}
render();
</script>
</body>
</html>
"##,
        fail_color = if failed > 0 { "var(--bad)" } else { "var(--ok)" },
    )
}
