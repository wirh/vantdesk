// Web pages for the API service: client OIDC login page and the web console.
// Plain server-rendered HTML shells + vanilla JS calling the JSON APIs in api.rs.
//
// i18n: the console is Chinese by default with an English switch. Static
// text stays Chinese inline in the HTML (the page stays usable without JS,
// and existing page-marker checks keep passing); elements carry
// data-i18n="key" (text), data-i18n-ph="key" (placeholder),
// data-i18n-title="key" (title) or data-i18n-aria="key" (aria-label) and
// the I18N_JS dictionary swaps them at runtime. JS-rendered text goes
// through t('key'). The choice is kept in localStorage ('rdp-lang',
// 'zh' default). API error strings are NOT translated: clients depend
// on their exact text.

pub const CSS: &str = r#"
/* Theme tokens (modern-web-guidance light-dark guide): three modes
   on <html data-theme>: light / dark / system (system follows the
   OS via prefers-color-scheme). The attribute is set before first
   paint by the inline script page() puts in <head>; the console
   topbar switches it and persists the choice in localStorage.
   Token values are the UI-refresh preview design system: light
   values are the preview's own; dark surface-2 / text-2 / text-3 /
   accent-soft / accent-hover are derived in the same hue family
   (surface-2 midway between surface and border, accent-soft a deep
   blue tint of the dark surface). Legacy names are kept as aliases
   (--muted = --text-2, --inset / --hover / --thead = --surface-2,
   --badge-bg = --accent-soft) so existing rules keep working.
   --link / --accent-text are decoupled from the button --accent:
   in dark mode the accent blue as text on surface / accent-soft
   falls below WCAG AA 4.5:1, so text uses a brighter blue while
   buttons keep the accent fill. */
html[data-theme="light"]{--bg:#f5f5f5;--surface:#ffffff;--surface-2:#f0f0f0;--elevated:#ffffff;--border:#d9d9d9;--border-2:#f0f0f0;--text:#131820;--text-2:#57616e;--text-3:#6b7684;--accent:#1c64d8;--accent-hover:#2470e0;--accent-soft:#e3edfc;--link:#1c64d8;--accent-text:#1c64d8;--muted:#57616e;--inset:#f5f5f5;--hover:#f5f5f5;--thead:#fafafa;--badge-bg:#e3edfc;--err:#d1242f;--ok:#1a7f37;--ok-bg:#e6f4ea;--warn:#b45309;--warn-bg:#fdf0e0;--danger:#cf222e;--danger-hover:#d92d20;--switch-off:#cbd4de;--topbar-bg:rgba(245,245,245,.82);--shadow:0 1px 2px rgba(19,24,32,.05),0 1px 3px rgba(19,24,32,.04);--radius:8px;--stat-blue-bg:rgba(28,100,216,.12);--stat-blue:#1c64d8;--stat-green-bg:rgba(26,127,55,.12);--stat-green:#1a7f37;--stat-orange-bg:rgba(180,83,9,.13);--stat-orange:#b45309;color-scheme:light}
html[data-theme="dark"]{--bg:#141414;--surface:#1f1f1f;--surface-2:#262626;--elevated:#2a2a2a;--border:#303030;--border-2:#303030;--text:#e9edf1;--text-2:#9aa7b4;--text-3:#8a97a5;--accent:#2b68d8;--accent-hover:#2f6fe0;--accent-soft:#1d2b45;--link:#6ea8fe;--accent-text:#6ea8fe;--muted:#9aa7b4;--inset:#262626;--hover:#262626;--thead:#262626;--badge-bg:#1d2b45;--err:#f85149;--ok:#3fb950;--ok-bg:rgba(63,185,80,.14);--warn:#fbbf24;--warn-bg:rgba(251,191,36,.14);--danger:#b62324;--danger-hover:#c62b2c;--switch-off:#3a3a3a;--topbar-bg:rgba(20,20,20,.8);--shadow:0 1px 2px rgba(0,0,0,.35);--radius:8px;--stat-blue-bg:rgba(110,168,254,.16);--stat-blue:#6ea8fe;--stat-green-bg:rgba(63,185,80,.16);--stat-green:#3fb950;--stat-orange-bg:rgba(251,191,36,.15);--stat-orange:#fbbf24;color-scheme:dark}
html[data-theme="system"]{--bg:#f5f5f5;--surface:#ffffff;--surface-2:#f0f0f0;--elevated:#ffffff;--border:#d9d9d9;--border-2:#f0f0f0;--text:#131820;--text-2:#57616e;--text-3:#6b7684;--accent:#1c64d8;--accent-hover:#2470e0;--accent-soft:#e3edfc;--link:#1c64d8;--accent-text:#1c64d8;--muted:#57616e;--inset:#f5f5f5;--hover:#f5f5f5;--thead:#fafafa;--badge-bg:#e3edfc;--err:#d1242f;--ok:#1a7f37;--ok-bg:#e6f4ea;--warn:#b45309;--warn-bg:#fdf0e0;--danger:#cf222e;--danger-hover:#d92d20;--switch-off:#cbd4de;--topbar-bg:rgba(245,245,245,.82);--shadow:0 1px 2px rgba(19,24,32,.05),0 1px 3px rgba(19,24,32,.04);--radius:8px;--stat-blue-bg:rgba(28,100,216,.12);--stat-blue:#1c64d8;--stat-green-bg:rgba(26,127,55,.12);--stat-green:#1a7f37;--stat-orange-bg:rgba(180,83,9,.13);--stat-orange:#b45309;color-scheme:light}
@media (prefers-color-scheme: dark){html[data-theme="system"]{--bg:#141414;--surface:#1f1f1f;--surface-2:#262626;--elevated:#2a2a2a;--border:#303030;--border-2:#303030;--text:#e9edf1;--text-2:#9aa7b4;--text-3:#8a97a5;--accent:#2b68d8;--accent-hover:#2f6fe0;--accent-soft:#1d2b45;--link:#6ea8fe;--accent-text:#6ea8fe;--muted:#9aa7b4;--inset:#262626;--hover:#262626;--thead:#262626;--badge-bg:#1d2b45;--err:#f85149;--ok:#3fb950;--ok-bg:rgba(63,185,80,.14);--warn:#fbbf24;--warn-bg:rgba(251,191,36,.14);--danger:#b62324;--danger-hover:#c62b2c;--switch-off:#3a3a3a;--topbar-bg:rgba(20,20,20,.8);--shadow:0 1px 2px rgba(0,0,0,.35);--radius:8px;--stat-blue-bg:rgba(110,168,254,.16);--stat-blue:#6ea8fe;--stat-green-bg:rgba(63,185,80,.16);--stat-green:#3fb950;--stat-orange-bg:rgba(251,191,36,.15);--stat-orange:#fbbf24;color-scheme:dark}}
/* Self-hosted Manrope (variable, wght 200..800) served by hbbs at
   /fonts/manrope.woff2; no external font CDN is ever referenced. */
@font-face{font-family:"Manrope";src:url("/fonts/manrope.woff2") format("woff2");font-weight:200 800;font-display:swap}
*{box-sizing:border-box}body{margin:0;font-family:"Manrope","PingFang SC","Hiragino Sans GB","Microsoft YaHei","Noto Sans SC",sans-serif;background:var(--bg);color:var(--text);font-size:14px;line-height:1.57;font-variant-numeric:tabular-nums}
.avatar{border-radius:50%;flex-shrink:0;display:inline-flex;align-items:center;justify-content:center;overflow:hidden;vertical-align:middle}
.avatar svg{width:100%;height:100%;display:block}
.avatar img{width:100%;height:100%;object-fit:cover;display:block}
#who-av{cursor:pointer;border:0;background:transparent;padding:0}
.av-grid{display:grid;grid-template-columns:repeat(6,1fr);gap:10px;margin:12px 0}
.av-opt{cursor:pointer;border:2px solid transparent;border-radius:50%;padding:0;background:transparent}
.av-opt:hover{background:transparent}
.av-opt.sel{border-color:var(--accent)}
pre.logview{background:var(--inset);border:1px solid var(--border);border-radius:6px;padding:12px;font-family:ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;font-size:12px;line-height:1.55;max-height:420px;overflow:auto;white-space:pre-wrap;word-break:break-all;margin:0}
#toast{position:fixed;top:16px;left:50%;transform:translateX(-50%);z-index:99;background:var(--surface);color:var(--text);border:1px solid var(--border);border-radius:8px;padding:8px 16px;font-size:14px;display:none;box-shadow:0 8px 24px rgba(0,0,0,.18)}
#toast.ok{color:var(--ok);border-color:var(--ok)}
#toast.err{color:var(--err);border-color:var(--err)}
#menu-btn{display:none}
.sb-overlay{display:none}
a{color:var(--link)}.wrap{max-width:1240px;margin:0 auto;padding:0 24px 24px}
.card{background:var(--surface);border:1px solid var(--border);border-radius:var(--radius);box-shadow:var(--shadow);padding:24px;margin-bottom:16px}
h1{font-size:20px;font-weight:600;margin:0 0 16px}h2{font-size:16px;font-weight:600;margin:0 0 12px}
input,select{width:min(420px,100%);min-height:36px;padding:6px 12px;margin:4px 0 12px;background:var(--surface);border:1px solid var(--border);border-radius:6px;color:var(--text);font-size:14px}
select{width:auto;min-width:160px;max-width:100%}
input[type="number"]{width:120px}
#set-host,#set-api{width:min(320px,100%)}#set-mirror{width:min(360px,100%)}
/* Name and input on one row (settings page + manual-config card);
   inputs sized to content, wrap under the label on narrow screens. */
.field-row{display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin:4px 0 12px}
.field-row label{flex:0 1 auto;min-width:0;overflow-wrap:anywhere}
/* Server settings as a hairline-divided list: label left, input
   right-aligned so the three inputs share one right edge. Switch
   items (.set-item, note included) get the same divider rhythm. */
.set-row{justify-content:space-between;margin:0;padding:12px 0;border-bottom:1px solid var(--border)}
.set-row label{flex:1 1 auto}
.set-item{padding:12px 0;border-bottom:1px solid var(--border)}
.set-item .muted{margin:4px 0 0}
@media (max-width:640px){.field-row:not(.cfg-row) label{flex:1 1 100%}}
.field-row input{margin:0}
.cfg-row label{width:104px}
.cfg-row input{field-sizing:content;width:auto;min-width:16ch;max-width:100%}
.dl input{width:auto}
input:not([type="checkbox"]):focus,select:focus{border-color:var(--accent);box-shadow:0 0 0 3px var(--accent-soft);outline:none}
label{display:block;font-size:14px}
.req::after{content:" *";color:var(--err)}
label:has(>input[type="checkbox"]){font-size:14px}
button{min-height:36px;background:var(--accent);color:#fff;border:0;border-radius:6px;padding:6px 16px;cursor:pointer;font-size:14px;line-height:20px;white-space:nowrap;flex-shrink:0}
button:hover{background:var(--accent-hover)}button.danger{background:var(--danger)}button.danger:hover{background:var(--danger-hover)}button.ghost{background:var(--surface);border:1px solid var(--border);color:var(--text)}
button.ghost:hover{background:var(--surface-2)}
button:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
button:disabled{opacity:.45;cursor:not-allowed}
table{width:100%;border-collapse:separate;border-spacing:0;font-size:14px}td,th{padding:8px;border-bottom:1px solid var(--border);border-right:1px solid var(--border);text-align:center;vertical-align:middle}td:last-child,th:last-child{border-right:0}th{font-size:12px;font-weight:500}
tbody tr:nth-child(even) td,tbody tr:nth-child(even) th{background:var(--surface-2)}
tbody tr:hover td,tbody tr:hover th{background:var(--accent-soft)}
/* text-align centers inline cell content (text, .pill, .os-chip,
   .badge, .avatar + name, button groups); the one block-level flex
   structure inside a cell — the generated-client download link row
   (.dl) — centers as a group instead, with its input no longer
   stretching to fill the cell. Scoped to .table-wrapper so .dl rows
   outside tables (config card, link banners) keep full-width inputs. */
.table-wrapper td .dl{justify-content:center}
.table-wrapper td .dl input{flex:0 1 220px}
.err{color:var(--err)}.ok{color:var(--ok)}.err:empty,.ok:empty{display:none}.muted{color:var(--muted);font-size:12px}
.center{max-width:380px;margin:12vh auto}
.row{display:flex;gap:16px;flex-wrap:wrap}.row .card{flex:1;min-width:240px}
.stat{font-size:24px;font-weight:600;letter-spacing:-0.01em}
.stat-sub{font-size:12px;color:var(--text-3);margin-top:2px}
.stat-card{cursor:pointer}.stat-card:hover{background:var(--hover)}
.stat-unit{font-size:12px;color:var(--muted);font-weight:400;margin-left:4px}
/* Overview statistics card per the AntD admin standard
   (antd-tailwind-admin-design/DESIGN.md): ContentSurface card
   (container bg, borderSecondary hairline, radius 8, border not
   shadow), Card head/body with 24px padding, spacing on the
   8-grid tokens (4/16/24). Body: one 30-day daily bar chart per
   metric (hand-written SVG, no chart library). The range labels
   under each chart are buttons: clicking one redraws that chart
   for the range and only then shows its total in the head; the
   default state shows the 30-day chart with no totals. Daily
   bars avoid implying the nested windows are disjoint. */
.card.ov-stats-card{border-color:var(--border-2);box-shadow:none;padding:0}
.ov-stats-head{padding:16px 24px;border-bottom:1px solid var(--border-2)}
.ov-stats-head h2{margin:0}
.ov-stats-body{padding:24px}
.ov-stats-grid{position:relative;display:grid;grid-template-columns:1fr 1fr;gap:24px 32px}
/* Cross divider between the four charts: hairlines centered in the
   grid gaps, so each line keeps clear space from chart content. */
.ov-stats-grid::before{content:"";position:absolute;top:0;bottom:0;left:50%;width:1px;background:var(--border-2)}
.ov-stats-grid::after{content:"";position:absolute;left:0;right:0;top:50%;height:1px;background:var(--border-2)}
.ov-chart-head{display:flex;align-items:baseline;justify-content:space-between;margin-bottom:8px;min-height:28px}
.ov-chart-head h3{font-size:14px;font-weight:600;margin:0}
.ov-chart-today{font-size:20px;font-weight:600;line-height:1.4;font-variant-numeric:tabular-nums}
.ov-chart-today-label{font-size:12px;color:var(--text-3);margin-inline-end:6px}
.ov-chart-svg{display:block;width:100%;height:72px}
.ov-chart-wrap{position:relative}
/* Hover tooltip card (reference: column highlight band + white
   rounded card, date line, dot + metric name, value right).
   Absolutely positioned inside the chart wrap; JS flips it to the
   other side of the column near the edges so it never leaves the
   card. Dark theme rides the elevated layer + border. */
.ov-band{fill:var(--accent-soft);opacity:0;pointer-events:none}
.ov-band.on{opacity:.6}
.ov-hit{cursor:pointer}
.ov-hit:focus{outline:none}
.ov-chart-tip{position:absolute;top:2px;z-index:5;min-width:140px;padding:10px 12px;background:var(--elevated);border:1px solid var(--border-2);border-radius:8px;box-shadow:0 8px 24px rgba(19,24,32,.14);pointer-events:none;opacity:0;visibility:hidden}
.ov-chart-tip.show{opacity:1;visibility:visible}
.ov-tip-date{font-size:12px;color:var(--text-3);margin-bottom:4px;white-space:nowrap}
.ov-tip-row{display:flex;align-items:center;gap:6px}
.ov-tip-dot{width:8px;height:8px;border-radius:50%;flex:none}
.ov-tip-name{font-size:13px;color:var(--text-2);white-space:nowrap}
.ov-tip-val{margin-inline-start:auto;padding-inline-start:18px;font-size:14px;font-weight:600;font-variant-numeric:tabular-nums;white-space:nowrap}
/* Bar grow-in (motion guide: animate transform/opacity on the
   compositor, opt in under no-preference so reduced-motion users
   get the static final state). */
@media (prefers-reduced-motion:no-preference){
.ov-bar{transform-box:fill-box;transform-origin:50% 100%;animation:ov-bar-grow .5s ease-out backwards}
.ov-chart-tip{transition:opacity .15s ease-out,visibility .15s}
.ov-band{transition:opacity .15s ease-out}
@keyframes ov-bar-grow{from{transform:scaleY(0)}}
}
.ov-chart-axis{display:flex;justify-content:space-between;font-size:12px;color:var(--text-3);margin-top:4px;font-variant-numeric:tabular-nums}
.ov-range{display:flex;flex-wrap:wrap;justify-content:space-between;gap:4px;margin-top:8px}
.ov-range button{min-height:28px;padding:2px 10px;font-size:12px;line-height:18px;border-radius:999px;background:transparent;border:1px solid transparent;color:var(--text-3)}
.ov-range button:hover{background:var(--surface-2);color:var(--text)}
.ov-range button.active{background:var(--accent-soft);color:var(--accent-text);font-weight:600}
@media (max-width:700px){.ov-stats-grid{grid-template-columns:1fr}.ov-stats-grid::before,.ov-stats-grid::after{display:none}.ov-stats-grid>div:not(:first-child){border-top:1px solid var(--border-2);margin-top:-12px;padding-top:12px}}
@media (max-width:640px){.ov-stats-head{padding:16px}.ov-stats-body{padding:16px}}
.stat-card:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
nav{display:flex;gap:8px;flex-wrap:wrap;margin-bottom:16px}
nav button{background:var(--surface-2);border:1px solid var(--border)}nav button.active{background:var(--accent-soft);border-color:transparent;color:var(--accent-text)}
section{display:none}section.active{display:block}
.dl{display:flex;gap:8px;align-items:center}.dl input{margin:0;min-width:0;flex:1}
table.gent{table-layout:fixed}
td.fname{word-break:break-all;font-family:ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;font-size:12px;line-height:1.5}
.mono{font-family:ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;font-size:12px}
td.nowrap{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
/* v43: responsive tables (modern-web-guidance responsive-table +
   single-line-overflow guides). Every console table sits in a
   .table-wrapper: a scroll container, keyboard-focusable via
   tabindex=0, that is also the container-query scope. Headers stick
   while scrolling; under 600px the table becomes stacked cards with
   labels injected from --label-N variables (set per table in JS).
   Long cells truncate with an ellipsis; the full text stays in the
   DOM, shows via the title attribute on hover, and on narrow (touch)
   screens the stacked layout shows it in full — the wrapper's
   horizontal scroll is the other route to content that does not fit.
   v44: a truncated cell also expands in place on click/tap (or
   Enter/Space when focused), wrapping within its fixed column. */
.table-wrapper{overflow:auto;max-inline-size:100%;max-block-size:min(500px,80vh);container-type:inline-size}
@media (max-width:900px){.table-wrapper{max-block-size:none}}
.table-wrapper table{table-layout:fixed}
thead{position:sticky;inset-block-start:0;z-index:1}
thead th{position:sticky;inset-block-start:0;background:var(--thead)}
tbody th{position:sticky;inset-inline-start:0;background:var(--surface)}
td.trunc{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
/* v44: click/tap a truncated cell to expand it in place. The table
   layout is fixed, so the column width does not move; the text only
   wraps within its own column and the row grows taller. */
td.trunc.expanded{white-space:normal;overflow:visible;text-overflow:clip;overflow-wrap:anywhere}
td.trunc.expanded .os-chip{white-space:normal;overflow-wrap:anywhere}
td.trunc[tabindex]{cursor:pointer}
td.trunc:focus-visible{outline:2px solid var(--accent);outline-offset:-2px}
.table-wrapper table.kv td{overflow-wrap:anywhere}
@container (width < 600px){
.table-wrapper table{min-width:0!important}
.table-wrapper table,.table-wrapper thead,.table-wrapper tbody,.table-wrapper tr,.table-wrapper th,.table-wrapper td{display:block}
.table-wrapper thead{display:none}
.table-wrapper td::before{font-size:12px}
.table-wrapper tr{margin-block-end:1.5rem;border:1px solid var(--border)}
.table-wrapper tbody th{position:sticky;inset-block-start:0;z-index:2;background:var(--thead)}
.table-wrapper td.trunc,.table-wrapper td.nowrap{white-space:normal;overflow:visible;text-overflow:clip}
.table-wrapper td,.table-wrapper th{border-right:0;text-align:left}
.table-wrapper td .dl{justify-content:flex-start}
.table-wrapper td .dl input{flex:1}
.table-wrapper tbody tr:nth-child(even) td,.table-wrapper tbody tr:hover td{background:transparent}
.table-wrapper tbody tr.srch-hit td{background:var(--accent-soft)}
.table-wrapper td.trunc .os-chip{white-space:normal;overflow-wrap:anywhere}
.table-wrapper td:nth-child(1)::before{content:var(--label-1) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(2)::before{content:var(--label-2) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(3)::before{content:var(--label-3) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(4)::before{content:var(--label-4) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(5)::before{content:var(--label-5) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(6)::before{content:var(--label-6) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(7)::before{content:var(--label-7) ": ";font-weight:500;color:var(--muted)}
.table-wrapper td:nth-child(8)::before{content:var(--label-8) ": ";font-weight:500;color:var(--muted)}
#dev-list td:nth-child(4),#dev-list td:nth-child(5),#dev-list td:nth-child(6),#dev-list td:nth-child(8){display:none}
#dev-list .table-wrapper.show-all td:nth-child(4),#dev-list .table-wrapper.show-all td:nth-child(5),#dev-list .table-wrapper.show-all td:nth-child(6),#dev-list .table-wrapper.show-all td:nth-child(8){display:block}
}
code{background:var(--inset);padding:2px 6px;border-radius:4px;font-family:ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;font-size:12px}
.cap{display:flex;gap:8px;align-items:center}.cap img{height:36px;width:auto;border:1px solid var(--border);border-radius:6px;background:var(--surface-2);display:block}.cap input{margin:0}
.capbtn{background:transparent;border:0;padding:0;cursor:pointer}.capbtn:hover{background:transparent}
.capq{font-size:16px;font-weight:500;white-space:nowrap}
.linkbtn{background:none;border:0;color:var(--link);padding:0;font-size:14px;cursor:pointer;text-decoration:underline}.linkbtn:hover{background:none}
.linkbtn.danger{background:none;color:var(--danger)}.linkbtn.danger:hover{background:none}
#user-list .linkbtn{margin:0 7px;font-size:14px;min-height:32px}
#dev-list .linkbtn{font-size:14px;min-height:32px}
.table-wrapper .linkbtn{font-size:14px;min-height:32px;margin:0 7px}
.changelog{white-space:pre-wrap;word-break:break-word;max-height:280px;overflow-y:auto;background:var(--inset);border:1px solid var(--border);border-radius:6px;padding:12px;font-size:12px;line-height:1.6}
.langrow{display:flex;gap:6px;justify-content:flex-end;margin-bottom:12px}
.langbtn{min-height:32px;padding:4px 8px;background:transparent;border:1px solid transparent;color:var(--text-2)}
.langbtn:hover{background:var(--hover)}
button.langbtn.active{background:var(--accent-soft);border-color:transparent;color:var(--accent-text)}
.badge{display:inline-block;background:var(--badge-bg);color:var(--accent-text);border-radius:999px;padding:1px 8px;font-size:12px;margin-left:6px;white-space:nowrap}
.sb-foot{padding:12px 16px;border-top:1px solid var(--border);font-size:12px;color:var(--text-3)}
.sb-foot a{color:var(--text-2)}
.sidebar.collapsed .sb-foot{display:none}
/* v46: sidebar layout (modern-web-guidance navigation-drawer guide,
   sidebar variant: the same element is a persistent sidebar on wide
   screens and an icon rail on narrower ones; responsive-design guide:
   dynamic viewport units for the full-height sidebar). */
.layout{display:flex;min-height:100vh}
.sidebar{width:250px;flex-shrink:0;position:sticky;top:0;height:100vh;height:100dvh;display:flex;flex-direction:column;background:var(--surface);border-inline-end:1px solid var(--border)}
.sb-brand{display:flex;align-items:center;gap:10px;padding:16px 16px 12px}
.sb-logo{flex-shrink:0;width:28px;height:28px;border-radius:6px;display:block}
.topbar-logo{flex-shrink:0;width:24px;height:24px;border-radius:4px;display:block}
.auth-brand{display:flex;align-items:center;gap:10px}
.auth-logo{flex-shrink:0;width:30px;height:30px;border-radius:6px;display:block}
.sb-brand h1{font-size:16px;margin:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.sidebar nav{flex:1;overflow-y:auto;display:flex;flex-direction:column;gap:2px;padding:4px 8px;margin:0}
.nav-group-label{padding:12px 12px 4px;font-size:12px;color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.sidebar nav button{display:flex;align-items:center;gap:8px;min-height:36px;width:100%;text-align:left;background:transparent;border:1px solid transparent;border-radius:6px;padding:7px 12px;color:var(--text);font-size:14px;font-weight:500;line-height:20px}
.sidebar nav button:hover{background:var(--hover)}
.sidebar nav button.active{background:var(--accent-soft);border-color:transparent;color:var(--accent-text)}
.sidebar nav button.active:hover{background:var(--accent-soft)}
.nav-ic{flex-shrink:0;width:16px;height:16px}
.nav-parent .nav-caret{margin-inline-start:auto;transition:transform .15s}
.nav-parent.open .nav-caret{transform:rotate(90deg)}
.nav-sub{display:none;flex-direction:column;gap:2px}
.nav-sub.open{display:flex}
.sidebar nav button.nav-subitem{padding-inline-start:36px;min-height:32px;font-size:13.5px}
.sidebar.collapsed .nav-sub,.sidebar.collapsed .nav-caret{display:none}
.ntf-app-head{display:flex;align-items:center;gap:10px}
.ntf-app-head h2{margin:0;flex:1}
.ntf-app-body{margin-top:12px}
.ntf-app.off .ntf-app-body{display:none}
.ntf-app.master-off .ntf-app-switch{opacity:.45}

.nav-ic svg{width:16px;height:16px;display:block}
.nav-label{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.sb-collapse{margin:8px;border:1px solid var(--border);background:var(--surface-2);border-radius:6px;padding:8px;min-height:36px;cursor:pointer;color:var(--text)}
.sb-collapse:hover{background:var(--accent-soft)}
.sidebar.collapsed{width:60px}
.sidebar.collapsed .sb-brand h1,.sidebar.collapsed .nav-label,.sidebar.collapsed .nav-group-label{display:none}
.sidebar.collapsed .sb-brand{justify-content:center;padding:16px 0 12px}
.sidebar.collapsed nav button{justify-content:center;padding:8px 0}
.main{flex:1;min-width:0}
/* Preview-style topbar: full-bleed sticky bar over the page
   background, translucent with a backdrop blur (not a solid strip). */
.topbar{display:flex;align-items:center;gap:8px;flex-wrap:wrap;position:sticky;top:0;z-index:30;background:var(--topbar-bg);backdrop-filter:blur(10px);-webkit-backdrop-filter:blur(10px);border-bottom:1px solid var(--border);margin:0 -24px 16px;padding:12px 24px}
.topbar-title{font-size:20px;font-weight:600;margin-inline-end:auto;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
/* No bold anywhere: weights cap at 600 (headings/stats), with
   emphasis elements included so JS-rendered markup follows too. */
b,strong{font-weight:600}
/* Topbar icon buttons (theme cycle, language toggle): the current
   state is carried by the icon + title/aria-label, not text. */
.iconbtn{display:inline-flex;align-items:center;justify-content:center;width:36px;height:36px;min-height:36px;padding:0}
.iconbtn svg{width:18px;height:18px;display:block}
/* Topbar user menu: the avatar + username chip opens a dropdown
   holding the avatar / change-password / logout entries. */
.user-menu-wrap{position:relative}
.user-chip{display:inline-flex;align-items:center;gap:8px;background:transparent;border:1px solid transparent;border-radius:6px;padding:2px 8px 2px 2px;min-height:36px;color:var(--text)}
.user-chip:hover{background:var(--surface-2)}
.user-chip .caret{flex-shrink:0;color:var(--text-3)}
.user-menu{position:absolute;inset-inline-end:0;top:calc(100% + 6px);min-width:160px;background:var(--elevated);border:1px solid var(--border);border-radius:8px;box-shadow:0 10px 30px rgba(0,0,0,.16);padding:6px;z-index:50}
.user-menu button{display:flex;align-items:center;gap:8px;width:100%;text-align:left;background:transparent;border:0;border-radius:6px;padding:8px 12px;min-height:36px;color:var(--text);font-size:14px}
.user-menu button:hover{background:var(--surface-2)}
.user-menu button svg{width:16px;height:16px;flex-shrink:0}
.user-menu button.danger{color:var(--danger)}
.user-menu{min-width:212px}
.um-head{display:flex;align-items:center;gap:10px;padding:8px 10px 10px;border-bottom:1px solid var(--border);margin-bottom:6px}
.um-name{font-size:14px;font-weight:500;line-height:1.35;white-space:nowrap}
.um-sub{font-size:12px;color:var(--text-3);line-height:1.35;white-space:nowrap}
/* Topbar search: input with a results dropdown (devices + users). */
.search-wrap{position:relative}
.search-wrap input{width:230px;margin:0;padding-inline-start:32px;background:var(--surface)}
.search-ic{position:absolute;inset-inline-start:9px;top:50%;transform:translateY(-50%);color:var(--text-3);display:inline-flex;pointer-events:none}
.search-ic svg{width:15px;height:15px;display:block}
.search-results{position:absolute;inset-inline-end:0;top:calc(100% + 6px);width:320px;max-width:86vw;max-height:60vh;overflow:auto;background:var(--elevated);border:1px solid var(--border);border-radius:8px;box-shadow:0 10px 30px rgba(0,0,0,.16);padding:6px;z-index:50}
.srch-group{padding:8px 12px 4px;font-size:12px;color:var(--text-3)}
.srch-item{display:block;width:100%;text-align:left;background:transparent;border:0;border-radius:6px;padding:8px 12px;min-height:36px;color:var(--text);font-size:14px;cursor:pointer}
.srch-item:hover{background:var(--surface-2)}
.srch-item.active{background:var(--surface-2)}
.srch-item .sub{display:block;font-size:12px;color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.srch-empty{padding:8px 12px;font-size:12px;color:var(--text-3)}
tbody tr.srch-hit td{background:var(--accent-soft)}
/* Overview stat cards: soft tinted icon block (preview language). */
.stat-ic{width:40px;height:40px;border-radius:8px;display:flex;align-items:center;justify-content:center;margin-bottom:10px}
.stat-ic svg{width:20px;height:20px;display:block}
.ic-blue{background:var(--stat-blue-bg);color:var(--stat-blue)}
.ic-green{background:var(--stat-green-bg);color:var(--stat-green)}
.ic-orange{background:var(--stat-orange-bg);color:var(--stat-orange)}
/* Under 1080px the sidebar is an icon rail by CSS (same look as
   .collapsed, so the two rule sets must stay in sync) and the
   collapse toggle is hidden; the rail keeps every nav entry one
   tap away on phones instead of hiding it behind a hamburger. */
@media (max-width:1080px){
.sidebar{width:60px}
.sidebar .sb-brand h1,.sidebar .nav-label,.sidebar .nav-group-label{display:none}
.sidebar .sb-brand{justify-content:center;padding:16px 0 12px}
.sidebar nav button{justify-content:center;padding:8px 0}
.sb-collapse{display:none}
}
@media (max-width:599px){
#who{display:none}
.search-wrap{order:10;flex-basis:100%}
.search-wrap input{width:100%}
button#dev-details-toggle{display:inline-block}
/* Phone: the sidebar becomes a drawer (navigation-drawer guide):
   off-canvas until the topbar menu button opens it, with a scrim. */
.sidebar{position:fixed;inset-inline-start:0;top:0;z-index:40;width:250px;transform:translateX(-105%);transition:transform .2s ease}
.sidebar .sb-brand h1,.sidebar .nav-label,.sidebar .nav-group-label{display:block}
.sidebar .sb-brand{justify-content:flex-start;padding:16px 16px 12px}
.sidebar nav button{justify-content:flex-start;padding:8px 12px}
.sidebar.open{transform:none;box-shadow:0 0 40px rgba(0,0,0,.45)}
.sb-overlay{display:none;position:fixed;inset:0;background:rgba(0,0,0,.45);z-index:39}
.sb-overlay.show{display:block}
#menu-btn{display:inline-flex}
}
@media (max-width:640px){
.stat{font-size:20px}
.wrap{padding:0 16px 16px}
.card{padding:16px}
.topbar{margin:0 -16px 16px;padding:12px 16px}
.set-savebar{top:116px}
button,input,select{min-height:40px}
.sidebar nav button{min-height:40px}
.switch-row{min-height:40px}
.cap img{height:40px}
}
/* Toggle switches (preview spec 46x27): every checkbox in the
   console renders as a switch; the underlying control stays a
   native checkbox so bulk-save semantics and keyboard use hold. */
input[type="checkbox"]{min-height:0;appearance:none;-webkit-appearance:none;width:46px;height:27px;border-radius:999px;background:var(--switch-off);padding:0;margin:0;cursor:pointer;flex-shrink:0;vertical-align:middle;position:relative;transition:background .15s ease}
input[type="checkbox"]::after{content:"";position:absolute;top:3px;left:3px;width:21px;height:21px;border-radius:50%;background:#fff;box-shadow:0 1px 3px rgba(0,0,0,.25);transition:transform .15s ease}
input[type="checkbox"]:checked{background:var(--accent)}
input[type="checkbox"]:checked::after{transform:translateX(19px)}
input[type="checkbox"]:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
input[type="checkbox"]:disabled{opacity:.5;cursor:default}
input.dev-check{appearance:auto;-webkit-appearance:auto;width:16px;height:16px;border-radius:0;background:none;accent-color:var(--accent)}
input.dev-check::after{content:none}
.switch-row{display:flex;align-items:center;gap:8px;min-height:36px;cursor:pointer}
dialog{border:1px solid var(--border);border-radius:8px;background:var(--elevated);color:var(--text);padding:24px}
dialog:modal{overscroll-behavior:contain}
dialog::backdrop{overflow:hidden;overscroll-behavior:contain}
.set-duo{display:grid;grid-template-columns:1fr 1fr;gap:16px;align-items:stretch}
.set-duo>.card{display:flex;flex-direction:column}
.set-duo>.card>button{align-self:flex-start}
#mfa-qr{display:block;margin:8px 0}
.card-spacer{flex:1}
#tpl-ver{width:calc(8ch + 24px)}
.ports-badges{display:flex;flex-wrap:wrap;gap:8px;margin:0}
.port-badge{display:inline-flex;gap:6px;align-items:center;background:var(--surface-2);border:1px solid var(--border);border-radius:999px;padding:4px 12px;font-size:12px;color:var(--text-2)}
.port-badge b{color:var(--text)}
.lock-note{background:var(--accent-soft);color:var(--text);border-radius:6px;padding:12px 16px;font-size:14px;margin:0 0 16px}
.lock-grid{display:grid;grid-template-columns:1fr 1fr;gap:16px}
.lock-rows{grid-template-columns:1fr}
input:disabled,select:disabled,textarea:disabled{opacity:.45;background:var(--surface-2);cursor:not-allowed}
textarea{width:min(420px,100%);min-height:36px;padding:6px 12px;margin:4px 0 12px;background:var(--surface);border:1px solid var(--border);border-radius:6px;color:var(--text);font-size:14px;font-family:inherit}
.lock-sub{border:1px solid var(--border);border-radius:8px;padding:16px}
.lock-sub-head{display:flex;align-items:center;gap:8px;margin-bottom:6px}
.lock-sub-head h3{font-size:14px;font-weight:600;margin:0}
.lock-sub-head .switch-row{margin-left:auto;min-height:27px}
.lock-fields{display:grid;grid-template-columns:1fr 1fr;gap:0 16px}
.lock-common{display:grid;grid-template-columns:2fr 1fr 1fr;gap:0 16px;margin-top:14px}
.badge-priority{background:color-mix(in srgb,var(--err) 12%,transparent);color:var(--err)}
.badge-fallback{background:var(--warn-bg);color:var(--warn)}
/* Profile page type scale aligned with the global hierarchy
   (weights capped at 600, no bold): card titles 16px/600, account
   name 18px/600, labels 13px/500 in text-2, status 14px/500,
   buttons 14px/500 at 40px height, radius 14 cards. */
.profile-col label{font-weight:500;color:var(--text-2)}
.profile-col input{max-width:420px;font-size:14px}
.profile-col button{font-weight:500}
.profile-col .err:empty,.profile-col .ok:empty{display:none}
.pwd-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(260px,300px));gap:0 20px}
.account-card{display:flex;align-items:center;gap:16px}
.account-meta{flex:1;min-width:0}
.account-name{font-size:16px;font-weight:600;line-height:1.35;letter-spacing:-0.01em}
#profile-role{font-size:12px}
.mfa-setup-grid{display:grid;grid-template-columns:auto 1fr;gap:20px;align-items:start;margin-top:8px}
.mfa-setup-grid #mfa-qr{margin:0}
#pwd-card input,#mfa-pwd{width:min(300px,100%)}
#mfa-enable-code,#mfa-manage-code{width:min(220px,100%)}
.mfa-fields .dl{width:fit-content;max-width:100%}
#mfa-secret{flex:none;width:min(340px,100%);max-width:calc(100vw - 340px)}
.mfa-row{display:flex;align-items:center;gap:12px}
#mfa-status,#pwd-status{flex:1;font-size:14px;font-weight:500}
.profile-col .linkbtn{font-size:14px;font-weight:500}
#mfa-codes{max-width:420px}
@media (max-width:880px){.set-duo,.lock-grid{grid-template-columns:1fr}.lock-common{grid-template-columns:1fr}}
@media (max-width:640px){.mfa-setup-grid{grid-template-columns:1fr}}
.set-savebar{position:sticky;top:68px;z-index:5;display:none;align-items:center;gap:10px;justify-content:space-between;background:var(--surface);border:1px solid var(--border);border-radius:6px;padding:8px 12px;margin-bottom:16px}
#set-dirty{font-size:12px;color:var(--text-2)}
.set-savebar.dirty{display:flex}
#dev-details-toggle{display:none}
.dev-stale{color:var(--warn);font-size:12px}
/* Device status pill + OS chip (preview table language). */
.pill{display:inline-flex;align-items:center;padding:2px 10px;border-radius:999px;font-size:12px;line-height:1.5;white-space:nowrap}
.pill.on{background:var(--ok-bg);color:var(--ok)}
.pill.warn{background:var(--warn-bg);color:var(--warn)}
.pill.off{background:var(--surface-2);color:var(--text-2)}
.pill.err{background:color-mix(in srgb,var(--err) 12%,transparent);color:var(--err)}
.os-chip{display:inline-block;background:var(--surface-2);color:var(--text-2);border-radius:4px;padding:1px 8px;font-size:12px;white-space:nowrap;vertical-align:middle}
.kv-grid{display:grid;grid-template-columns:1fr 1fr;border:1px solid var(--border);border-radius:8px;overflow:hidden}
.kv-item{display:grid;grid-template-columns:128px 1fr;border-bottom:1px solid var(--border)}
.kv-item:nth-last-child(-n+2){border-bottom:0}
.kv-k{background:var(--surface-2);color:var(--text-2);padding:8px 12px;font-size:12px;display:flex;align-items:center}
.kv-v{padding:8px 12px;overflow-wrap:anywhere;display:flex;align-items:center;gap:6px;flex-wrap:wrap}
@media (max-width:640px){.kv-grid{grid-template-columns:1fr}.kv-item{border-bottom:1px solid var(--border)}.kv-item:last-child{border-bottom:0}}
.pager{display:flex;align-items:center;gap:12px;margin-top:16px}
.link-row{display:flex;align-items:center;gap:12px;padding:8px 0;border-bottom:1px solid var(--border)}
.link-row:last-child{border-bottom:0}
.link-k{color:var(--text-2);flex:0 0 128px}
.link-row .pill{white-space:normal}
@media (max-width:640px){.link-k{flex-basis:88px}}
.prog{background:var(--surface-2);border:1px solid var(--border);border-radius:6px;height:14px;overflow:hidden}
.prog-bar{height:100%;width:0%;background:var(--accent);transition:width .5s}
@media (max-width:640px){.cfg-row{flex-wrap:nowrap}.cfg-row label{width:88px;flex-shrink:0}.cfg-row input{min-width:0;flex:1}}
.filter-row{display:flex;flex-wrap:wrap;align-items:center;gap:8px}
.filter-row label{display:inline}
.filter-row input,.filter-row select{margin:0}
.aud-tab.active{background:var(--accent-soft);color:var(--accent-text);border-color:transparent}
dialog::backdrop{background:rgba(10,14,20,.45)}
"#;

// Shared i18n dictionary + helpers, injected into every page by page().
// Placeholders {n} / {v} are replaced by the caller with .replace().
// NOTE: never introduce a double-quote immediately followed by a hash
// in here: it would terminate the Rust raw string. JS strings use
// single quotes and contain no ASCII apostrophes.
const I18N_JS: &str = r#"<script>
const I18N={zh:{
'app.title':'VantDesk 服务控制台','app.logout':'退出登录','app.loading':'加载中…',
'search.ph':'搜索设备 / 用户 / IP','search.devices':'设备','search.users':'用户','search.empty':'无结果',
'app.load_failed':'加载失败','app.colon':'：','app.period':'。','app.retry':'重试',
'app.po':'（','app.pc':'）',
'app.unknown_err':'未知错误','app.network_err':'网络错误，请重试','app.op_failed':'操作失败',
'app.failed':'失败','app.copy':'复制','app.copied':'已复制','app.copy_failed':'复制失败',
'app.download':'下载','app.delete':'删除','app.cancel':'取消','app.close':'关闭','app.confirm':'请确认',
'app.load_fail_refresh':'加载失败，请检查网络后刷新页面','app.who_admin':'（管理员）','app.total':'共 {t} 条',
'auth.username':'用户名','auth.password':'密码','auth.password_min':'密码（至少 6 位）',
'auth.captcha':'图形验证码','auth.cap_img_ph':'输入图片中的字符','auth.cap_text_ph':'输入计算结果',
'auth.cap_refresh':'点击刷新图形验证码','auth.cap_aria':'刷新图形验证码','auth.cap_alt':'图形验证码','auth.cap_loading':'加载中…',
'auth.cap_load_fail':'加载失败，请重试','auth.cap_to_text':'看不清？改用文字题',
'auth.cap_to_img':'改用图形验证码','auth.signin':'登录','auth.signup':'注册',
'auth.signin_fail':'登录失败','auth.signup_fail':'注册失败','auth.signup_title':'注册账号',
'auth.no_account':'没有账号？','auth.first_admin':'（首个注册用户自动成为管理员）',
'auth.has_account':'已有账号？','auth.network_err':'网络错误，请检查连接后重试',
'auth.login_page_title':'登录 - VantDesk 服务控制台','auth.register_page_title':'注册 - VantDesk 服务控制台',
'auth.oidc_title':'登录 RustDesk','auth.oidc_desc':'使用你的账号登录，登录后请返回 RustDesk 客户端。','auth.oidc_device':'设备',
'auth.sso_btn':'使用 SSO 登录','usr.source':'来源','usr.src_local':'本地','usr.src_oidc':'OIDC','usr.src_ldap':'LDAP',
'ntf.title':'消息推送','ntf.enabled':'启用推送','ntf.ev_login':'登录事件','ntf.ev_device':'设备上线/下线','ntf.ev_new':'新设备','ntf.serverchan':'Server酱 SendKey','ntf.dingtalk_url':'钉钉机器人 Webhook','ntf.dingtalk_secret':'钉钉加签密钥（可空）','ntf.feishu_url':'飞书机器人 Webhook','ntf.feishu_secret':'飞书签名密钥（可空）','ntf.wecom_url':'企业微信群机器人 Webhook','ntf.wecom_corp':'企业微信 CorpID','ntf.wecom_agent':'企业微信应用 AgentID','ntf.wecom_secret':'企业微信应用 Secret','ntf.wecom_touser':'企业微信接收人（空=@all）','ntf.mp_appid':'公众号 AppID','ntf.mp_secret':'公众号 AppSecret','ntf.mp_template':'公众号模板 ID','ntf.mp_openid':'公众号接收人 OpenID','ntf.test':'测试发送','ntf.testing':'发送中…','ntf.test_ok':'测试推送已发送','ntf.test_fail':'测试推送失败：',
'sso.title':'SSO 登录','sso.oidc':'OIDC','sso.ldap':'LDAP / AD','sso.enabled':'启用','sso.auto_create':'首次登录自动建号',
'sso.issuer':'Issuer 地址','sso.client_id':'Client ID','sso.client_secret':'Client Secret','sso.secret_set':'已设置，留空不改',
'sso.scopes':'Scopes','sso.username_claim':'用户名字段','sso.admin_claim':'管理员组字段','sso.admin_value':'管理员组值',
'sso.callback':'回调地址','sso.host':'服务器地址','sso.port':'端口','sso.encryption':'加密方式','sso.enc_none':'明文','sso.enc_starttls':'StartTLS','sso.enc_ldaps':'LDAPS',
'sso.bind_dn':'绑定 DN','sso.bind_password':'绑定密码','sso.base_dn':'用户 Base DN','sso.filter':'用户过滤器','sso.username_attr':'用户名字段','sso.group_attr':'组字段','sso.admin_group':'管理员组 DN','sso.group_map':'AD 组映射（一行一条：组DN = 用户组名）',
'auth.oidc_ok_title':'登录成功','auth.oidc_ok_desc':'请返回 RustDesk 客户端，登录状态会自动完成。可以关闭此页面。',
'pwd.title':'修改密码','pwd.old':'旧密码','pwd.new':'新密码','pwd.confirm':'确认新密码',
'pwd.old_ph':'当前使用的密码','pwd.new_ph':'请输入新密码','pwd.confirm_ph':'再次输入新密码',
'pwd.submit':'确认修改','pwd.open':'修改','pwd.collapse':'收起','pwd.ok':'密码已修改。其他设备上的登录已失效，请用新密码重新登录。',
'pwd.mismatch':'两次输入的新密码不一致','pwd.empty_old':'请输入旧密码','pwd.short':'新密码至少 6 位',
'mfa.title':'双重验证','mfa.on':'已开启','mfa.off':'未开启','mfa.enable':'开启','mfa.disable':'关闭',
'mfa.scan':'用验证器 App 扫码，或手动输入密钥','mfa.secret':'密钥','mfa.code':'双重验证动态码','mfa.code_ph':'6 位动态码或恢复码',
'mfa.verify_enable':'验证并开启','mfa.recovery':'恢复码','mfa.recovery_warn':'恢复码只显示一次，请妥善保存。每个恢复码只能用一次。',
'mfa.download':'下载恢复码','mfa.saved_close':'我已经保存并下载恢复码','mfa.regen':'重新生成恢复码','mfa.left':'剩余恢复码','mfa.required':'管理员已强制开启双重验证，请先绑定验证器。',
'mfa.bind':'绑定验证器','mfa.manage':'管理','mfa.collapse':'收起','mfa.set_required':'强制开启双重验证（所有用户须绑定验证器）','mfa.reset':'重置双重验证','mfa.reset_confirm':'重置 {n} 的双重验证？该用户需重新绑定。',
'link.title':'链路诊断','link.relays':'中继节点 {o}/{t} 在线','link.no_relay':'未注册中继节点，连接走本机中继或直连。',
'link.hbbr_down':'{n} 个在线节点的中继进程未运行，检查节点状态。','link.rotation':'轮询列表 {n} 条',
'link.rotation_empty':'轮询列表为空，中继分配走默认地址。','link.devices':'设备 {o}/{t} 在线',
'link.relayed':'{n} 台设备最近经中继连接，其余为直连或未连接。','link.all_relayed':'多数设备经中继连接，检查打洞与端口转发可降低延迟。','link.k_relays':'中继节点','link.k_rotation':'轮询列表','link.k_devices':'设备在线','link.k_relayed':'经中继连接','link.k_warn':'注意','link.online_n':'在线 {o} / {t}','link.entries':'{n} 条','link.devices_n':'{n} 台',
'relay.ai_prompt':'复制 AI 部署提示词','relay.ai_text':'帮我在这台机器上部署 RustDesk 中继节点：1) 下载并解压中继节点包（含 relay-agent 与 hbbr）；2) 在解压目录执行：{cmd}；3) 确认防火墙放行 TCP 21117 与 21119；4) 注册成功后告诉我节点名称，我在控制台把它加入轮询。注册链接只能用一次，不要转发。',
'log.act.mfa_enable':'开启双重验证','log.act.mfa_disable':'关闭双重验证','log.act.mfa_recovery':'重新生成恢复码','log.act.mfa_reset':'重置双重验证',
'nav.overview':'概览','nav.devices':'设备列表','nav.audit':'审计记录','nav.users':'用户列表','nav.tokens':'API key',
'nav.genclient':'生成客户端','nav.settings':'服务器配置','nav.profile':'个人配置',
'nav.collapse':'收起侧边栏',
'nav.expand':'展开侧边栏','nav.label':'主导航',
'nav.relays':'中继节点','nav.logs':'日志管理',
'nav.groups':'设备分组','nav.cfg-basic':'基本配置','nav.cfg-db':'数据库配置','nav.cfg-security':'安全配置','nav.cfg-push':'消息推送','nav.cfg-sso':'单点登录(SSO)','nav.cfg-ldap':'企业LDAP/AD配置','nav.cfg-email':'邮件配置',
'nav.usermgmt':'用户管理','nav.ugroups':'用户组','nav.perms':'权限管理','nav.devmgmt':'设备管理','nav.auditmgmt':'审计管理',
'ntf.not_enabled':'消息推送未启用','mail.alert':'邮件告警','mail.recipients':'收件人（多个逗号或换行分隔）','mail.host':'SMTP 主机','mail.port':'SMTP 端口','mail.enc_ssl':'SSL/TLS','mail.enc_starttls':'STARTTLS','mail.enc_none':'无（明文）','mail.username':'SMTP 账号','mail.password':'SMTP 密码','mail.from':'发件人','mail.clear_password':'清除已保存密码','mail.clear_confirm':'确定清除已保存的 SMTP 密码吗？保存配置后生效。','mail.enc_none_confirm':'加密方式为「无」时，SMTP 账号密码将明文传输。确定使用吗？','mail.test_ok':'测试邮件已发送','mail.test_fail':'测试邮件失败：','usr.email':'邮箱','profile.email':'绑定邮箱','profile.email_none':'未绑定','profile.email_ok':'邮箱已保存','profile.email_verified':'已验证','profile.email_unverified':'未验证','profile.email_sent':'邮箱验证码已发送到该邮箱','profile.email_code':'邮箱验证码','profile.email_verify':'验证并保存','profile.email_verify_ok':'邮箱已验证','auth.forgot':'忘记密码','auth.forgot_account':'用户名或已绑定邮箱','auth.forgot_send':'发送邮箱验证码','auth.forgot_sent':'如账号存在且已绑定邮箱，邮箱验证码已发送','auth.forgot_code':'邮箱验证码','auth.forgot_reset':'重置密码','auth.forgot_done':'密码已重置，请用新密码登录','auth.back_login':'返回登录','log.act.password_reset':'找回密码','log.act.email_update':'修改邮箱','set.console_ip':'控制台 IP','set.console_port':'控制台端口','set.console_all':'0.0.0.0（所有网卡）','set.console_local':'127.0.0.1（仅本机）','set.console_restart':'控制台地址已保存，重启服务端后生效：','set.console_arg':'控制台地址由启动参数 --console-listen 指定，界面只读','set.confirm_on':'确定开启「{n}」吗？','set.confirm_off':'确定关闭「{n}」吗？','set.confirm_enable':'确认开启','set.confirm_disable':'确认关闭','ntf.app_serverchan':'Server酱','ntf.app_dingtalk':'钉钉','ntf.app_feishu':'飞书','ntf.app_wecom_bot':'企业微信群机器人','ntf.app_wecom_app':'企业微信自建应用','ntf.app_mp':'微信公众号模板消息',
'grp.title':'设备分组','grp.strict':'严格模式（所有设备仅归属人、管理员与被授权者可连接）',
'grp.dg_title':'设备组','grp.ug_title':'用户组','grp.grant_title':'权限管理',
'grp.name':'名称','grp.note':'备注','grp.devices':'设备数','grp.grants':'授权数','grp.members':'成员',
'grp.new_dg':'新建设备组','grp.new_ug':'新建用户组','grp.rename':'改名','grp.empty':'暂无',
'grp.del_dg_confirm':'删除设备组「{n}」？组内设备变为未分组，相关授权一并删除。删除不可恢复。',
'grp.del_ug_confirm':'删除用户组「{n}」？成员关系与相关授权一并删除。删除不可恢复。',
'grp.subject':'授权对象','grp.subject_user':'用户','grp.subject_ug':'用户组','grp.to_group':'设备组',
'grp.perms':'允许的连接','grp.perm_control':'远程控制','grp.perm_file':'文件传输','grp.perm_port':'端口转发','grp.perm_terminal':'终端','grp.perm_camera':'摄像头',
'grp.add_grant':'调整权限','grp.del_grant_confirm':'删除这条授权？删除不可恢复。',
'grp.add_member':'添加成员','grp.pick_user':'选择用户','grp.pick_subject':'选择对象','grp.pick_group':'选择设备组',
'grp.need_perm':'至少勾选一种连接','grp.saved':'已保存',
'dev.group':'分组','dev.ungrouped':'未分组','dev.group_all':'全部分组','dev.move_to':'移至','dev.move':'移动','dev.selected':'已选 {n} 台',
'log.lines':'{n} 行',
'log.act.device_group_create':'新建设备组','log.act.device_group_update':'修改设备组','log.act.device_group_delete':'删除设备组',
'log.act.user_group_create':'新建用户组','log.act.user_group_update':'修改用户组','log.act.user_group_delete':'删除用户组',
'log.act.user_group_member_add':'用户组加成员','log.act.user_group_member_remove':'用户组移成员',
'log.act.grant_save':'保存授权','log.act.grant_delete':'删除授权','log.act.devices_group_move':'设备移组',
'log.act.policy_mode':'修改授权模式','log.act.policy_refuse':'拒绝未授权连接',

'theme.light':'浅色','theme.dark':'深色','theme.system':'跟随系统',
'av.title':'修改头像','av.upload':'上传图片','av.bad_image':'图片读取失败',
'log.op_title':'操作日志','log.presence_title':'设备日志','log.presence_ph':'设备 ID / 用户名','log.event':'事件','log.user_ph':'账号','log.all_actions':'全部动作','log.clear':'清空','log.clear_confirm':'清空全部操作日志？删除不可恢复。','log.empty':'暂无记录','log.time':'时间','log.ip':'来源 IP','log.action':'动作','log.detail':'详情','log.srv_title':'服务端日志','log.srv_pick':'选择要查看的日志文件',
'log.act.login_ok':'登录成功','log.act.login_fail':'登录失败','log.act.logout':'退出','log.act.change_password':'修改密码','log.act.reset_password':'重置密码','log.act.create_user':'新建用户','log.act.delete_user':'删除用户','log.act.settings_save':'修改配置','log.act.gen_client':'生成客户端','log.act.delete_gen_client':'删除生成记录','log.act.delete_token':'删除 API key','log.act.delete_relay':'删除中继节点','log.act.unlock':'解除锁定','log.act.oplog_clear':'清空操作日志','log.act.device_bind':'绑定设备','log.act.device_unbind':'解绑设备',
'lock.title':'被锁定 IP 与账号','lock.empty':'当前没有被锁定的 IP 或账号','lock.kind':'类型','lock.kind_ip':'IP','lock.kind_account':'账号','lock.key':'IP / 账号','lock.until':'到期时间','lock.level':'锁定级别','lock.unlock':'解除锁定','lock.admin_only':'权限不足！',
'lset.title':'安全配置','lset.note':'锁定顺序：优先锁定公网 IP；获取不到公网 IP 时（如来源为内网地址），才锁定账号。两类锁定可分别开启、分别设置时长。','lset.ip_title':'IP 锁定','lset.acct_title':'账号锁定','lset.priority':'● 优先','lset.fallback':'● 默认','lset.view_locked':'查看被锁定 IP','lset.strategy':'锁定策略','lset.ip_first':'优先锁 IP（公网来源计 IP，内网来源计账号）','lset.both':'IP 与账号都计','lset.ip_en':'启用 IP 锁定','lset.ip_max':'IP 失败次数上限','lset.ip_secs':'IP 锁定时长（秒）','lset.acct_en':'启用账号锁定','lset.acct_max':'账号失败次数上限','lset.acct_secs':'账号锁定基础时长（秒，连续触发翻倍）','lset.window':'失败计数窗口（秒）','lset.retention':'操作日志保留天数（0 = 不自动清理）','lset.unbound_retention':'未绑定设备保留天数（0 = 不自动清理）',
'ov.users':'注册用户','ov.devices':'已绑定设备','ov.peers':'已注册终端（hbbs）','ov.relays':'已注册中继','ov.relays_online':'在线 {n}',
'ov.stats':'统计','ov.st_today':'今天','ov.st_3d':'近 3 天','ov.st_7d':'近 7 天','ov.st_30d':'近 30 天','ov.st_conns':'连接次数','ov.st_dur':'连接时长','ov.st_files':'传输文件','ov.st_online':'在线率','ov.st_online_tip':'设备在线时长占已知时长的比例',
'ov.load_fail':'概览加载失败，请刷新重试','ov.load_fail2':'概览加载失败：',
'dev.title':'设备','dev.refresh':'刷新','dev.updated':'更新于 ',
'dev.empty':'暂无设备。','dev.id':'设备 ID',
'dev.status':'状态','dev.hostname':'主机名','dev.os':'系统','dev.owner':'所属用户','dev.remark':'备注','dev.remark_title':'修改备注','dev.remark_click':'点击添加',
'dev.version':'版本','dev.last_seen':'最近在线','dev.last_relay':'最近使用的中继','dev.online':'● 在线','dev.offline':'● 离线',
'dev.unbound':'未绑定','dev.manual':'手动','dev.owner_click':'点击修改','dev.owner_title':'修改所属用户','dev.save':'保存','dev.filter_all':'全部','dev.filter_online':'在线','dev.filter_offline':'离线','dev.filter_unbound':'未绑定','dev.stale':'数据可能过期','dev.show_details':'详情','dev.hide_details':'收起',
'usr.title':'用户管理','usr.username':'用户名','usr.role':'角色','usr.status':'状态',
'usr.created':'注册时间','usr.actions':'操作','usr.admin':'管理员','usr.regular':'普通',
'usr.disabled':'已禁用','usr.active':'正常','usr.enable':'启用','usr.disable':'禁用',
'usr.unadmin':'取消管理员','usr.make_admin':'设管理员','usr.reset_pwd':'重置密码','usr.disable_confirm':'禁用 {n}？该账号将无法登录。','usr.admin_confirm':'设 {n} 为管理员？管理员可管理全部配置与用户。','usr.unadmin_confirm':'取消 {n} 的管理员权限？',
'usr.delete_confirm':'删除用户 {n}？该账号将无法登录，其设备变为未绑定，名下 API key 同时吊销；删除不可恢复。',
'usr.pwd_prompt':'为 {n} 设置新密码（至少 6 位）','usr.pwd_reset':'已重置',
'usr.create':'新建用户','usr.create_submit':'创建','usr.password':'密码','usr.new_name_ph':'请输入用户名','usr.new_pass_ph':'请输入密码','usr.created_ok':'用户已创建',
'tok.title':'API key（供第三方系统集成）','tok.desc1':'请求带',
'tok.desc2':'即可调用管理接口。API key 只在创建时显示一次。','tok.remark':'备注',
'tok.remark_ph':'如：内部系统','tok.create':'添加 API key','tok.created':'创建时间',
'tok.last_used':'最近使用','tok.revoke':'吊销','tok.empty':'暂无 API key',
'tok.new_label':'新 API key（只显示一次，请保存）：',
'tok.revoke_confirm':'吊销 API key「{n}」？使用该 key 的程序将立即无法访问，吊销不可恢复。',
'tok.revoke_failed':'吊销失败','tok.save_remark':'保存备注',
'tok.calls':'调用记录','tok.calls_30d':'近30天调用','tok.calls_empty':'暂无调用记录',
'tok.calls_all':'全部调用记录','tok.calls_search_ph':'搜索账号 / key 名 / IP / 路径',
'tok.method':'方法','tok.path':'路径','tok.duration':'耗时',
'gen.title':'生成预绑定客户端',
'gen.desc':'生成的客户端已内置本服务器地址与密钥（编码进文件名）。安装模式双击即覆盖安装并写入配置；便携模式双击直接运行、不安装。把下载链接发给用户即可。',
'gen.mode':'模式','gen.mode_install':'安装模式（双击安装并写入配置）','gen.mode_portable':'便携模式（双击直接运行，不安装）',
'gen.label':'备注（可选）','gen.label_ph':'如：公司办公电脑','gen.btn':'生成 Windows 客户端',
'gen.file':'文件','gen.remark':'备注','gen.by':'生成者','gen.time':'生成时间',
'gen.link':'下载链接','gen.full_link':'复制完整链接',
'gen.empty_admin':'尚未生成。先在「服务器配置」里填公网地址并下载模板。',
'gen.empty_user':'尚未生成。生成前需管理员先在服务器配置里填公网地址并下载模板。',
'gen.failed':'生成失败',
'gen.delete_confirm':'删除生成的客户端「{n}」？删除后，已发出的下载链接立即失效，且不可恢复。',
'gen.delete_failed':'删除失败',
'cfg.title':'官方客户端手动配置',
'cfg.desc':'已经装好官方 RustDesk 客户端的用户不用下载上面的安装包：在官方客户端「设置 → 网络」里填入下面四项，保存后即可登录本服务器的账号使用。下面显示的值与生成客户端内置的配置完全一致。',
'cfg.unconfigured_admin':'尚未在「服务器配置」里填写公网地址，填好后这里会显示客户端配置。',
'cfg.unconfigured_user':'管理员尚未填写服务器公网地址，暂时无法显示客户端配置。',
'cfg.host':'ID 服务器','cfg.relay':'中继服务器','cfg.api':'API 服务器','cfg.key':'密钥（Key）',
'cfg.copy_all':'一键复制配置',
'cfg.copy_hint':'复制后，在官方客户端「设置 → 网络」点粘贴图标即可导入整份配置，无需逐项填写。',
'cfg.qr_hint':'安卓客户端在服务器配置页点扫码图标，扫此码即可导入配置。','cfg.qr_btn':'配置二维码',
'dl.title':'其他平台下载',
'dl.desc':'其他平台请下载官方 RustDesk 客户端，安装后按上方「官方客户端手动配置」填写服务器地址与密钥，即可登录本服务器的账号使用。默认显示官方直链；勾选「镜像加速」后切换为经 GitHub 镜像下载的加速链接（iOS 为 App Store 直链，不受影响）。',
'dl.mirror':'镜像加速','dl.empty':'暂无可下载的版本。','dl.latest':'官方最新版本：',
'dl.platform':'平台','dl.file':'文件','dl.download':'下载','dl.official':'官方下载',
'dl.mirror_link':'加速下载','dl.appstore':'App Store',
'set.title':'服务器配置','set.host_label':'服务器公网地址（域名或 IP，不要带端口，生成客户端必填）',
'set.host_ph':'如 rd.example.com 或 203.0.113.10',
'set.api_label':'API 地址覆盖（可空，默认 http://公网地址:21114）','set.api_ph':'可空',
'set.mirror_label':'GitHub 加速镜像（可空，内置加速镜像）','set.mirror_enabled':'启用镜像加速（关：仅直连下载）',
'set.mirror_ph':'如 https://gh-proxy.com',
'set.allowreg':'允许开放注册（任何人可自助注册账号）',
'set.allowreg_note':'关闭后仅管理员可建号；公网部署建议关闭。',
'set.allowrc':'允许远程修改配置（通过心跳下发到所有客户端）',
'set.allowrc_note':'开启后控制端可改被控端密码与配置，仅限自有设备开启。',
'set.mustlogin':'必须登录（所有客户端必须登录后才能连接）','set.trust_proxy':'信任反向代理转发头（按 X-Forwarded-For 取来源 IP）','set.trust_proxy_note':'仅在控制台经 WAF / 反向代理访问时开启；开启后控制台端口只允许反向代理连接，不要直接暴露。',
'set.mustlogin_note':'开启后未登录的客户端无法连接；纯 ID+Key 部署请勿开启。',
'set.save':'保存配置','set.unsaved':'有未保存更改','set.saved':'已保存','set.load_fail':'加载配置失败，请刷新重试',
'set.load_fail2':'加载配置失败：','set.ports_title':'监听端口','set.port_id':'ID/中继','set.port_nat':'NAT','set.port_ws':'WebSocket','set.port_relay':'中继','set.port_api':'API','set.port_console':'控制台','set.port_https':'HTTPS 已启用',
'set.ports_loading':'读取中…',
'db.title':'数据库配置','db.current':'当前后端','db.sqlite':'SQLite（本地文件）','db.postgresql':'PostgreSQL',
'db.pending':'已写入切换配置，重启服务端后生效。','db.host':'PostgreSQL 地址','db.port':'端口',
'db.dbname':'数据库名','db.username':'用户名','db.password':'密码','db.sslmode':'SSL 模式',
'db.ssl_prefer':'优先加密','db.ssl_require':'必须加密','db.ssl_disable':'不加密',
'db.test':'测试连接','db.migrate':'一键迁移到 PostgreSQL','db.rollback':'切回 SQLite',
'db.migrate_confirm':'将账号与设备数据迁移到该 PostgreSQL 数据库？目标库须为空库；迁移期间请勿操作控制台，完成后立即重启服务端。原 SQLite 文件保留，可切回。',
'db.rollback_confirm':'切回原 SQLite 文件？重启后生效；迁移之后写入 PostgreSQL 的新数据不会同步回 SQLite。',
'db.test_ok':'连接成功：','db.migrating':'正在迁移…','db.migrate_ok':'迁移完成，共 {n} 行。重启服务端后切换到 PostgreSQL。',
'db.rollback_ok':'已切回 SQLite，重启服务端后生效。','db.failed':'失败：',
'db.env_note':'PostgreSQL 由 DATABASE_URL 环境变量指定。',
'db.pf_connect':'连接与数据库','db.pf_version':'PostgreSQL 版本','db.pf_permission':'建表与写入权限',
'db.pf_target_empty':'目标库为空','db.pf_source':'源数据','db.pf_tables':'{t} 张表 · {r} 行',
'db.pf_checking':'正在预检…','db.pf_pass':'预检通过','db.pf_fail':'预检未通过，未开始迁移',







'set.tpl_title':'官方客户端模板','set.tpl_checking':'检查中…',
'set.tpl_ver_label':'版本（可空 = 最新版）','set.tpl_ver_ph':'如 1.4.2',
'set.tpl_btn':'下载/更新模板',

'set.tpl_ready':'已就绪：','set.tpl_not_dl':'未下载（生成客户端前需要先下载）',
'set.tpl_downloading':'正在下载官方客户端模板','set.tpl_speed':' · 速度 ',
'set.tpl_source':' · 来源：','set.tpl_done':'下载完成','set.tpl_failed':'下载失败：',
'set.tpl_start_failed':'启动下载失败：','set.tpl_downloading2':'正在下载…','set.tpl_uptodate':'已是最新版本（{v}），无需下载',
'set.upd_title':'服务端版本更新','set.upd_loading':'读取中…','set.upd_check':'检测更新','set.upd_prerelease':'检测预览版',

'set.upd_load_fail':'版本信息加载失败，请刷新重试','set.upd_load_fail2':'版本信息加载失败：',
'set.upd_current':'当前版本：','set.upd_base':'（上游基底 ','set.upd_platform':'）｜平台：',
'set.upd_staged':'｜已暂存 ','set.upd_staged2':'，重启后生效','set.upd_check_fail':'检测失败',
'set.upd_latest':'已是最新版本（最新：','set.upd_latest2':'）。',
'set.upd_notes_na':'更新日志暂不可用（本次检测未能获取到更新说明，可稍后重试）。',
'set.upd_no_notes':'暂无更新说明。','set.upd_found':'发现新版本：',
'set.upd_released':'（发布于 ','set.upd_to':'更新到 ',
'set.upd_confirm':'确定更新到 {v} 吗？将从 GitHub 下载新版安装包（约 35 MB），下载完成后需重启服务端生效。',
'set.upd_check_netfail':'检测失败：网络错误或检测超时，请重试','set.upd_start_failed':'启动下载失败',
'set.upd_extracting':'正在解压并暂存…','set.upd_failed':'更新失败：',
'set.upd_staged_msg':'已暂存 {v}，重启后生效。','set.upd_restart':'立即重启',
'set.upd_restart_note':'重启后服务会短暂中断，页面会在新版本起来后自动刷新。',
'set.upd_restart_confirm':'确定立即重启服务端以应用 {v} 吗？正在进行的连接会中断。',
'set.upd_restart_failed':'重启失败','set.upd_restarting':'正在重启…等待新版本响应后自动刷新。',
'set.upd_timeout':'等待超时，服务可能未自动恢复。请检查服务端是否在运行（直接运行 hbbs 时需手动启动），然后刷新页面。',
'relay.regpage.title':'中继节点注册','relay.regpage.valid':'注册链接有效。在中继机器的安装目录下运行以下命令完成注册。',
'relay.regpage.used':'此注册链接已被使用。请在控制台重新生成一个注册链接。',
'relay.regpage.expired':'此注册链接已过期。请在控制台重新生成一个注册链接。',
'relay.regpage.invalid':'注册链接无效。请检查链接是否完整，或在控制台重新生成。',
'relay.regpage.cmd_hint':'在中继机器上，进入 relay-agent 与 hbbr 所在目录，运行：',
'relay.regpage.copy':'复制命令','relay.regpage.copied':'已复制',
'relay.regpage.warn':'此链接含注册密钥，相当于凭证：注册完成后即失效，请勿转发或公开。',
'relay.regpage.win_hint':'Windows 上同样在 relay-agent.exe 所在目录运行此命令（PowerShell 或 cmd）。',
'relay.title':'中继节点','relay.badge':'中继',
'relay.desc':'中继节点由常驻代理（relay-agent）管理：代理注册后每 20 秒心跳上报状态，控制台下发的配置随心跳响应加密回传。注册只建立管理关系，不会自动把节点加入中继轮询列表；在节点详情页可手动加入或移除轮询。',
'relay.label':'备注（可选）','relay.label_ph':'如：香港中继','relay.expires':'有效期（小时，1–168）',
'relay.gen':'生成注册链接','relay.gen_fail':'生成失败',
'relay.link_once':'注册链接只显示一次，请立即复制并妥善保管：',
'relay.link_expires':'有效期至 ','relay.cmd_label':'在中继机器上运行：',
'relay.links_title':'待使用的注册链接','relay.links_empty':'暂无待使用的注册链接',
'relay.links_created':'生成时间','relay.links_expires':'过期时间','relay.links_used':'已使用',
'relay.links_revoke':'吊销','relay.links_revoke_confirm':'确定吊销这个注册链接吗？',
'relay.empty':'暂无中继节点','relay.node':'节点','relay.status':'状态','relay.address':'地址',
'relay.last_ip':'上次来源 IP','relay.agent_ver':'代理版本','relay.hbbr_ver':'hbbr 版本',
'relay.hbbr_running':'hbbr 运行中','relay.hbbr_down':'hbbr 未运行','relay.started_at':'hbbr 启动时间',
'relay.last_hb':'最后心跳','relay.sessions':'会话数','relay.throughput':'吞吐',
'relay.key_done':'密钥已交付','relay.key_pending':'密钥未交付','relay.cfg_ver':'配置版本',
'relay.pending_cmd':'待执行命令','relay.detail_back':'← 返回节点列表','relay.cfg_title':'下发配置',
'relay.port':'监听端口','relay.limit_speed':'限速 LIMIT_SPEED（Mb/s）',
'relay.limit_total':'总带宽 TOTAL_BANDWIDTH（Mb/s）','relay.limit_single':'单连接带宽 SINGLE_BANDWIDTH（Mb/s）',
'relay.default_hint':'留空表示 hbbr 默认值（32 / 1024 / 128）','relay.push':'下发配置',
'relay.push_ok':'配置已下发，将在下次心跳（20 秒内）生效。','relay.push_fail':'下发失败',
'relay.restart':'重启 hbbr','relay.restart_confirm':'确定远程重启该节点的 hbbr 吗？该节点上正在进行的中继会话会中断。',
'relay.restart_ok':'重启命令已下发，将在下次心跳执行。','relay.delete':'删除节点',
'relay.delete_confirm':'确定删除节点 {n} 吗？删除后该节点的凭证立即失效，代理将停止心跳（hbbr 本身继续运行，需在中继机器上手动停止）。',
'relay.load_fail':'加载中继节点失败','relay.online':'● 在线','relay.offline':'● 离线',
'relay.unknown_time':'未知','relay.never':'从未',
'relay.port_change_note':'改端口会重启 hbbr（会话中断）；只改限速时即时生效，不重启。',
'relay.rotation':'轮询状态','relay.rotation_in':'在轮询中','relay.rotation_out':'未加入轮询',
'relay.rotation_add':'加入轮询列表','relay.rotation_remove':'从轮询移除',
'relay.rotation_restart_hint':'已写入 server.env，重启服务端后生效',
'aud.title':'审计记录','aud.desc':'被控端上报的审计记录：连接会话、文件传输与告警。用户名来自设备绑定，未绑定设备只显示 ID。',
'aud.tab_conn':'连接','aud.tab_file':'文件传输','aud.tab_alarm':'告警','aud.export':'导出 CSV','aud.col_time':'时间',
'aud.disconnect':'断开','aud.disconnect_confirm':'确认断开这条会话？','aud.disconnect_sent':'已下发，被控端将在数秒内断开会话',
'audf.send':'传出','audf.recv':'传入','audf.col_dir':'方向','audf.col_path':'路径','audf.col_files':'文件',
'auda.col_type':'类型','auda.col_source':'来源','auda.col_detail':'详情','auda.other':'其他告警',
'auda.t0':'IP 白名单拦截','auda.t1':'登录尝试超限（30 次）','auda.t2':'一分钟内多次登录尝试','auda.t6':'IPv6 前缀登录尝试超限','auda.t7':'终端 OS 登录退避','auda.t8':'终端 OS 登录并发限制','auda.t9':'会话范围违规','auda.t10':'ID 白名单拦截',
'aud.search_ph':'搜索控制端/被控端 ID、用户名、主机名','aud.search':'搜索','aud.refresh':'刷新',
'aud.range_today':'今天','aud.range_7d':'7 天','aud.range_30d':'30 天','aud.range_all':'全部',
'aud.from':'起始日期','aud.to':'结束日期',
'aud.col_started':'开始时间','aud.col_controller':'控制端','aud.col_controlled':'被控端',
'aud.col_ip':'控制端 IP','aud.col_relay':'中继/直连','aud.col_relay_server':'中继服务器','aud.col_duration':'时长','aud.col_status':'状态',
'aud.relayed':'中继','aud.direct':'直连','aud.unknown':'-','aud.open':'进行中','aud.closed':'已结束','aud.closed_stale':'（无关闭记录）','aud.closed_offline':'（设备离线）',
'aud.empty':'暂无审计记录。','aud.page':'第 {p} / {n} 页（共 {t} 条）','aud.prev':'上一页','aud.next':'下一页',
'about.title':'关于项目','about.intro':'自托管远程桌面服务端，内置账号体系、网页控制台、客户端生成、中继节点管理与连接审计。基于开源 RustDesk Server。','about.home_label':'项目主页：'
},en:{
'app.title':'VantDesk Server Console','app.logout':'Sign out','app.loading':'Loading…',
'search.ph':'Search devices / users / IP','search.devices':'Devices','search.users':'Users','search.empty':'No results',
'app.load_failed':'Load failed','app.colon':': ','app.period':'. ','app.retry':'Retry',
'app.po':'(','app.pc':')',
'app.unknown_err':'Unknown error','app.network_err':'Network error, please retry',
'app.op_failed':'Operation failed','app.failed':'Failed','app.copy':'Copy','app.copied':'Copied',
'app.copy_failed':'Copy failed','app.download':'Download','app.delete':'Delete','app.cancel':'Cancel','app.close':'Close','app.confirm':'Confirm','app.load_fail_refresh':'Failed to load. Check your network and refresh the page.',
'app.who_admin':' (admin)','app.total':'{t} total',
'auth.username':'Username','auth.password':'Password','auth.password_min':'Password (at least 6 characters)',
'auth.captcha':'Graphic captcha','auth.cap_img_ph':'Enter the characters in the image',
'auth.cap_text_ph':'Enter the calculation result','auth.cap_refresh':'Click to refresh the graphic captcha','auth.cap_aria':'Refresh graphic captcha',
'auth.cap_alt':'Graphic captcha','auth.cap_loading':'Loading…','auth.cap_load_fail':'Failed to load, please retry',
'auth.cap_to_text':'Cannot read it? Switch to a text question','auth.cap_to_img':'Switch back to graphic captcha',
'auth.signin':'Sign in','auth.signup':'Register','auth.signin_fail':'Sign-in failed',
'auth.signup_fail':'Registration failed','auth.signup_title':'Create Account',
'auth.no_account':'No account? ','auth.first_admin':' (the first registered user becomes admin)',
'auth.has_account':'Already have an account? ','auth.network_err':'Network error. Check your connection and retry.',
'auth.login_page_title':'Sign in - VantDesk Server Console','auth.register_page_title':'Register - VantDesk Server Console',
'auth.oidc_title':'Sign in to RustDesk','auth.oidc_desc':'Sign in with your account, then return to the RustDesk client.','auth.oidc_device':'Device',
'auth.sso_btn':'Sign in with SSO','usr.source':'Source','usr.src_local':'Local','usr.src_oidc':'OIDC','usr.src_ldap':'LDAP',
'ntf.title':'Notifications','ntf.enabled':'Enable notifications','ntf.ev_login':'Login events','ntf.ev_device':'Device online/offline','ntf.ev_new':'New device','ntf.serverchan':'ServerChan SendKey','ntf.dingtalk_url':'DingTalk bot webhook','ntf.dingtalk_secret':'DingTalk signing secret (optional)','ntf.feishu_url':'Feishu bot webhook','ntf.feishu_secret':'Feishu signing secret (optional)','ntf.wecom_url':'WeCom group bot webhook','ntf.wecom_corp':'WeCom CorpID','ntf.wecom_agent':'WeCom app AgentID','ntf.wecom_secret':'WeCom app Secret','ntf.wecom_touser':'WeCom recipients (empty = @all)','ntf.mp_appid':'Official Account AppID','ntf.mp_secret':'Official Account AppSecret','ntf.mp_template':'Official Account template ID','ntf.mp_openid':'Official Account recipient OpenID','ntf.test':'Send Test','ntf.testing':'Sending…','ntf.test_ok':'Test notification sent','ntf.test_fail':'Test notification failed: ',
'sso.title':'SSO sign-in','sso.oidc':'OIDC','sso.ldap':'LDAP / AD','sso.enabled':'Enabled','sso.auto_create':'Auto-create account on first sign-in',
'sso.issuer':'Issuer URL','sso.client_id':'Client ID','sso.client_secret':'Client secret','sso.secret_set':'Set; leave blank to keep',
'sso.scopes':'Scopes','sso.username_claim':'Username claim','sso.admin_claim':'Admin group claim','sso.admin_value':'Admin group value',
'sso.callback':'Redirect URI','sso.host':'Server host','sso.port':'Port','sso.encryption':'Encryption','sso.enc_none':'Plain','sso.enc_starttls':'StartTLS','sso.enc_ldaps':'LDAPS',
'sso.bind_dn':'Bind DN','sso.bind_password':'Bind password','sso.base_dn':'User base DN','sso.filter':'User filter','sso.username_attr':'Username attribute','sso.group_attr':'Group attribute','sso.admin_group':'Admin group DN','sso.group_map':'AD group mapping (one per line: groupDN = user group)',
'auth.oidc_ok_title':'Signed in','auth.oidc_ok_desc':'Return to the RustDesk client; the sign-in will complete automatically. You can close this page.',
'pwd.title':'Change Password','pwd.old':'Current password','pwd.new':'New password','pwd.confirm':'Confirm new password',
'pwd.old_ph':'Your current password','pwd.new_ph':'Enter the new password','pwd.confirm_ph':'Enter the new password again',
'pwd.submit':'Confirm change','pwd.open':'Change','pwd.collapse':'Collapse','pwd.ok':'Password changed. Other devices have been signed out; sign in again with the new password.',
'pwd.mismatch':'The new passwords do not match','pwd.empty_old':'Enter the current password','pwd.short':'The new password must be at least 6 characters',
'mfa.title':'Two-factor authentication','mfa.on':'On','mfa.off':'Off','mfa.enable':'Enable','mfa.disable':'Disable',
'mfa.scan':'Scan with an authenticator app, or enter the secret manually','mfa.secret':'Secret','mfa.code':'Two-factor code','mfa.code_ph':'6-digit two-factor code or recovery code',
'mfa.verify_enable':'Verify and enable','mfa.recovery':'Recovery codes','mfa.recovery_warn':'Recovery codes are shown only once. Save them somewhere safe. Each code works once.',
'mfa.download':'Download recovery codes','mfa.saved_close':'I have saved and downloaded the recovery codes','mfa.regen':'Regenerate recovery codes','mfa.left':'Recovery codes left','mfa.required':'The admin requires two-factor authentication. Bind an authenticator first.',
'mfa.bind':'Bind authenticator','mfa.manage':'Manage','mfa.collapse':'Collapse','mfa.set_required':'Require two-factor authentication (all users must bind an authenticator)','mfa.reset':'Reset two-factor authentication','mfa.reset_confirm':'Reset two-factor authentication for {n}? They will need to bind again.',
'link.title':'Link Check','link.relays':'Relay nodes {o}/{t} online','link.no_relay':'No relay nodes registered; sessions use the local relay or direct connections.',
'link.hbbr_down':'The relay process is not running on {n} online node(s); check node status.','link.rotation':'{n} rotation entries',
'link.rotation_empty':'Rotation list is empty; relay assignment uses the default address.','link.devices':'Devices {o}/{t} online',
'link.relayed':'{n} device(s) last connected via relay; the rest are direct or idle.','link.all_relayed':'Most devices connect via relay; check hole punching and port forwarding to cut latency.','link.k_relays':'Relay nodes','link.k_rotation':'Rotation list','link.k_devices':'Devices online','link.k_relayed':'Via relay','link.k_warn':'Note','link.online_n':'{o} / {t} online','link.entries':'{n} entries','link.devices_n':'{n} device(s)',
'relay.ai_prompt':'Copy AI deployment prompt','relay.ai_text':'Help me deploy a RustDesk relay node on this machine: 1) download and extract the relay node package (relay-agent and hbbr); 2) in the extracted directory run: {cmd}; 3) make sure the firewall allows TCP 21117 and 21119; 4) after registration, tell me the node name so I can add it to the rotation in the console. The registration link works once; do not forward it.',
'log.act.mfa_enable':'Enable two-factor authentication','log.act.mfa_disable':'Disable two-factor authentication','log.act.mfa_recovery':'Regenerate recovery codes','log.act.mfa_reset':'Reset two-factor authentication',
'nav.overview':'Overview','nav.devices':'Device List','nav.audit':'Audit Records','nav.users':'User List','nav.tokens':'API keys',
'nav.genclient':'Generate Client','nav.settings':'Server Configuration','nav.profile':'Profile',
'nav.collapse':'Collapse sidebar',
'nav.expand':'Expand sidebar','nav.label':'Main navigation',
'nav.relays':'Relay Nodes','nav.logs':'Log Management',
'nav.groups':'Device Groups','nav.cfg-basic':'Basic Configuration','nav.cfg-db':'Database Configuration','nav.cfg-security':'Security Configuration','nav.cfg-push':'Notifications','nav.cfg-sso':'Single Sign-On (SSO)','nav.cfg-ldap':'Enterprise LDAP/AD','nav.cfg-email':'Email Configuration',
'nav.usermgmt':'User Management','nav.ugroups':'User Groups','nav.perms':'Permissions','nav.devmgmt':'Device Management','nav.auditmgmt':'Audit Management',
'ntf.not_enabled':'Notifications are not enabled','mail.alert':'Email alerts','mail.recipients':'Recipients (comma or newline separated)','mail.host':'SMTP host','mail.port':'SMTP port','mail.enc_ssl':'SSL/TLS','mail.enc_starttls':'STARTTLS','mail.enc_none':'None (plain)','mail.username':'SMTP username','mail.password':'SMTP password','mail.from':'Sender','mail.clear_password':'Clear saved password','mail.clear_confirm':'Clear the saved SMTP password? It takes effect when you save.','mail.enc_none_confirm':'With encryption set to None, the SMTP username and password are sent in plain text. Continue?','mail.test_ok':'Test email sent','mail.test_fail':'Test email failed: ','usr.email':'Email','profile.email':'Email','profile.email_none':'Not set','profile.email_ok':'Email saved','profile.email_verified':'Verified','profile.email_unverified':'Unverified','profile.email_sent':'Email verification code sent to that mailbox','profile.email_code':'Email code','profile.email_verify':'Verify and save','profile.email_verify_ok':'Email verified','auth.forgot':'Forgot password','auth.forgot_account':'Username or bound email','auth.forgot_send':'Send email code','auth.forgot_sent':'If the account exists and has a bound email, an email code has been sent','auth.forgot_code':'Email code','auth.forgot_reset':'Reset password','auth.forgot_done':'Password reset; sign in with the new password','auth.back_login':'Back to sign in','log.act.password_reset':'Password recovery','log.act.email_update':'Update email','set.console_ip':'Console IP','set.console_port':'Console port','set.console_all':'0.0.0.0 (all interfaces)','set.console_local':'127.0.0.1 (this machine only)','set.console_restart':'Console address saved; restart the server to apply: ','set.console_arg':'Console address is set by the --console-listen startup argument (read-only here)','set.confirm_on':'Enable "{n}"?','set.confirm_off':'Disable "{n}"?','set.confirm_enable':'Enable','set.confirm_disable':'Disable','ntf.app_serverchan':'ServerChan','ntf.app_dingtalk':'DingTalk','ntf.app_feishu':'Feishu','ntf.app_wecom_bot':'WeCom Group Bot','ntf.app_wecom_app':'WeCom App','ntf.app_mp':'WeChat Official Account',
'grp.title':'Device Groups','grp.strict':'Strict mode (only owners, admins and granted users may connect)',
'grp.dg_title':'Device Groups','grp.ug_title':'User Groups','grp.grant_title':'Permissions',
'grp.name':'Name','grp.note':'Note','grp.devices':'Devices','grp.grants':'Grants','grp.members':'Members',
'grp.new_dg':'New device group','grp.new_ug':'New user group','grp.rename':'Rename','grp.empty':'None yet',
'grp.del_dg_confirm':'Delete device group "{n}"? Its devices become ungrouped and its grants are removed. This cannot be undone.',
'grp.del_ug_confirm':'Delete user group "{n}"? Memberships and its grants are removed. This cannot be undone.',
'grp.subject':'Grantee','grp.subject_user':'User','grp.subject_ug':'User group','grp.to_group':'Device group',
'grp.perms':'Allowed connections','grp.perm_control':'Remote control','grp.perm_file':'File transfer','grp.perm_port':'Port forwarding','grp.perm_terminal':'Terminal','grp.perm_camera':'Camera',
'grp.add_grant':'Adjust permissions','grp.del_grant_confirm':'Delete this grant? This cannot be undone.',
'grp.add_member':'Add member','grp.pick_user':'Pick a user','grp.pick_subject':'Pick a grantee','grp.pick_group':'Pick a device group',
'grp.need_perm':'Select at least one connection type','grp.saved':'Saved',
'dev.group':'Group','dev.ungrouped':'Ungrouped','dev.group_all':'All groups','dev.move_to':'Move to','dev.move':'Move','dev.selected':'{n} selected',
'log.lines':'{n} lines',
'log.act.device_group_create':'Create device group','log.act.device_group_update':'Update device group','log.act.device_group_delete':'Delete device group',
'log.act.user_group_create':'Create user group','log.act.user_group_update':'Update user group','log.act.user_group_delete':'Delete user group',
'log.act.user_group_member_add':'Add user-group member','log.act.user_group_member_remove':'Remove user-group member',
'log.act.grant_save':'Save grant','log.act.grant_delete':'Delete grant','log.act.devices_group_move':'Move devices to group',
'log.act.policy_mode':'Change policy mode','log.act.policy_refuse':'Refuse unauthorized connection',

'theme.light':'Light','theme.dark':'Dark','theme.system':'System',
'av.title':'Change Avatar','av.upload':'Upload Image','av.bad_image':'Could not read the image',
'log.op_title':'Operation Log','log.presence_title':'Device Log','log.presence_ph':'Device ID / username','log.event':'Event','log.user_ph':'Account','log.all_actions':'All actions','log.clear':'Clear','log.clear_confirm':'Clear the whole operation log? This cannot be undone.','log.empty':'No records','log.time':'Time','log.ip':'Source IP','log.action':'Action','log.detail':'Detail','log.srv_title':'Server Logs','log.srv_pick':'Pick a log file to view',
'log.act.login_ok':'Login OK','log.act.login_fail':'Login failed','log.act.logout':'Logout','log.act.change_password':'Change password','log.act.reset_password':'Reset password','log.act.create_user':'Create user','log.act.delete_user':'Delete user','log.act.settings_save':'Save settings','log.act.gen_client':'Generate client','log.act.delete_gen_client':'Delete generated client','log.act.delete_token':'Delete API key','log.act.delete_relay':'Delete relay node','log.act.unlock':'Unlock','log.act.oplog_clear':'Clear operation log','log.act.device_bind':'Bind device','log.act.device_unbind':'Unbind device',
'lock.title':'Locked IPs & Accounts','lock.empty':'No IPs or accounts are locked','lock.kind':'Type','lock.kind_ip':'IP','lock.kind_account':'Account','lock.key':'IP / Account','lock.until':'Locked Until','lock.level':'Level','lock.unlock':'Unlock','lock.admin_only':'Insufficient permissions!',
'lset.title':'Security Configuration','lset.note':'Order: lock the public IP first; only when no public IP is available (for example a private source address) is the account locked. Both kinds can be enabled and timed separately.','lset.ip_title':'IP Lockout','lset.acct_title':'Account Lockout','lset.priority':'● Priority','lset.fallback':'● Default','lset.view_locked':'View Locked IPs','lset.strategy':'Lockout strategy','lset.ip_first':'IP first (public sources count toward IP, private toward account)','lset.both':'Count both IP and account','lset.ip_en':'Enable IP lockout','lset.ip_max':'IP failure limit','lset.ip_secs':'IP lock duration (seconds)','lset.acct_en':'Enable account lockout','lset.acct_max':'Account failure limit','lset.acct_secs':'Account base lock duration (seconds, doubles on repeat)','lset.window':'Failure counting window (seconds)','lset.retention':'Operation log retention days (0 = never auto-clean)','lset.unbound_retention':'Unbound device retention days (0 = never auto-clean)',
'ov.users':'Registered users','ov.devices':'Bound devices','ov.peers':'Registered endpoints (hbbs)','ov.relays':'Registered relays','ov.relays_online':'{n} online',
'ov.stats':'Statistics','ov.st_today':'Today','ov.st_3d':'Last 3 days','ov.st_7d':'Last 7 days','ov.st_30d':'Last 30 days','ov.st_conns':'Connections','ov.st_dur':'Connection time','ov.st_files':'Files transferred','ov.st_online':'Online rate','ov.st_online_tip':'Device online time as a share of known time',
'ov.load_fail':'Failed to load the overview. Refresh and retry.','ov.load_fail2':'Failed to load the overview: ',
'dev.title':'Devices','dev.refresh':'Refresh','dev.updated':'Updated at ',
'dev.empty':'No devices yet.',
'dev.id':'Device ID','dev.status':'Status','dev.hostname':'Hostname','dev.os':'OS',
'dev.owner':'Owner','dev.remark':'Remark','dev.remark_title':'Edit Remark','dev.remark_click':'Click to add','dev.version':'Version','dev.last_seen':'Last seen','dev.last_relay':'Last relay used','dev.online':'● Online',
'dev.offline':'● Offline','dev.unbound':'Unbound','dev.manual':'Manual','dev.owner_click':'Click to edit','dev.owner_title':'Change Owner','dev.save':'Save','dev.filter_all':'All','dev.filter_online':'Online','dev.filter_offline':'Offline','dev.filter_unbound':'Unbound','dev.stale':'Data may be stale','dev.show_details':'Details','dev.hide_details':'Hide',
'usr.title':'User Management','usr.username':'Username','usr.role':'Role','usr.status':'Status',
'usr.created':'Registered','usr.actions':'Actions','usr.admin':'Admin','usr.regular':'Regular',
'usr.disabled':'Disabled','usr.active':'Active','usr.enable':'Enable','usr.disable':'Disable',
'usr.unadmin':'Remove admin','usr.make_admin':'Make admin','usr.reset_pwd':'Reset password','usr.disable_confirm':'Disable {n}? The account will no longer be able to sign in.','usr.admin_confirm':'Make {n} an admin? Admins can manage all configuration and users.','usr.unadmin_confirm':'Remove admin rights from {n}?',
'usr.delete_confirm':'Delete user {n}? The account will no longer be able to sign in, its devices will become unbound, and its API keys will be revoked. This cannot be undone.',
'usr.pwd_prompt':'Set a new password for {n} (at least 6 characters)','usr.pwd_reset':'Password reset',
'usr.create':'Create user','usr.create_submit':'Create','usr.password':'Password','usr.new_name_ph':'Enter a username','usr.new_pass_ph':'Enter a password','usr.created_ok':'User created',
'tok.title':'API keys (for third-party integrations)','tok.desc1':'Send requests with',
'tok.desc2':'to call the management APIs. An API key is shown only once, when created.',
'tok.remark':'Remark','tok.remark_ph':'e.g. internal system','tok.create':'Add API key',
'tok.created':'Created','tok.last_used':'Last used','tok.revoke':'Revoke','tok.empty':'No API keys yet',
'tok.new_label':'New API key (shown only once, please save it):',
'tok.revoke_confirm':'Revoke API key “{n}”? Applications using it will immediately lose access. This cannot be undone.',
'tok.revoke_failed':'Failed to revoke','tok.save_remark':'Save remark',
'tok.calls':'Call history','tok.calls_30d':'Calls (30d)','tok.calls_empty':'No calls yet',
'tok.calls_all':'All call history','tok.calls_search_ph':'Search account / key name / IP / path',
'tok.method':'Method','tok.path':'Path','tok.duration':'Duration',
'gen.title':'Generate Pre-configured Client',
'gen.desc':'The generated client has this server address and key built in (encoded in the file name). Install mode installs on double-click and writes the configuration; portable mode runs directly without installing. Share the download link with users.',
'gen.mode':'Mode','gen.mode_install':'Install (double-click installs and writes config)','gen.mode_portable':'Portable (double-click runs, no install)',
'gen.label':'Remark (optional)','gen.label_ph':'e.g. office PC','gen.btn':'Generate Windows Client',
'gen.file':'File','gen.remark':'Remark','gen.by':'Created by','gen.time':'Created',
'gen.link':'Download link','gen.full_link':'Copy full link',
'gen.empty_admin':'Nothing generated yet. Fill in the public address in Server Configuration and download the template first.',
'gen.empty_user':'Nothing generated yet. An admin must fill in the public address in Server Configuration and download the template first.',
'gen.failed':'Generation failed',
'gen.delete_confirm':'Delete the generated client “{n}”? Issued download links will stop working immediately. This cannot be undone.',
'gen.delete_failed':'Failed to delete',
'cfg.title':'Manual Configuration for Official Client',
'cfg.desc':'Users who already have the official RustDesk client installed do not need the installer above: fill in the four fields below in the official client under Settings → Network, save, and sign in with an account on this server. The values shown here are identical to the configuration built into generated clients.',
'cfg.unconfigured_admin':'The public address has not been filled in under Server Configuration; the client configuration will appear here once it is set.',
'cfg.unconfigured_user':'The admin has not filled in the public server address, so the client configuration cannot be shown yet.',
'cfg.host':'ID Server','cfg.relay':'Relay Server','cfg.api':'API Server','cfg.key':'Key',
'cfg.copy_all':'Copy Configuration',
'cfg.copy_hint':'After copying, tap the paste icon in Settings → Network of the official client to import the whole configuration; no need to fill in each field.',
'cfg.qr_hint':'In the Android client, tap the scan icon on the Server Configuration page to import the configuration by scanning this code.','cfg.qr_btn':'Config QR Code',
'dl.title':'Other Platform Downloads',
'dl.desc':'For other platforms, download the official RustDesk client, install it, then fill in the server address and key from “Manual Configuration for Official Client” above to sign in with an account on this server. Direct links are shown by default; check “Use mirror” to switch to accelerated links via a GitHub mirror (iOS uses the App Store link and is unaffected).',
'dl.mirror':'Use mirror','dl.empty':'No downloadable version available.',
'dl.latest':'Latest official version: ','dl.platform':'Platform','dl.file':'File',
'dl.download':'Download','dl.official':'Official download','dl.mirror_link':'Mirror download',
'dl.appstore':'App Store',
'set.title':'Server Configuration','set.host_label':'Public server address (domain or IP, no port; required for generating clients)',
'set.host_ph':'e.g. rd.example.com or 203.0.113.10',
'set.api_label':'API URL override (optional; default http://<public address>:21114)','set.api_ph':'Optional',
'set.mirror_label':'GitHub mirror (optional, built-in mirrors included)','set.mirror_enabled':'Enable mirror acceleration (off: direct download only)',
'set.mirror_ph':'e.g. https://gh-proxy.com',
'set.allowreg':'Allow open registration (anyone can self-register)',
'set.allowreg_note':'When off, only admins can create accounts; recommended off for public deployments.',
'set.allowrc':'Allow remote configuration changes (pushed to all clients via heartbeat)',
'set.allowrc_note':'When on, controllers can change the controlled side’s password and settings; only enable on your own devices.',
'set.mustlogin':'Require login (all clients must log in before connecting)','set.trust_proxy':'Trust reverse-proxy forwarding headers (source IP from X-Forwarded-For)','set.trust_proxy_note':'Only enable when the console is reached through a WAF / reverse proxy; once on, the console port must only accept connections from that proxy.',
'set.mustlogin_note':'When on, clients that are not logged in cannot connect; do not enable on ID+key-only deployments.',
'set.save':'Save Settings','set.unsaved':'Unsaved changes','set.saved':'Saved','set.load_fail':'Failed to load configuration. Refresh and retry.',
'set.load_fail2':'Failed to load configuration: ','set.ports_title':'Listening Ports','set.port_id':'ID/Relay','set.port_nat':'NAT','set.port_ws':'WebSocket','set.port_relay':'Relay','set.port_api':'API','set.port_console':'Console','set.port_https':'HTTPS on',
'set.ports_loading':'Loading…',
'db.title':'Database Configuration','db.current':'Current backend','db.sqlite':'SQLite (local files)','db.postgresql':'PostgreSQL',
'db.pending':'Switch saved; it takes effect after restarting the server.','db.host':'PostgreSQL host','db.port':'Port',
'db.dbname':'Database','db.username':'Username','db.password':'Password','db.sslmode':'SSL mode',
'db.ssl_prefer':'Prefer','db.ssl_require':'Require','db.ssl_disable':'Disable',
'db.test':'Test Connection','db.migrate':'Migrate to PostgreSQL','db.rollback':'Switch Back to SQLite',
'db.migrate_confirm':'Migrate account and device data to this PostgreSQL database? The target must be empty; do not use the console during migration, and restart the server right after. The original SQLite files are kept, so you can switch back.',
'db.rollback_confirm':'Switch back to the original SQLite files? It takes effect after restart; data written to PostgreSQL since the migration will not sync back.',
'db.test_ok':'Connected: ','db.migrating':'Migrating…','db.migrate_ok':'Migration complete, {n} rows. Restart the server to switch to PostgreSQL.',
'db.rollback_ok':'Switched back to SQLite; restart the server to apply.','db.failed':'Failed: ',
'db.env_note':'PostgreSQL is set by the DATABASE_URL environment variable.',
'db.pf_connect':'Connection and database','db.pf_version':'PostgreSQL version','db.pf_permission':'Create/write permission',
'db.pf_target_empty':'Target database empty','db.pf_source':'Source data','db.pf_tables':'{t} tables · {r} rows',
'db.pf_checking':'Running preflight…','db.pf_pass':'Preflight passed','db.pf_fail':'Preflight failed; migration not started',







'set.tpl_title':'Official Client Template','set.tpl_checking':'Checking…',
'set.tpl_ver_label':'Version (empty = latest)','set.tpl_ver_ph':'e.g. 1.4.2',
'set.tpl_btn':'Download/Update Template',

'set.tpl_ready':'Ready: ','set.tpl_not_dl':'Not downloaded (download it before generating clients)',
'set.tpl_downloading':'Downloading the official client template','set.tpl_speed':' · Speed ',
'set.tpl_source':' · Source: ','set.tpl_done':'Download complete','set.tpl_failed':'Download failed: ',
'set.tpl_start_failed':'Failed to start download: ','set.tpl_downloading2':'Downloading…','set.tpl_uptodate':'Already the latest version ({v}), no download needed',
'set.upd_title':'Server Update','set.upd_loading':'Loading…','set.upd_check':'Check for Updates','set.upd_prerelease':'Include prereleases',

'set.upd_load_fail':'Failed to load version info. Refresh and retry.','set.upd_load_fail2':'Failed to load version info: ',
'set.upd_current':'Current version: ','set.upd_base':' (upstream base ','set.upd_platform':') | Platform: ',
'set.upd_staged':' | Staged ','set.upd_staged2':', takes effect after restart','set.upd_check_fail':'Detection failed',
'set.upd_latest':'Already up to date (latest: ','set.upd_latest2':').',
'set.upd_notes_na':'Release notes unavailable (could not be fetched this time; please retry later).',
'set.upd_no_notes':'No release notes.','set.upd_found':'New version available: ',
'set.upd_released':' (released ','set.upd_to':'Update to ',
'set.upd_confirm':'Update to {v}? The new package (about 35 MB) will be downloaded from GitHub, and the server must be restarted to apply it.',
'set.upd_check_netfail':'Detection failed: network error or timeout, please retry','set.upd_start_failed':'Failed to start download',
'set.upd_extracting':'Extracting and staging…','set.upd_failed':'Update failed: ',
'set.upd_staged_msg':'Staged {v}; it will take effect after restart.','set.upd_restart':'Restart Now',
'set.upd_restart_note':'The service will be briefly interrupted during the restart; the page will refresh automatically once the new version is up.',
'set.upd_restart_confirm':'Restart the server now to apply {v}? Active connections will be interrupted.',
'set.upd_restart_failed':'Restart failed','set.upd_restarting':'Restarting… waiting for the new version to respond, then refreshing automatically.',
'set.upd_timeout':'Timed out waiting; the service may not have recovered automatically. Check whether the server is running (start hbbs manually if you run it directly), then refresh the page.',
'relay.regpage.title':'Relay Node Registration','relay.regpage.valid':'This registration link is valid. Run the following command in the relay installation directory to complete registration.',
'relay.regpage.used':'This registration link has already been used. Please generate a new one in the console.',
'relay.regpage.expired':'This registration link has expired. Please generate a new one in the console.',
'relay.regpage.invalid':'This registration link is invalid. Check the link, or generate a new one in the console.',
'relay.regpage.cmd_hint':'On the relay host, enter the directory containing relay-agent and hbbr, then run:',
'relay.regpage.copy':'Copy command','relay.regpage.copied':'Copied',
'relay.regpage.warn':'This link contains a registration secret — treat it as a credential. It expires once registration completes; do not forward or publish it.',
'relay.regpage.win_hint':'On Windows, run the same command in the directory containing relay-agent.exe (PowerShell or cmd).',
'relay.title':'Relay Nodes','relay.badge':'Relay',
'relay.desc':'Relay nodes are managed by a resident agent (relay-agent): after registration the agent heartbeats every 20 s, and configuration pushed from the console is returned encrypted in the heartbeat response. Registration only establishes management; it does not add the node to the relay rotation list — add or remove nodes from rotation on the node detail page.',
'relay.label':'Label (optional)','relay.label_ph':'e.g. Hong Kong relay','relay.expires':'Validity (hours, 1–168)',
'relay.gen':'Generate registration link','relay.gen_fail':'Failed to generate',
'relay.link_once':'The registration link is shown only once — copy it now and keep it safe:',
'relay.link_expires':'Valid until ','relay.cmd_label':'Run on the relay host:',
'relay.links_title':'Unused registration links','relay.links_empty':'No unused registration links',
'relay.links_created':'Created','relay.links_expires':'Expires','relay.links_used':'Used',
'relay.links_revoke':'Revoke','relay.links_revoke_confirm':'Revoke this registration link?',
'relay.empty':'No relay nodes yet','relay.node':'Node','relay.status':'Status','relay.address':'Address',
'relay.last_ip':'Last source IP','relay.agent_ver':'Agent version','relay.hbbr_ver':'hbbr version',
'relay.hbbr_running':'hbbr running','relay.hbbr_down':'hbbr not running','relay.started_at':'hbbr started at',
'relay.last_hb':'Last heartbeat','relay.sessions':'Sessions','relay.throughput':'Throughput',
'relay.key_done':'Key delivered','relay.key_pending':'Key not delivered','relay.cfg_ver':'Config version',
'relay.pending_cmd':'Pending command','relay.detail_back':'← Back to node list','relay.cfg_title':'Push configuration',
'relay.port':'Listen port','relay.limit_speed':'Speed limit LIMIT_SPEED (Mb/s)',
'relay.limit_total':'Total bandwidth TOTAL_BANDWIDTH (Mb/s)','relay.limit_single':'Per-connection bandwidth SINGLE_BANDWIDTH (Mb/s)',
'relay.default_hint':'Leave empty for the hbbr default (32 / 1024 / 128)','relay.push':'Push configuration',
'relay.push_ok':'Configuration pushed; it takes effect at the next heartbeat (within 20 s).','relay.push_fail':'Failed to push',
'relay.restart':'Restart hbbr','relay.restart_confirm':'Restart hbbr on this node? Active relay sessions on the node will drop.',
'relay.restart_ok':'Restart command queued; it runs at the next heartbeat.','relay.delete':'Delete node',
'relay.delete_confirm':'Delete node {n}? Its credential is revoked immediately and the agent stops heartbeating (hbbr itself keeps running — stop it on the relay host if needed).',
'relay.load_fail':'Failed to load relay nodes','relay.online':'● Online','relay.offline':'● Offline',
'relay.unknown_time':'Unknown','relay.never':'Never',
'relay.port_change_note':'Changing the port restarts hbbr (sessions drop); changing only the limits applies live without a restart.',
'relay.rotation':'Rotation status','relay.rotation_in':'In rotation','relay.rotation_out':'Not in rotation',
'relay.rotation_add':'Add to rotation','relay.rotation_remove':'Remove from rotation',
'relay.rotation_restart_hint':'Saved to server.env; restart the server to apply',
'aud.title':'Audit Records','aud.desc':'Audit records reported by controlled devices: connection sessions, file transfers and alarms. Usernames come from device binding; unbound devices show only their ID.',
'aud.tab_conn':'Connections','aud.tab_file':'File Transfers','aud.tab_alarm':'Alarms','aud.export':'Export CSV','aud.col_time':'Time',
'aud.disconnect':'Disconnect','aud.disconnect_confirm':'Disconnect this session?','aud.disconnect_sent':'Sent — the device will close the session within seconds',
'audf.send':'Sent','audf.recv':'Received','audf.col_dir':'Direction','audf.col_path':'Path','audf.col_files':'Files',
'auda.col_type':'Type','auda.col_source':'Source','auda.col_detail':'Details','auda.other':'Other alarm',
'auda.t0':'IP whitelist block','auda.t1':'Too many login attempts (30)','auda.t2':'Multiple login attempts within a minute','auda.t6':'Too many login attempts from an IPv6 prefix','auda.t7':'Terminal OS login backoff','auda.t8':'Terminal OS login concurrency limit','auda.t9':'Session scope violation','auda.t10':'ID whitelist block',
'aud.search_ph':'Search controller/controlled ID, username, hostname','aud.search':'Search','aud.refresh':'Refresh',
'aud.range_today':'Today','aud.range_7d':'7 days','aud.range_30d':'30 days','aud.range_all':'All',
'aud.from':'From','aud.to':'To',
'aud.col_started':'Started','aud.col_controller':'Controller','aud.col_controlled':'Controlled',
'aud.col_ip':'Controller IP','aud.col_relay':'Relay/Direct','aud.col_relay_server':'Relay Server','aud.col_duration':'Duration','aud.col_status':'Status',
'aud.relayed':'Relay','aud.direct':'Direct','aud.unknown':'-','aud.open':'In progress','aud.closed':'Ended','aud.closed_stale':'(no close record)','aud.closed_offline':'(device offline)',
'aud.empty':'No audit records yet.','aud.page':'Page {p} / {n} ({t} total)','aud.prev':'Previous','aud.next':'Next',
'about.title':'About','about.intro':'Self-hosted remote desktop server with built-in accounts, web console, client generation, relay management, and connection audit. Based on open-source RustDesk Server.','about.home_label':'Project homepage: '
}};
function curLang(){try{const l=localStorage.getItem('rdp-lang');return l==='en'?'en':'zh';}catch(e){return 'zh';}}
function t(k){const d=I18N[curLang()]||I18N.zh;if(d[k]!=null)return d[k];if(I18N.zh[k]!=null)return I18N.zh[k];return k;}
function applyI18n(){
  const l=curLang();document.documentElement.lang=l;
  document.querySelectorAll('[data-i18n]').forEach(el=>{const v=t(el.getAttribute('data-i18n'));if(v)el.textContent=v;});
  document.querySelectorAll('[data-i18n-ph]').forEach(el=>{el.placeholder=t(el.getAttribute('data-i18n-ph'));});
  document.querySelectorAll('[data-i18n-title]').forEach(el=>{el.title=t(el.getAttribute('data-i18n-title'));});
  document.querySelectorAll('[data-i18n-aria]').forEach(el=>{el.setAttribute('aria-label',t(el.getAttribute('data-i18n-aria')));});
  document.querySelectorAll('[data-i18n-alt]').forEach(el=>{el.alt=t(el.getAttribute('data-i18n-alt'));});
  document.querySelectorAll('[data-i18n-lines]').forEach(el=>{el.textContent=t('log.lines').replace('{n}',el.getAttribute('data-i18n-lines'));});
  document.querySelectorAll('.langbtn').forEach(b=>b.classList.toggle('active',b.getAttribute('data-lang')===l));
  if(window.__pageTitleKey){const ti=t(window.__pageTitleKey);if(ti&&ti!==window.__pageTitleKey)document.title=ti;}
}
function setLang(l){try{localStorage.setItem('rdp-lang',l==='en'?'en':'zh');}catch(e){}applyI18n();if(window.__onLangChange)window.__onLangChange();}
document.addEventListener('click',e=>{const b=e.target.closest?e.target.closest('.langbtn'):null;if(b)setLang(b.getAttribute('data-lang'));});
document.addEventListener('DOMContentLoaded',applyI18n);
</script>"#;

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh\" data-theme=\"system\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><link rel=\"icon\" type=\"image/png\" href=\"/favicon.ico\"><title>{title}</title><script>try{{document.documentElement.dataset.theme=localStorage.getItem('rdp-theme')||'system';}}catch(e){{}}</script><style>{CSS}</style></head><body>{I18N_JS}{body}</body></html>"
    )
}

pub fn login_page() -> String {
    page(
        "登录 - VantDesk 服务控制台",
        r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 class="auth-brand"><img class="auth-logo" src="/logo.png" alt="" aria-hidden="true"><span data-i18n="app.title">VantDesk 服务控制台</span></h1>
<div class="err" id="err"></div>
<label class="req" data-i18n="auth.username">用户名</label><input id="u" autocomplete="username" required>
<label class="req" data-i18n="auth.password">密码</label><input id="p" type="password" autocomplete="current-password" required>
<label class="req" data-i18n="auth.captcha">图形验证码</label><div class="cap"><input id="c" autocomplete="off" required placeholder="输入图片中的字符" data-i18n-ph="auth.cap_img_ph"><button type="button" id="capbtn" class="capbtn" title="点击刷新图形验证码" data-i18n-title="auth.cap_refresh" aria-label="刷新图形验证码" data-i18n-aria="auth.cap_aria"><img id="cap" src="/api/captcha" alt="图形验证码" data-i18n-alt="auth.cap_alt"></button><span id="capq" class="capq" style="display:none"></span></div>
<p class="muted"><button type="button" id="capmode" class="linkbtn">看不清？改用文字题</button></p>
<div id="mfa-step" style="display:none"><label data-i18n="mfa.code">双重验证动态码</label><input id="mfa-code" autocomplete="one-time-code" inputmode="numeric" placeholder="6 位动态码或恢复码" data-i18n-ph="mfa.code_ph"></div>
<button id="btn" style="width:100%" data-i18n="auth.signin">登录</button>
<p id="sso-row" style="display:none"><a href="/sso/login?kind=web"><button type="button" class="ghost" style="width:100%" data-i18n="auth.sso_btn">使用 SSO 登录</button></a></p>
<p class="muted" id="forgot-row" style="display:none"><button type="button" id="forgot-open" class="linkbtn" data-i18n="auth.forgot">忘记密码</button></p>
<div id="forgot-panel" style="display:none">
<label class="req" data-i18n="auth.forgot_account">用户名或已绑定邮箱</label><input id="forgot-account" autocomplete="username">
<label class="req" data-i18n="auth.captcha">图形验证码</label><div class="cap"><input id="forgot-captcha" autocomplete="off" placeholder="输入图片中的字符" data-i18n-ph="auth.cap_img_ph"><button type="button" id="forgot-capbtn" class="capbtn" title="点击刷新图形验证码" data-i18n-title="auth.cap_refresh" aria-label="刷新图形验证码" data-i18n-aria="auth.cap_aria"><img id="forgot-cap" alt="图形验证码" data-i18n-alt="auth.cap_alt"></button></div>
<button type="button" id="forgot-send" class="ghost" style="width:100%" data-i18n="auth.forgot_send">发送邮箱验证码</button>
<div id="forgot-step2" style="display:none">
<label class="req" data-i18n="auth.forgot_code">邮箱验证码</label><input id="forgot-code" inputmode="numeric" autocomplete="one-time-code" maxlength="6">
<label class="req" data-i18n="auth.password_min">密码（至少 6 位）</label><input id="forgot-pwd" type="password" autocomplete="new-password" minlength="6">
<button type="button" id="forgot-reset" style="width:100%" data-i18n="auth.forgot_reset">重置密码</button>
</div>
<p class="muted"><button type="button" id="forgot-close" class="linkbtn" data-i18n="auth.back_login">返回登录</button></p>
</div>
<p class="muted"><span data-i18n="auth.no_account">没有账号？</span><a href="/console/register" data-i18n="auth.signup">注册</a><span data-i18n="auth.first_admin">（首个注册用户自动成为管理员）</span></p>
</div></div>
<script>
window.__pageTitleKey='auth.login_page_title';
const cap=document.getElementById('cap');
const capq=document.getElementById('capq');
let textMode=false;
async function loadTextCap(){capq.textContent=t('auth.cap_loading');try{const r=await fetch('/api/captcha?mode=text');const j=await r.json();capq.textContent=j.question||t('auth.cap_load_fail');}catch(e){capq.textContent=t('auth.cap_load_fail');}}
function refreshCap(){if(textMode){loadTextCap();}else{cap.src='/api/captcha?t='+Date.now();}}
document.getElementById('capbtn').onclick=refreshCap;
function syncCapMode(){document.getElementById('c').placeholder=textMode?t('auth.cap_text_ph'):t('auth.cap_img_ph');document.getElementById('capbtn').style.display=textMode?'none':'';capq.style.display=textMode?'':'none';document.getElementById('capmode').textContent=textMode?t('auth.cap_to_img'):t('auth.cap_to_text');}
window.__onLangChange=syncCapMode;
document.getElementById('capmode').onclick=e=>{e.preventDefault();textMode=!textMode;document.getElementById('c').value='';syncCapMode();refreshCap();};
let mfaPending='';
document.getElementById('btn').onclick=async()=>{
  const btn=document.getElementById('btn'); if(btn.disabled)return; btn.disabled=true;
  try{
    if(mfaPending){
      const r=await fetch('/api/auth/mfa',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({pending:mfaPending,code:document.getElementById('mfa-code').value})});
      const j=await r.json();
      if(j.ok){location.href='/console';}else{document.getElementById('err').textContent=j.error||t('auth.signin_fail');document.getElementById('mfa-code').value='';document.getElementById('mfa-code').focus();btn.disabled=false;}
      return;
    }
    const r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:u.value,password:p.value,captcha:c.value})});
    const j=await r.json();
    if(j.ok){location.href='/console';}
    else if(j.mfa_required){mfaPending=j.pending;document.getElementById('mfa-step').style.display='';document.getElementById('c').disabled=true;document.getElementById('capbtn').disabled=true;document.getElementById('err').textContent='';document.getElementById('mfa-code').focus();btn.disabled=false;}
    else{document.getElementById('err').textContent=j.error||t('auth.signin_fail');refreshCap();document.getElementById('c').value='';btn.disabled=false;}
  }catch(e){document.getElementById('err').textContent=t('auth.network_err');btn.disabled=false;}
};
document.getElementById('mfa-code').addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
u.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
p.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
c.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
applyI18n();syncCapMode();
function refreshForgotCap(){document.getElementById('forgot-cap').src='/api/captcha?purpose=forgot&t='+Date.now();document.getElementById('forgot-captcha').value='';}
document.getElementById('forgot-capbtn').onclick=refreshForgotCap;
document.getElementById('forgot-open').onclick=()=>{document.getElementById('forgot-panel').style.display='';document.getElementById('forgot-account').value=u.value;refreshForgotCap();document.getElementById('forgot-account').focus();};
document.getElementById('forgot-close').onclick=()=>{document.getElementById('forgot-panel').style.display='none';document.getElementById('err').textContent='';};
document.getElementById('forgot-send').onclick=async()=>{
  const b=document.getElementById('forgot-send'); if(b.disabled)return; b.disabled=true;
  try{const r=await fetch('/api/auth/forgot',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({account:document.getElementById('forgot-account').value,captcha:document.getElementById('forgot-captcha').value})});
  const j=await r.json().catch(()=>({}));
  refreshForgotCap();
  if(j.ok){document.getElementById('err').textContent=t('auth.forgot_sent');document.getElementById('forgot-step2').style.display='';document.getElementById('forgot-code').focus();setTimeout(()=>{b.disabled=false;},60000);}
  else{document.getElementById('err').textContent=j.error||t('auth.network_err');b.disabled=false;document.getElementById('forgot-captcha').focus();}
  }catch(e){document.getElementById('err').textContent=t('auth.network_err');refreshForgotCap();b.disabled=false;}
};
document.getElementById('forgot-reset').onclick=async()=>{
  const b=document.getElementById('forgot-reset'); if(b.disabled)return; b.disabled=true;
  try{const r=await fetch('/api/auth/forgot/reset',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({account:document.getElementById('forgot-account').value,code:document.getElementById('forgot-code').value,new_password:document.getElementById('forgot-pwd').value})});
  const j=await r.json();
  if(j.ok){document.getElementById('forgot-panel').style.display='none';document.getElementById('err').textContent=t('auth.forgot_done');}
  else document.getElementById('err').textContent=j.error||t('auth.signin_fail');
  }catch(e){document.getElementById('err').textContent=t('auth.network_err');}
  b.disabled=false;
};
fetch('/api/auth/forgot/status').then(r=>r.json()).then(j=>{if(j.enabled)document.getElementById('forgot-row').style.display='';}).catch(()=>{});
fetch('/api/auth/sso/status').then(r=>r.json()).then(j=>{if(j.oidc_enabled)document.getElementById('sso-row').style.display='';}).catch(()=>{});
</script>"#,
    )
}

pub fn register_page() -> String {
    page(
        "注册 - VantDesk 服务控制台",
        r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 class="auth-brand"><img class="auth-logo" src="/logo.png" alt="" aria-hidden="true"><span data-i18n="auth.signup_title">注册账号</span></h1>
<div class="err" id="err"></div>
<label class="req" data-i18n="auth.username">用户名</label><input id="u" autocomplete="username" required>
<label class="req" data-i18n="auth.password_min">密码（至少 6 位）</label><input id="p" type="password" autocomplete="new-password" required minlength="6">
<label class="req" data-i18n="auth.captcha">图形验证码</label><div class="cap"><input id="c" autocomplete="off" required placeholder="输入图片中的字符" data-i18n-ph="auth.cap_img_ph"><button type="button" id="capbtn" class="capbtn" title="点击刷新图形验证码" data-i18n-title="auth.cap_refresh" aria-label="刷新图形验证码" data-i18n-aria="auth.cap_aria"><img id="cap" src="/api/captcha" alt="图形验证码" data-i18n-alt="auth.cap_alt"></button><span id="capq" class="capq" style="display:none"></span></div>
<p class="muted"><button type="button" id="capmode" class="linkbtn">看不清？改用文字题</button></p>
<button id="btn" style="width:100%" data-i18n="auth.signup">注册</button>
<p class="muted"><span data-i18n="auth.has_account">已有账号？</span><a href="/console/login" data-i18n="auth.signin">登录</a></p>
</div></div>
<script>
window.__pageTitleKey='auth.register_page_title';
const cap=document.getElementById('cap');
const capq=document.getElementById('capq');
let textMode=false;
async function loadTextCap(){capq.textContent=t('auth.cap_loading');try{const r=await fetch('/api/captcha?mode=text');const j=await r.json();capq.textContent=j.question||t('auth.cap_load_fail');}catch(e){capq.textContent=t('auth.cap_load_fail');}}
function refreshCap(){if(textMode){loadTextCap();}else{cap.src='/api/captcha?t='+Date.now();}}
document.getElementById('capbtn').onclick=refreshCap;
function syncCapMode(){document.getElementById('c').placeholder=textMode?t('auth.cap_text_ph'):t('auth.cap_img_ph');document.getElementById('capbtn').style.display=textMode?'none':'';capq.style.display=textMode?'':'none';document.getElementById('capmode').textContent=textMode?t('auth.cap_to_img'):t('auth.cap_to_text');}
window.__onLangChange=syncCapMode;
document.getElementById('capmode').onclick=e=>{e.preventDefault();textMode=!textMode;document.getElementById('c').value='';syncCapMode();refreshCap();};
document.getElementById('btn').onclick=async()=>{
  const btn=document.getElementById('btn'); if(btn.disabled)return; btn.disabled=true;
  try{
    const r=await fetch('/api/auth/register',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:u.value,password:p.value,captcha:c.value})});
    const j=await r.json();
    if(j.ok){location.href='/console';}else{document.getElementById('err').textContent=j.error||t('auth.signup_fail');refreshCap();document.getElementById('c').value='';btn.disabled=false;}
  }catch(e){document.getElementById('err').textContent=t('auth.network_err');btn.disabled=false;}
};
u.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
p.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
c.addEventListener('keydown',e=>{if(e.key==='Enter')btn.click();});
applyI18n();syncCapMode();
</script>"#,
    )
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn oidc_login_page(code: &str, err: &str, device_id: &str) -> String {
    let code = esc_html(code);
    let err_html = if err.is_empty() {
        String::new()
    } else {
        format!("<div class=\"err\">{}</div>", esc_html(err))
    };
    let device_html = if device_id.is_empty() {
        String::new()
    } else {
        format!(
            "<p class=\"muted\"><span data-i18n=\"auth.oidc_device\">设备</span> ID：{}</p>",
            esc_html(device_id)
        )
    };
    let mut body = format!(
        r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 data-i18n="auth.oidc_title">登录 RustDesk</h1>
<p class="muted" data-i18n="auth.oidc_desc">使用你的账号登录，登录后请返回 RustDesk 客户端。</p>
{device_html}
{err_html}
<form method="post" action="/oidc/login">
<input type="hidden" name="code" value="{code}">
<label class="req" data-i18n="auth.username">用户名</label><input name="username" autocomplete="username" required>
<label class="req" data-i18n="auth.password">密码</label><input name="password" type="password" autocomplete="current-password" required>
<label class="req" data-i18n="auth.captcha">图形验证码</label><div class="cap"><input name="captcha" id="c" autocomplete="off" placeholder="输入图片中的字符" data-i18n-ph="auth.cap_img_ph"><button type="button" id="capbtn" class="capbtn" title="点击刷新图形验证码" data-i18n-title="auth.cap_refresh" aria-label="刷新图形验证码" data-i18n-aria="auth.cap_aria"><img id="cap" src="/api/captcha" alt="图形验证码" data-i18n-alt="auth.cap_alt"></button><span id="capq" class="capq" style="display:none"></span></div>
<p class="muted"><button type="button" id="capmode" class="linkbtn">看不清？改用文字题</button></p>
<button style="width:100%" data-i18n="auth.signin">登录</button>
</form>
<p id="sso-row" style="display:none"><a href="/sso/login?kind=client&code={code}"><button type="button" class="ghost" style="width:100%" data-i18n="auth.sso_btn">使用 SSO 登录</button></a></p>
</div></div>"#
    );
    body.push_str(
        r#"<script>
window.__pageTitleKey='auth.oidc_title';
const cap=document.getElementById('cap');
const capq=document.getElementById('capq');
let textMode=false;
async function loadTextCap(){capq.textContent=t('auth.cap_loading');try{const r=await fetch('/api/captcha?mode=text');const j=await r.json();capq.textContent=j.question||t('auth.cap_load_fail');}catch(e){capq.textContent=t('auth.cap_load_fail');}}
function refreshCap(){if(textMode){loadTextCap();}else{cap.src='/api/captcha?t='+Date.now();}}
document.getElementById('capbtn').onclick=refreshCap;
function syncCapMode(){document.getElementById('c').placeholder=textMode?t('auth.cap_text_ph'):t('auth.cap_img_ph');document.getElementById('capbtn').style.display=textMode?'none':'';capq.style.display=textMode?'':'none';document.getElementById('capmode').textContent=textMode?t('auth.cap_to_img'):t('auth.cap_to_text');}
window.__onLangChange=syncCapMode;
document.getElementById('capmode').onclick=e=>{e.preventDefault();textMode=!textMode;document.getElementById('c').value='';syncCapMode();refreshCap();};
applyI18n();syncCapMode();
fetch('/api/auth/sso/status').then(r=>r.json()).then(j=>{if(j.oidc_enabled)document.getElementById('sso-row').style.display='';}).catch(()=>{});
</script>"#,
    );
    page("登录 RustDesk", &body)
}

pub fn oidc_mfa_page(pending: &str, err: &str) -> String {
    oidc_mfa_page_action(pending, err, "/oidc/mfa")
}

pub fn oidc_mfa_page_action(pending: &str, err: &str, action: &str) -> String {
    let pending = esc_html(pending);
    let err_html = if err.is_empty() {
        String::new()
    } else {
        format!("<div class=\"err\">{}</div>", esc_html(err))
    };
    page(
        "登录 RustDesk",
        &format!(
            r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 data-i18n="auth.oidc_title">登录 RustDesk</h1>
{err_html}
<form method="post" action="{action}">
<input type="hidden" name="pending" value="{pending}">
<label class="req" data-i18n="mfa.code">双重验证动态码</label><input name="code" autocomplete="one-time-code" inputmode="numeric" placeholder="6 位动态码或恢复码" data-i18n-ph="mfa.code_ph" required autofocus>
<button style="width:100%" data-i18n="auth.signin">登录</button>
</form>
</div></div>
<script>window.__pageTitleKey='auth.oidc_title';applyI18n();</script>"#
        ),
    )
}

pub fn oidc_success_page() -> String {
    page(
        "登录成功",
        r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 class="ok" data-i18n="auth.oidc_ok_title">登录成功</h1>
<p data-i18n="auth.oidc_ok_desc">请返回 RustDesk 客户端，登录状态会自动完成。可以关闭此页面。</p>
</div></div>
<script>window.__pageTitleKey='auth.oidc_ok_title';applyI18n();</script>"#,
    )
}

/// Landing page for a relay registration link. The link itself is
/// the credential (one-time token + link key in the URL), so the
/// page never logs or echoes the token/key — it only shows the
/// link's validity and the exact command to run on the relay host
/// (built in JS from location.href).
pub fn relay_register_page_html(status: &str) -> String {
    let (key, fallback) = match status {
        "valid" => (
            "relay.regpage.valid",
            "注册链接有效。在中继机器的安装目录下运行以下命令完成注册。",
        ),
        "used" => (
            "relay.regpage.used",
            "此注册链接已被使用。请在控制台重新生成一个注册链接。",
        ),
        "expired" => (
            "relay.regpage.expired",
            "此注册链接已过期。请在控制台重新生成一个注册链接。",
        ),
        _ => (
            "relay.regpage.invalid",
            "注册链接无效。请检查链接是否完整，或在控制台重新生成。",
        ),
    };
    let cls = if status == "valid" { "ok" } else { "err" };
    let cmd_block = if status == "valid" {
        r#"<p class="muted" data-i18n="relay.regpage.cmd_hint">在中继机器上，进入 relay-agent 与 hbbr 所在目录，运行：</p>
<pre id="cmd" class="changelog"></pre>
<p><button type="button" id="copybtn" data-i18n="relay.regpage.copy">复制命令</button></p>
<p class="muted" data-i18n="relay.regpage.warn">此链接含注册密钥，相当于凭证：注册完成后即失效，请勿转发或公开。</p>
<p class="muted" data-i18n="relay.regpage.win_hint">Windows 上同样在 relay-agent.exe 所在目录运行此命令（PowerShell 或 cmd）。</p>"#
    } else {
        ""
    };
    let mut body = format!(
        r#"<div class="center"><div class="langrow"><button type="button" class="langbtn ghost" data-lang="zh">中文</button><button type="button" class="langbtn ghost" data-lang="en">English</button></div><div class="card"><h1 data-i18n="relay.regpage.title">中继节点注册</h1>
<p class="{cls}" data-i18n="{key}">{fallback}</p>
{cmd_block}
</div></div>"#
    );
    body.push_str(
        r#"<script>
window.__pageTitleKey='relay.regpage.title';
var c=document.getElementById('cmd');
if(c){c.textContent='relay-agent register --link '+location.href;}
var b=document.getElementById('copybtn');
if(b){b.onclick=function(){var t=document.getElementById('cmd').textContent;function done(){b.textContent=t('relay.regpage.copied');setTimeout(function(){applyI18n();},2000);}if(navigator.clipboard&&navigator.clipboard.writeText){navigator.clipboard.writeText(t).then(done).catch(function(){fb();});}else{fb();}function fb(){var ta=document.createElement('textarea');ta.value=t;document.body.appendChild(ta);ta.select();try{document.execCommand('copy');}catch(e){}document.body.removeChild(ta);done();}};}
applyI18n();
</script>"#,
    );
    page("中继节点注册", &body)
}

pub fn console_page() -> String {
    page("VantDesk 服务控制台", CONSOLE_BODY)
}

const CONSOLE_BODY: &str = r#"
<script>
//---------------------------------------------------------------------
//
// QR Code Generator for JavaScript
//
// Copyright (c) 2009 Kazuhiko Arase
//
// URL: http://www.d-project.com/
//
// Licensed under the MIT license:
//  http://www.opensource.org/licenses/mit-license.php
//
// The word 'QR Code' is registered trademark of
// DENSO WAVE INCORPORATED
//  http://www.denso-wave.com/qrcode/faqpatent-e.html
//
//---------------------------------------------------------------------
//
// Vendored for the console and trimmed: the string renderers (table/SVG/
// img/ASCII), GIF data-URL support and createStringToBytes were removed;
// only the encoder core (addData/make/isDark/getModuleCount) is kept.
// Console payloads are pure ASCII, so the default stringToBytes is exact.

var qrcode = function() {

  //---------------------------------------------------------------------
  // qrcode
  //---------------------------------------------------------------------

  /**
   * qrcode
   * @param typeNumber 1 to 40
   * @param errorCorrectionLevel 'L','M','Q','H'
   */
  var qrcode = function(typeNumber, errorCorrectionLevel) {

    var PAD0 = 0xEC;
    var PAD1 = 0x11;

    var _typeNumber = typeNumber;
    var _errorCorrectionLevel = QRErrorCorrectionLevel[errorCorrectionLevel];
    var _modules = null;
    var _moduleCount = 0;
    var _dataCache = null;
    var _dataList = [];

    var _this = {};

    var makeImpl = function(test, maskPattern) {

      _moduleCount = _typeNumber * 4 + 17;
      _modules = function(moduleCount) {
        var modules = new Array(moduleCount);
        for (var row = 0; row < moduleCount; row += 1) {
          modules[row] = new Array(moduleCount);
          for (var col = 0; col < moduleCount; col += 1) {
            modules[row][col] = null;
          }
        }
        return modules;
      }(_moduleCount);

      setupPositionProbePattern(0, 0);
      setupPositionProbePattern(_moduleCount - 7, 0);
      setupPositionProbePattern(0, _moduleCount - 7);
      setupPositionAdjustPattern();
      setupTimingPattern();
      setupTypeInfo(test, maskPattern);

      if (_typeNumber >= 7) {
        setupTypeNumber(test);
      }

      if (_dataCache == null) {
        _dataCache = createData(_typeNumber, _errorCorrectionLevel, _dataList);
      }

      mapData(_dataCache, maskPattern);
    };

    var setupPositionProbePattern = function(row, col) {

      for (var r = -1; r <= 7; r += 1) {

        if (row + r <= -1 || _moduleCount <= row + r) continue;

        for (var c = -1; c <= 7; c += 1) {

          if (col + c <= -1 || _moduleCount <= col + c) continue;

          if ( (0 <= r && r <= 6 && (c == 0 || c == 6) )
              || (0 <= c && c <= 6 && (r == 0 || r == 6) )
              || (2 <= r && r <= 4 && 2 <= c && c <= 4) ) {
            _modules[row + r][col + c] = true;
          } else {
            _modules[row + r][col + c] = false;
          }
        }
      }
    };

    var getBestMaskPattern = function() {

      var minLostPoint = 0;
      var pattern = 0;

      for (var i = 0; i < 8; i += 1) {

        makeImpl(true, i);

        var lostPoint = QRUtil.getLostPoint(_this);

        if (i == 0 || minLostPoint > lostPoint) {
          minLostPoint = lostPoint;
          pattern = i;
        }
      }

      return pattern;
    };

    var setupTimingPattern = function() {

      for (var r = 8; r < _moduleCount - 8; r += 1) {
        if (_modules[r][6] != null) {
          continue;
        }
        _modules[r][6] = (r % 2 == 0);
      }

      for (var c = 8; c < _moduleCount - 8; c += 1) {
        if (_modules[6][c] != null) {
          continue;
        }
        _modules[6][c] = (c % 2 == 0);
      }
    };

    var setupPositionAdjustPattern = function() {

      var pos = QRUtil.getPatternPosition(_typeNumber);

      for (var i = 0; i < pos.length; i += 1) {

        for (var j = 0; j < pos.length; j += 1) {

          var row = pos[i];
          var col = pos[j];

          if (_modules[row][col] != null) {
            continue;
          }

          for (var r = -2; r <= 2; r += 1) {

            for (var c = -2; c <= 2; c += 1) {

              if (r == -2 || r == 2 || c == -2 || c == 2
                  || (r == 0 && c == 0) ) {
                _modules[row + r][col + c] = true;
              } else {
                _modules[row + r][col + c] = false;
              }
            }
          }
        }
      }
    };

    var setupTypeNumber = function(test) {

      var bits = QRUtil.getBCHTypeNumber(_typeNumber);

      for (var i = 0; i < 18; i += 1) {
        var mod = (!test && ( (bits >> i) & 1) == 1);
        _modules[Math.floor(i / 3)][i % 3 + _moduleCount - 8 - 3] = mod;
      }

      for (var i = 0; i < 18; i += 1) {
        var mod = (!test && ( (bits >> i) & 1) == 1);
        _modules[i % 3 + _moduleCount - 8 - 3][Math.floor(i / 3)] = mod;
      }
    };

    var setupTypeInfo = function(test, maskPattern) {

      var data = (_errorCorrectionLevel << 3) | maskPattern;
      var bits = QRUtil.getBCHTypeInfo(data);

      // vertical
      for (var i = 0; i < 15; i += 1) {

        var mod = (!test && ( (bits >> i) & 1) == 1);

        if (i < 6) {
          _modules[i][8] = mod;
        } else if (i < 8) {
          _modules[i + 1][8] = mod;
        } else {
          _modules[_moduleCount - 15 + i][8] = mod;
        }
      }

      // horizontal
      for (var i = 0; i < 15; i += 1) {

        var mod = (!test && ( (bits >> i) & 1) == 1);

        if (i < 8) {
          _modules[8][_moduleCount - i - 1] = mod;
        } else if (i < 9) {
          _modules[8][15 - i - 1 + 1] = mod;
        } else {
          _modules[8][15 - i - 1] = mod;
        }
      }

      // fixed module
      _modules[_moduleCount - 8][8] = (!test);
    };

    var mapData = function(data, maskPattern) {

      var inc = -1;
      var row = _moduleCount - 1;
      var bitIndex = 7;
      var byteIndex = 0;
      var maskFunc = QRUtil.getMaskFunction(maskPattern);

      for (var col = _moduleCount - 1; col > 0; col -= 2) {

        if (col == 6) col -= 1;

        while (true) {

          for (var c = 0; c < 2; c += 1) {

            if (_modules[row][col - c] == null) {

              var dark = false;

              if (byteIndex < data.length) {
                dark = ( ( (data[byteIndex] >>> bitIndex) & 1) == 1);
              }

              var mask = maskFunc(row, col - c);

              if (mask) {
                dark = !dark;
              }

              _modules[row][col - c] = dark;
              bitIndex -= 1;

              if (bitIndex == -1) {
                byteIndex += 1;
                bitIndex = 7;
              }
            }
          }

          row += inc;

          if (row < 0 || _moduleCount <= row) {
            row -= inc;
            inc = -inc;
            break;
          }
        }
      }
    };

    var createBytes = function(buffer, rsBlocks) {

      var offset = 0;

      var maxDcCount = 0;
      var maxEcCount = 0;

      var dcdata = new Array(rsBlocks.length);
      var ecdata = new Array(rsBlocks.length);

      for (var r = 0; r < rsBlocks.length; r += 1) {

        var dcCount = rsBlocks[r].dataCount;
        var ecCount = rsBlocks[r].totalCount - dcCount;

        maxDcCount = Math.max(maxDcCount, dcCount);
        maxEcCount = Math.max(maxEcCount, ecCount);

        dcdata[r] = new Array(dcCount);

        for (var i = 0; i < dcdata[r].length; i += 1) {
          dcdata[r][i] = 0xff & buffer.getBuffer()[i + offset];
        }
        offset += dcCount;

        var rsPoly = QRUtil.getErrorCorrectPolynomial(ecCount);
        var rawPoly = qrPolynomial(dcdata[r], rsPoly.getLength() - 1);

        var modPoly = rawPoly.mod(rsPoly);
        ecdata[r] = new Array(rsPoly.getLength() - 1);
        for (var i = 0; i < ecdata[r].length; i += 1) {
          var modIndex = i + modPoly.getLength() - ecdata[r].length;
          ecdata[r][i] = (modIndex >= 0)? modPoly.getAt(modIndex) : 0;
        }
      }

      var totalCodeCount = 0;
      for (var i = 0; i < rsBlocks.length; i += 1) {
        totalCodeCount += rsBlocks[i].totalCount;
      }

      var data = new Array(totalCodeCount);
      var index = 0;

      for (var i = 0; i < maxDcCount; i += 1) {
        for (var r = 0; r < rsBlocks.length; r += 1) {
          if (i < dcdata[r].length) {
            data[index] = dcdata[r][i];
            index += 1;
          }
        }
      }

      for (var i = 0; i < maxEcCount; i += 1) {
        for (var r = 0; r < rsBlocks.length; r += 1) {
          if (i < ecdata[r].length) {
            data[index] = ecdata[r][i];
            index += 1;
          }
        }
      }

      return data;
    };

    var createData = function(typeNumber, errorCorrectionLevel, dataList) {

      var rsBlocks = QRRSBlock.getRSBlocks(typeNumber, errorCorrectionLevel);

      var buffer = qrBitBuffer();

      for (var i = 0; i < dataList.length; i += 1) {
        var data = dataList[i];
        buffer.put(data.getMode(), 4);
        buffer.put(data.getLength(), QRUtil.getLengthInBits(data.getMode(), typeNumber) );
        data.write(buffer);
      }

      // calc num max data.
      var totalDataCount = 0;
      for (var i = 0; i < rsBlocks.length; i += 1) {
        totalDataCount += rsBlocks[i].dataCount;
      }

      if (buffer.getLengthInBits() > totalDataCount * 8) {
        throw 'code length overflow. ('
          + buffer.getLengthInBits()
          + '>'
          + totalDataCount * 8
          + ')';
      }

      // end code
      if (buffer.getLengthInBits() + 4 <= totalDataCount * 8) {
        buffer.put(0, 4);
      }

      // padding
      while (buffer.getLengthInBits() % 8 != 0) {
        buffer.putBit(false);
      }

      // padding
      while (true) {

        if (buffer.getLengthInBits() >= totalDataCount * 8) {
          break;
        }
        buffer.put(PAD0, 8);

        if (buffer.getLengthInBits() >= totalDataCount * 8) {
          break;
        }
        buffer.put(PAD1, 8);
      }

      return createBytes(buffer, rsBlocks);
    };

    _this.addData = function(data, mode) {

      mode = mode || 'Byte';

      var newData = null;

      switch(mode) {
      case 'Numeric' :
        newData = qrNumber(data);
        break;
      case 'Alphanumeric' :
        newData = qrAlphaNum(data);
        break;
      case 'Byte' :
        newData = qr8BitByte(data);
        break;
      case 'Kanji' :
        newData = qrKanji(data);
        break;
      default :
        throw 'mode:' + mode;
      }

      _dataList.push(newData);
      _dataCache = null;
    };

    _this.isDark = function(row, col) {
      if (row < 0 || _moduleCount <= row || col < 0 || _moduleCount <= col) {
        throw row + ',' + col;
      }
      return _modules[row][col];
    };

    _this.getModuleCount = function() {
      return _moduleCount;
    };

    _this.make = function() {
      if (_typeNumber < 1) {
        var typeNumber = 1;

        for (; typeNumber < 40; typeNumber++) {
          var rsBlocks = QRRSBlock.getRSBlocks(typeNumber, _errorCorrectionLevel);
          var buffer = qrBitBuffer();

          for (var i = 0; i < _dataList.length; i++) {
            var data = _dataList[i];
            buffer.put(data.getMode(), 4);
            buffer.put(data.getLength(), QRUtil.getLengthInBits(data.getMode(), typeNumber) );
            data.write(buffer);
          }

          var totalDataCount = 0;
          for (var i = 0; i < rsBlocks.length; i++) {
            totalDataCount += rsBlocks[i].dataCount;
          }

          if (buffer.getLengthInBits() <= totalDataCount * 8) {
            break;
          }
        }

        _typeNumber = typeNumber;
      }

      makeImpl(false, getBestMaskPattern() );
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // qrcode.stringToBytes
  //---------------------------------------------------------------------

  qrcode.stringToBytesFuncs = {
    'default' : function(s) {
      var bytes = [];
      for (var i = 0; i < s.length; i += 1) {
        var c = s.charCodeAt(i);
        bytes.push(c & 0xff);
      }
      return bytes;
    }
  };

  qrcode.stringToBytes = qrcode.stringToBytesFuncs['default'];

  //---------------------------------------------------------------------
  // QRMode
  //---------------------------------------------------------------------

  var QRMode = {
    MODE_NUMBER :    1 << 0,
    MODE_ALPHA_NUM : 1 << 1,
    MODE_8BIT_BYTE : 1 << 2,
    MODE_KANJI :     1 << 3
  };

  //---------------------------------------------------------------------
  // QRErrorCorrectionLevel
  //---------------------------------------------------------------------

  var QRErrorCorrectionLevel = {
    L : 1,
    M : 0,
    Q : 3,
    H : 2
  };

  //---------------------------------------------------------------------
  // QRMaskPattern
  //---------------------------------------------------------------------

  var QRMaskPattern = {
    PATTERN000 : 0,
    PATTERN001 : 1,
    PATTERN010 : 2,
    PATTERN011 : 3,
    PATTERN100 : 4,
    PATTERN101 : 5,
    PATTERN110 : 6,
    PATTERN111 : 7
  };

  //---------------------------------------------------------------------
  // QRUtil
  //---------------------------------------------------------------------

  var QRUtil = function() {

    var PATTERN_POSITION_TABLE = [
      [],
      [6, 18],
      [6, 22],
      [6, 26],
      [6, 30],
      [6, 34],
      [6, 22, 38],
      [6, 24, 42],
      [6, 26, 46],
      [6, 28, 50],
      [6, 30, 54],
      [6, 32, 58],
      [6, 34, 62],
      [6, 26, 46, 66],
      [6, 26, 48, 70],
      [6, 26, 50, 74],
      [6, 30, 54, 78],
      [6, 30, 56, 82],
      [6, 30, 58, 86],
      [6, 34, 62, 90],
      [6, 28, 50, 72, 94],
      [6, 26, 50, 74, 98],
      [6, 30, 54, 78, 102],
      [6, 28, 54, 80, 106],
      [6, 32, 58, 84, 110],
      [6, 30, 58, 86, 114],
      [6, 34, 62, 90, 118],
      [6, 26, 50, 74, 98, 122],
      [6, 30, 54, 78, 102, 126],
      [6, 26, 52, 78, 104, 130],
      [6, 30, 56, 82, 108, 134],
      [6, 34, 60, 86, 112, 138],
      [6, 30, 58, 86, 114, 142],
      [6, 34, 62, 90, 118, 146],
      [6, 30, 54, 78, 102, 126, 150],
      [6, 24, 50, 76, 102, 128, 154],
      [6, 28, 54, 80, 106, 132, 158],
      [6, 32, 58, 84, 110, 136, 162],
      [6, 26, 54, 82, 110, 138, 166],
      [6, 30, 58, 86, 114, 142, 170]
    ];
    var G15 = (1 << 10) | (1 << 8) | (1 << 5) | (1 << 4) | (1 << 2) | (1 << 1) | (1 << 0);
    var G18 = (1 << 12) | (1 << 11) | (1 << 10) | (1 << 9) | (1 << 8) | (1 << 5) | (1 << 2) | (1 << 0);
    var G15_MASK = (1 << 14) | (1 << 12) | (1 << 10) | (1 << 4) | (1 << 1);

    var _this = {};

    var getBCHDigit = function(data) {
      var digit = 0;
      while (data != 0) {
        digit += 1;
        data >>>= 1;
      }
      return digit;
    };

    _this.getBCHTypeInfo = function(data) {
      var d = data << 10;
      while (getBCHDigit(d) - getBCHDigit(G15) >= 0) {
        d ^= (G15 << (getBCHDigit(d) - getBCHDigit(G15) ) );
      }
      return ( (data << 10) | d) ^ G15_MASK;
    };

    _this.getBCHTypeNumber = function(data) {
      var d = data << 12;
      while (getBCHDigit(d) - getBCHDigit(G18) >= 0) {
        d ^= (G18 << (getBCHDigit(d) - getBCHDigit(G18) ) );
      }
      return (data << 12) | d;
    };

    _this.getPatternPosition = function(typeNumber) {
      return PATTERN_POSITION_TABLE[typeNumber - 1];
    };

    _this.getMaskFunction = function(maskPattern) {

      switch (maskPattern) {

      case QRMaskPattern.PATTERN000 :
        return function(i, j) { return (i + j) % 2 == 0; };
      case QRMaskPattern.PATTERN001 :
        return function(i, j) { return i % 2 == 0; };
      case QRMaskPattern.PATTERN010 :
        return function(i, j) { return j % 3 == 0; };
      case QRMaskPattern.PATTERN011 :
        return function(i, j) { return (i + j) % 3 == 0; };
      case QRMaskPattern.PATTERN100 :
        return function(i, j) { return (Math.floor(i / 2) + Math.floor(j / 3) ) % 2 == 0; };
      case QRMaskPattern.PATTERN101 :
        return function(i, j) { return (i * j) % 2 + (i * j) % 3 == 0; };
      case QRMaskPattern.PATTERN110 :
        return function(i, j) { return ( (i * j) % 2 + (i * j) % 3) % 2 == 0; };
      case QRMaskPattern.PATTERN111 :
        return function(i, j) { return ( (i * j) % 3 + (i + j) % 2) % 2 == 0; };

      default :
        throw 'bad maskPattern:' + maskPattern;
      }
    };

    _this.getErrorCorrectPolynomial = function(errorCorrectLength) {
      var a = qrPolynomial([1], 0);
      for (var i = 0; i < errorCorrectLength; i += 1) {
        a = a.multiply(qrPolynomial([1, QRMath.gexp(i)], 0) );
      }
      return a;
    };

    _this.getLengthInBits = function(mode, type) {

      if (1 <= type && type < 10) {

        // 1 - 9

        switch(mode) {
        case QRMode.MODE_NUMBER    : return 10;
        case QRMode.MODE_ALPHA_NUM : return 9;
        case QRMode.MODE_8BIT_BYTE : return 8;
        case QRMode.MODE_KANJI     : return 8;
        default :
          throw 'mode:' + mode;
        }

      } else if (type < 27) {

        // 10 - 26

        switch(mode) {
        case QRMode.MODE_NUMBER    : return 12;
        case QRMode.MODE_ALPHA_NUM : return 11;
        case QRMode.MODE_8BIT_BYTE : return 16;
        case QRMode.MODE_KANJI     : return 10;
        default :
          throw 'mode:' + mode;
        }

      } else if (type < 41) {

        // 27 - 40

        switch(mode) {
        case QRMode.MODE_NUMBER    : return 14;
        case QRMode.MODE_ALPHA_NUM : return 13;
        case QRMode.MODE_8BIT_BYTE : return 16;
        case QRMode.MODE_KANJI     : return 12;
        default :
          throw 'mode:' + mode;
        }

      } else {
        throw 'type:' + type;
      }
    };

    _this.getLostPoint = function(qrcode) {

      var moduleCount = qrcode.getModuleCount();

      var lostPoint = 0;

      // LEVEL1

      for (var row = 0; row < moduleCount; row += 1) {
        for (var col = 0; col < moduleCount; col += 1) {

          var sameCount = 0;
          var dark = qrcode.isDark(row, col);

          for (var r = -1; r <= 1; r += 1) {

            if (row + r < 0 || moduleCount <= row + r) {
              continue;
            }

            for (var c = -1; c <= 1; c += 1) {

              if (col + c < 0 || moduleCount <= col + c) {
                continue;
              }

              if (r == 0 && c == 0) {
                continue;
              }

              if (dark == qrcode.isDark(row + r, col + c) ) {
                sameCount += 1;
              }
            }
          }

          if (sameCount > 5) {
            lostPoint += (3 + sameCount - 5);
          }
        }
      };

      // LEVEL2

      for (var row = 0; row < moduleCount - 1; row += 1) {
        for (var col = 0; col < moduleCount - 1; col += 1) {
          var count = 0;
          if (qrcode.isDark(row, col) ) count += 1;
          if (qrcode.isDark(row + 1, col) ) count += 1;
          if (qrcode.isDark(row, col + 1) ) count += 1;
          if (qrcode.isDark(row + 1, col + 1) ) count += 1;
          if (count == 0 || count == 4) {
            lostPoint += 3;
          }
        }
      }

      // LEVEL3

      for (var row = 0; row < moduleCount; row += 1) {
        for (var col = 0; col < moduleCount - 6; col += 1) {
          if (qrcode.isDark(row, col)
              && !qrcode.isDark(row, col + 1)
              &&  qrcode.isDark(row, col + 2)
              &&  qrcode.isDark(row, col + 3)
              &&  qrcode.isDark(row, col + 4)
              && !qrcode.isDark(row, col + 5)
              &&  qrcode.isDark(row, col + 6) ) {
            lostPoint += 40;
          }
        }
      }

      for (var col = 0; col < moduleCount; col += 1) {
        for (var row = 0; row < moduleCount - 6; row += 1) {
          if (qrcode.isDark(row, col)
              && !qrcode.isDark(row + 1, col)
              &&  qrcode.isDark(row + 2, col)
              &&  qrcode.isDark(row + 3, col)
              &&  qrcode.isDark(row + 4, col)
              && !qrcode.isDark(row + 5, col)
              &&  qrcode.isDark(row + 6, col) ) {
            lostPoint += 40;
          }
        }
      }

      // LEVEL4

      var darkCount = 0;

      for (var col = 0; col < moduleCount; col += 1) {
        for (var row = 0; row < moduleCount; row += 1) {
          if (qrcode.isDark(row, col) ) {
            darkCount += 1;
          }
        }
      }

      var ratio = Math.abs(100 * darkCount / moduleCount / moduleCount - 50) / 5;
      lostPoint += ratio * 10;

      return lostPoint;
    };

    return _this;
  }();

  //---------------------------------------------------------------------
  // QRMath
  //---------------------------------------------------------------------

  var QRMath = function() {

    var EXP_TABLE = new Array(256);
    var LOG_TABLE = new Array(256);

    // initialize tables
    for (var i = 0; i < 8; i += 1) {
      EXP_TABLE[i] = 1 << i;
    }
    for (var i = 8; i < 256; i += 1) {
      EXP_TABLE[i] = EXP_TABLE[i - 4]
        ^ EXP_TABLE[i - 5]
        ^ EXP_TABLE[i - 6]
        ^ EXP_TABLE[i - 8];
    }
    for (var i = 0; i < 255; i += 1) {
      LOG_TABLE[EXP_TABLE[i] ] = i;
    }

    var _this = {};

    _this.glog = function(n) {

      if (n < 1) {
        throw 'glog(' + n + ')';
      }

      return LOG_TABLE[n];
    };

    _this.gexp = function(n) {

      while (n < 0) {
        n += 255;
      }

      while (n >= 256) {
        n -= 255;
      }

      return EXP_TABLE[n];
    };

    return _this;
  }();

  //---------------------------------------------------------------------
  // qrPolynomial
  //---------------------------------------------------------------------

  function qrPolynomial(num, shift) {

    if (typeof num.length == 'undefined') {
      throw num.length + '/' + shift;
    }

    var _num = function() {
      var offset = 0;
      while (offset < num.length && num[offset] == 0) {
        offset += 1;
      }
      var _num = new Array(num.length - offset + shift);
      for (var i = 0; i < num.length - offset; i += 1) {
        _num[i] = num[i + offset];
      }
      return _num;
    }();

    var _this = {};

    _this.getAt = function(index) {
      return _num[index];
    };

    _this.getLength = function() {
      return _num.length;
    };

    _this.multiply = function(e) {

      var num = new Array(_this.getLength() + e.getLength() - 1);

      for (var i = 0; i < _this.getLength(); i += 1) {
        for (var j = 0; j < e.getLength(); j += 1) {
          num[i + j] ^= QRMath.gexp(QRMath.glog(_this.getAt(i) ) + QRMath.glog(e.getAt(j) ) );
        }
      }

      return qrPolynomial(num, 0);
    };

    _this.mod = function(e) {

      if (_this.getLength() - e.getLength() < 0) {
        return _this;
      }

      var ratio = QRMath.glog(_this.getAt(0) ) - QRMath.glog(e.getAt(0) );

      var num = new Array(_this.getLength() );
      for (var i = 0; i < _this.getLength(); i += 1) {
        num[i] = _this.getAt(i);
      }

      for (var i = 0; i < e.getLength(); i += 1) {
        num[i] ^= QRMath.gexp(QRMath.glog(e.getAt(i) ) + ratio);
      }

      // recursive call
      return qrPolynomial(num, 0).mod(e);
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // QRRSBlock
  //---------------------------------------------------------------------

  var QRRSBlock = function() {

    var RS_BLOCK_TABLE = [

      // L
      // M
      // Q
      // H

      // 1
      [1, 26, 19],
      [1, 26, 16],
      [1, 26, 13],
      [1, 26, 9],

      // 2
      [1, 44, 34],
      [1, 44, 28],
      [1, 44, 22],
      [1, 44, 16],

      // 3
      [1, 70, 55],
      [1, 70, 44],
      [2, 35, 17],
      [2, 35, 13],

      // 4
      [1, 100, 80],
      [2, 50, 32],
      [2, 50, 24],
      [4, 25, 9],

      // 5
      [1, 134, 108],
      [2, 67, 43],
      [2, 33, 15, 2, 34, 16],
      [2, 33, 11, 2, 34, 12],

      // 6
      [2, 86, 68],
      [4, 43, 27],
      [4, 43, 19],
      [4, 43, 15],

      // 7
      [2, 98, 78],
      [4, 49, 31],
      [2, 32, 14, 4, 33, 15],
      [4, 39, 13, 1, 40, 14],

      // 8
      [2, 121, 97],
      [2, 60, 38, 2, 61, 39],
      [4, 40, 18, 2, 41, 19],
      [4, 40, 14, 2, 41, 15],

      // 9
      [2, 146, 116],
      [3, 58, 36, 2, 59, 37],
      [4, 36, 16, 4, 37, 17],
      [4, 36, 12, 4, 37, 13],

      // 10
      [2, 86, 68, 2, 87, 69],
      [4, 69, 43, 1, 70, 44],
      [6, 43, 19, 2, 44, 20],
      [6, 43, 15, 2, 44, 16],

      // 11
      [4, 101, 81],
      [1, 80, 50, 4, 81, 51],
      [4, 50, 22, 4, 51, 23],
      [3, 36, 12, 8, 37, 13],

      // 12
      [2, 116, 92, 2, 117, 93],
      [6, 58, 36, 2, 59, 37],
      [4, 46, 20, 6, 47, 21],
      [7, 42, 14, 4, 43, 15],

      // 13
      [4, 133, 107],
      [8, 59, 37, 1, 60, 38],
      [8, 44, 20, 4, 45, 21],
      [12, 33, 11, 4, 34, 12],

      // 14
      [3, 145, 115, 1, 146, 116],
      [4, 64, 40, 5, 65, 41],
      [11, 36, 16, 5, 37, 17],
      [11, 36, 12, 5, 37, 13],

      // 15
      [5, 109, 87, 1, 110, 88],
      [5, 65, 41, 5, 66, 42],
      [5, 54, 24, 7, 55, 25],
      [11, 36, 12, 7, 37, 13],

      // 16
      [5, 122, 98, 1, 123, 99],
      [7, 73, 45, 3, 74, 46],
      [15, 43, 19, 2, 44, 20],
      [3, 45, 15, 13, 46, 16],

      // 17
      [1, 135, 107, 5, 136, 108],
      [10, 74, 46, 1, 75, 47],
      [1, 50, 22, 15, 51, 23],
      [2, 42, 14, 17, 43, 15],

      // 18
      [5, 150, 120, 1, 151, 121],
      [9, 69, 43, 4, 70, 44],
      [17, 50, 22, 1, 51, 23],
      [2, 42, 14, 19, 43, 15],

      // 19
      [3, 141, 113, 4, 142, 114],
      [3, 70, 44, 11, 71, 45],
      [17, 47, 21, 4, 48, 22],
      [9, 39, 13, 16, 40, 14],

      // 20
      [3, 135, 107, 5, 136, 108],
      [3, 67, 41, 13, 68, 42],
      [15, 54, 24, 5, 55, 25],
      [15, 43, 15, 10, 44, 16],

      // 21
      [4, 144, 116, 4, 145, 117],
      [17, 68, 42],
      [17, 50, 22, 6, 51, 23],
      [19, 46, 16, 6, 47, 17],

      // 22
      [2, 139, 111, 7, 140, 112],
      [17, 74, 46],
      [7, 54, 24, 16, 55, 25],
      [34, 37, 13],

      // 23
      [4, 151, 121, 5, 152, 122],
      [4, 75, 47, 14, 76, 48],
      [11, 54, 24, 14, 55, 25],
      [16, 45, 15, 14, 46, 16],

      // 24
      [6, 147, 117, 4, 148, 118],
      [6, 73, 45, 14, 74, 46],
      [11, 54, 24, 16, 55, 25],
      [30, 46, 16, 2, 47, 17],

      // 25
      [8, 132, 106, 4, 133, 107],
      [8, 75, 47, 13, 76, 48],
      [7, 54, 24, 22, 55, 25],
      [22, 45, 15, 13, 46, 16],

      // 26
      [10, 142, 114, 2, 143, 115],
      [19, 74, 46, 4, 75, 47],
      [28, 50, 22, 6, 51, 23],
      [33, 46, 16, 4, 47, 17],

      // 27
      [8, 152, 122, 4, 153, 123],
      [22, 73, 45, 3, 74, 46],
      [8, 53, 23, 26, 54, 24],
      [12, 45, 15, 28, 46, 16],

      // 28
      [3, 147, 117, 10, 148, 118],
      [3, 73, 45, 23, 74, 46],
      [4, 54, 24, 31, 55, 25],
      [11, 45, 15, 31, 46, 16],

      // 29
      [7, 146, 116, 7, 147, 117],
      [21, 73, 45, 7, 74, 46],
      [1, 53, 23, 37, 54, 24],
      [19, 45, 15, 26, 46, 16],

      // 30
      [5, 145, 115, 10, 146, 116],
      [19, 75, 47, 10, 76, 48],
      [15, 54, 24, 25, 55, 25],
      [23, 45, 15, 25, 46, 16],

      // 31
      [13, 145, 115, 3, 146, 116],
      [2, 74, 46, 29, 75, 47],
      [42, 54, 24, 1, 55, 25],
      [23, 45, 15, 28, 46, 16],

      // 32
      [17, 145, 115],
      [10, 74, 46, 23, 75, 47],
      [10, 54, 24, 35, 55, 25],
      [19, 45, 15, 35, 46, 16],

      // 33
      [17, 145, 115, 1, 146, 116],
      [14, 74, 46, 21, 75, 47],
      [29, 54, 24, 19, 55, 25],
      [11, 45, 15, 46, 46, 16],

      // 34
      [13, 145, 115, 6, 146, 116],
      [14, 74, 46, 23, 75, 47],
      [44, 54, 24, 7, 55, 25],
      [59, 46, 16, 1, 47, 17],

      // 35
      [12, 151, 121, 7, 152, 122],
      [12, 75, 47, 26, 76, 48],
      [39, 54, 24, 14, 55, 25],
      [22, 45, 15, 41, 46, 16],

      // 36
      [6, 151, 121, 14, 152, 122],
      [6, 75, 47, 34, 76, 48],
      [46, 54, 24, 10, 55, 25],
      [2, 45, 15, 64, 46, 16],

      // 37
      [17, 152, 122, 4, 153, 123],
      [29, 74, 46, 14, 75, 47],
      [49, 54, 24, 10, 55, 25],
      [24, 45, 15, 46, 46, 16],

      // 38
      [4, 152, 122, 18, 153, 123],
      [13, 74, 46, 32, 75, 47],
      [48, 54, 24, 14, 55, 25],
      [42, 45, 15, 32, 46, 16],

      // 39
      [20, 147, 117, 4, 148, 118],
      [40, 75, 47, 7, 76, 48],
      [43, 54, 24, 22, 55, 25],
      [10, 45, 15, 67, 46, 16],

      // 40
      [19, 148, 118, 6, 149, 119],
      [18, 75, 47, 31, 76, 48],
      [34, 54, 24, 34, 55, 25],
      [20, 45, 15, 61, 46, 16]
    ];

    var qrRSBlock = function(totalCount, dataCount) {
      var _this = {};
      _this.totalCount = totalCount;
      _this.dataCount = dataCount;
      return _this;
    };

    var _this = {};

    var getRsBlockTable = function(typeNumber, errorCorrectionLevel) {

      switch(errorCorrectionLevel) {
      case QRErrorCorrectionLevel.L :
        return RS_BLOCK_TABLE[(typeNumber - 1) * 4 + 0];
      case QRErrorCorrectionLevel.M :
        return RS_BLOCK_TABLE[(typeNumber - 1) * 4 + 1];
      case QRErrorCorrectionLevel.Q :
        return RS_BLOCK_TABLE[(typeNumber - 1) * 4 + 2];
      case QRErrorCorrectionLevel.H :
        return RS_BLOCK_TABLE[(typeNumber - 1) * 4 + 3];
      default :
        return undefined;
      }
    };

    _this.getRSBlocks = function(typeNumber, errorCorrectionLevel) {

      var rsBlock = getRsBlockTable(typeNumber, errorCorrectionLevel);

      if (typeof rsBlock == 'undefined') {
        throw 'bad rs block @ typeNumber:' + typeNumber +
            '/errorCorrectionLevel:' + errorCorrectionLevel;
      }

      var length = rsBlock.length / 3;

      var list = [];

      for (var i = 0; i < length; i += 1) {

        var count = rsBlock[i * 3 + 0];
        var totalCount = rsBlock[i * 3 + 1];
        var dataCount = rsBlock[i * 3 + 2];

        for (var j = 0; j < count; j += 1) {
          list.push(qrRSBlock(totalCount, dataCount) );
        }
      }

      return list;
    };

    return _this;
  }();

  //---------------------------------------------------------------------
  // qrBitBuffer
  //---------------------------------------------------------------------

  var qrBitBuffer = function() {

    var _buffer = [];
    var _length = 0;

    var _this = {};

    _this.getBuffer = function() {
      return _buffer;
    };

    _this.getAt = function(index) {
      var bufIndex = Math.floor(index / 8);
      return ( (_buffer[bufIndex] >>> (7 - index % 8) ) & 1) == 1;
    };

    _this.put = function(num, length) {
      for (var i = 0; i < length; i += 1) {
        _this.putBit( ( (num >>> (length - i - 1) ) & 1) == 1);
      }
    };

    _this.getLengthInBits = function() {
      return _length;
    };

    _this.putBit = function(bit) {

      var bufIndex = Math.floor(_length / 8);
      if (_buffer.length <= bufIndex) {
        _buffer.push(0);
      }

      if (bit) {
        _buffer[bufIndex] |= (0x80 >>> (_length % 8) );
      }

      _length += 1;
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // qrNumber
  //---------------------------------------------------------------------

  var qrNumber = function(data) {

    var _mode = QRMode.MODE_NUMBER;
    var _data = data;

    var _this = {};

    _this.getMode = function() {
      return _mode;
    };

    _this.getLength = function(buffer) {
      return _data.length;
    };

    _this.write = function(buffer) {

      var data = _data;

      var i = 0;

      while (i + 2 < data.length) {
        buffer.put(strToNum(data.substring(i, i + 3) ), 10);
        i += 3;
      }

      if (i < data.length) {
        if (data.length - i == 1) {
          buffer.put(strToNum(data.substring(i, i + 1) ), 4);
        } else if (data.length - i == 2) {
          buffer.put(strToNum(data.substring(i, i + 2) ), 7);
        }
      }
    };

    var strToNum = function(s) {
      var num = 0;
      for (var i = 0; i < s.length; i += 1) {
        num = num * 10 + chatToNum(s.charAt(i) );
      }
      return num;
    };

    var chatToNum = function(c) {
      if ('0' <= c && c <= '9') {
        return c.charCodeAt(0) - '0'.charCodeAt(0);
      }
      throw 'illegal char :' + c;
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // qrAlphaNum
  //---------------------------------------------------------------------

  var qrAlphaNum = function(data) {

    var _mode = QRMode.MODE_ALPHA_NUM;
    var _data = data;

    var _this = {};

    _this.getMode = function() {
      return _mode;
    };

    _this.getLength = function(buffer) {
      return _data.length;
    };

    _this.write = function(buffer) {

      var s = _data;

      var i = 0;

      while (i + 1 < s.length) {
        buffer.put(
          getCode(s.charAt(i) ) * 45 +
          getCode(s.charAt(i + 1) ), 11);
        i += 2;
      }

      if (i < s.length) {
        buffer.put(getCode(s.charAt(i) ), 6);
      }
    };

    var getCode = function(c) {

      if ('0' <= c && c <= '9') {
        return c.charCodeAt(0) - '0'.charCodeAt(0);
      } else if ('A' <= c && c <= 'Z') {
        return c.charCodeAt(0) - 'A'.charCodeAt(0) + 10;
      } else {
        switch (c) {
        case ' ' : return 36;
        case '$' : return 37;
        case '%' : return 38;
        case '*' : return 39;
        case '+' : return 40;
        case '-' : return 41;
        case '.' : return 42;
        case '/' : return 43;
        case ':' : return 44;
        default :
          throw 'illegal char :' + c;
        }
      }
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // qr8BitByte
  //---------------------------------------------------------------------

  var qr8BitByte = function(data) {

    var _mode = QRMode.MODE_8BIT_BYTE;
    var _data = data;
    var _bytes = qrcode.stringToBytes(data);

    var _this = {};

    _this.getMode = function() {
      return _mode;
    };

    _this.getLength = function(buffer) {
      return _bytes.length;
    };

    _this.write = function(buffer) {
      for (var i = 0; i < _bytes.length; i += 1) {
        buffer.put(_bytes[i], 8);
      }
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // qrKanji
  //---------------------------------------------------------------------

  var qrKanji = function(data) {

    var _mode = QRMode.MODE_KANJI;
    var _data = data;

    var stringToBytes = qrcode.stringToBytesFuncs['SJIS'];
    if (!stringToBytes) {
      throw 'sjis not supported.';
    }
    !function(c, code) {
      // self test for sjis support.
      var test = stringToBytes(c);
      if (test.length != 2 || ( (test[0] << 8) | test[1]) != code) {
        throw 'sjis not supported.';
      }
    }('\u53cb', 0x9746);

    var _bytes = stringToBytes(data);

    var _this = {};

    _this.getMode = function() {
      return _mode;
    };

    _this.getLength = function(buffer) {
      return ~~(_bytes.length / 2);
    };

    _this.write = function(buffer) {

      var data = _bytes;

      var i = 0;

      while (i + 1 < data.length) {

        var c = ( (0xff & data[i]) << 8) | (0xff & data[i + 1]);

        if (0x8140 <= c && c <= 0x9FFC) {
          c -= 0x8140;
        } else if (0xE040 <= c && c <= 0xEBBF) {
          c -= 0xC140;
        } else {
          throw 'illegal char at ' + (i + 1) + '/' + c;
        }

        c = ( (c >>> 8) & 0xff) * 0xC0 + (c & 0xff);

        buffer.put(c, 13);

        i += 2;
      }

      if (i < data.length) {
        throw 'illegal char at ' + (i + 1);
      }
    };

    return _this;
  };

  //---------------------------------------------------------------------
  // returns qrcode function.

  return qrcode;
}();
</script>
<div class="layout">
<div class="sb-overlay" id="sb-overlay"></div>
<aside class="sidebar" id="sidebar">
<div class="sb-brand"><img class="sb-logo" src="/logo.png" alt="" aria-hidden="true"><h1 data-i18n="app.title">VantDesk 服务控制台</h1></div>
<nav aria-label="主导航" data-i18n-aria="nav.label">
<button data-s="overview" class="adminonly active" title="概览" data-i18n-title="nav.overview"><span class="nav-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2" width="5" height="5" rx="1"/><rect x="9" y="2" width="5" height="5" rx="1"/><rect x="2" y="9" width="5" height="5" rx="1"/><rect x="9" y="9" width="5" height="5" rx="1"/></svg></span><span class="nav-label" data-i18n="nav.overview">概览</span></button>
<button type="button" class="nav-parent" data-parent="settings" title="服务器配置" data-i18n-title="nav.settings" aria-expanded="false"><span class="nav-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="2.5"/><path d="M8 2v2M8 12v2M2 8h2M12 8h2M4.2 4.2l1.4 1.4M10.4 10.4l1.4 1.4M11.8 4.2l-1.4 1.4M5.6 10.4l-1.4 1.4"/></svg></span><span class="nav-label" data-i18n="nav.settings">服务器配置</span><svg class="nav-caret" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 4l4 4-4 4"/></svg></button>
<div class="nav-sub" data-sub="settings">
<button type="button" data-s="cfg-basic" class="nav-subitem adminonly" title="基本配置" data-i18n-title="nav.cfg-basic"><span class="nav-label" data-i18n="nav.cfg-basic">基本配置</span></button>
<button type="button" data-s="cfg-db" class="nav-subitem adminonly" title="数据库配置" data-i18n-title="nav.cfg-db"><span class="nav-label" data-i18n="nav.cfg-db">数据库配置</span></button>
<button type="button" data-s="cfg-security" class="nav-subitem adminonly" title="安全配置" data-i18n-title="nav.cfg-security"><span class="nav-label" data-i18n="nav.cfg-security">安全配置</span></button>
<button type="button" data-s="cfg-sso" class="nav-subitem adminonly" title="单点登录(SSO)" data-i18n-title="nav.cfg-sso"><span class="nav-label" data-i18n="nav.cfg-sso">单点登录(SSO)</span></button>
<button type="button" data-s="cfg-ldap" class="nav-subitem adminonly" title="企业LDAP/AD配置" data-i18n-title="nav.cfg-ldap"><span class="nav-label" data-i18n="nav.cfg-ldap">企业LDAP/AD配置</span></button>
<button type="button" data-s="cfg-email" class="nav-subitem adminonly" title="邮件配置" data-i18n-title="nav.cfg-email"><span class="nav-label" data-i18n="nav.cfg-email">邮件配置</span></button>
<button type="button" data-s="cfg-push" class="nav-subitem adminonly" title="消息推送" data-i18n-title="nav.cfg-push"><span class="nav-label" data-i18n="nav.cfg-push">消息推送</span></button>
<button type="button" data-s="genclient" class="nav-subitem" title="生成客户端" data-i18n-title="nav.genclient"><span class="nav-label" data-i18n="nav.genclient">生成客户端</span></button>
<button type="button" data-s="tokens" class="nav-subitem" title="API key" data-i18n-title="nav.tokens"><span class="nav-label" data-i18n="nav.tokens">API key</span></button>
</div>
<button type="button" class="nav-parent adminonly" data-parent="users" title="用户管理" data-i18n-title="nav.usermgmt" aria-expanded="false"><span class="nav-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="5" r="2.6"/><path d="M2.8 14c.5-2.9 2.6-4.5 5.2-4.5S12.7 11.1 13.2 14"/></svg></span><span class="nav-label" data-i18n="nav.usermgmt">用户管理</span><svg class="nav-caret" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 4l4 4-4 4"/></svg></button>
<div class="nav-sub adminonly" data-sub="users">
<button type="button" data-s="ugroups" class="nav-subitem adminonly" title="用户组" data-i18n-title="nav.ugroups"><span class="nav-label" data-i18n="nav.ugroups">用户组</span></button>
<button type="button" data-s="perms" class="nav-subitem adminonly" title="权限管理" data-i18n-title="nav.perms"><span class="nav-label" data-i18n="nav.perms">权限管理</span></button>
<button type="button" data-s="users" class="nav-subitem adminonly" title="用户列表" data-i18n-title="nav.users"><span class="nav-label" data-i18n="nav.users">用户列表</span></button>
</div>
<button type="button" class="nav-parent" data-parent="devmgmt" title="设备管理" data-i18n-title="nav.devmgmt" aria-expanded="false"><span class="nav-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2" width="12" height="9" rx="1"/><path d="M6 14h4M8 11v3"/></svg></span><span class="nav-label" data-i18n="nav.devmgmt">设备管理</span><svg class="nav-caret" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 4l4 4-4 4"/></svg></button>
<div class="nav-sub" data-sub="devmgmt">
<button type="button" data-s="groups" class="nav-subitem adminonly" title="设备分组" data-i18n-title="nav.groups"><span class="nav-label" data-i18n="nav.groups">设备分组</span></button>
<button type="button" data-s="devices" class="nav-subitem" title="设备列表" data-i18n-title="nav.devices"><span class="nav-label" data-i18n="nav.devices">设备列表</span></button>
<button type="button" data-s="relays" class="nav-subitem adminonly" title="中继节点" data-i18n-title="nav.relays"><span class="nav-label" data-i18n="nav.relays">中继节点</span></button>
</div>
<button type="button" class="nav-parent" data-parent="auditmgmt" title="审计管理" data-i18n-title="nav.auditmgmt" aria-expanded="false"><span class="nav-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="2" width="9" height="12" rx="1"/><path d="M6 5.5h4M6 8.5h4M6 11.5h2.5"/></svg></span><span class="nav-label" data-i18n="nav.auditmgmt">审计管理</span><svg class="nav-caret" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 4l4 4-4 4"/></svg></button>
<div class="nav-sub" data-sub="auditmgmt">
<button type="button" data-s="audit" class="nav-subitem" title="审计记录" data-i18n-title="nav.audit"><span class="nav-label" data-i18n="nav.audit">审计记录</span></button>
<button type="button" data-s="logs" class="nav-subitem" title="日志管理" data-i18n-title="nav.logs"><span class="nav-label" data-i18n="nav.logs">日志管理</span></button>
</div>
</nav>
<div class="sb-foot"><span data-i18n="about.title">关于项目</span> · <a href="https://github.com/wirh/vantdesk" target="_blank" rel="noopener">GitHub</a> · <span class="mono">v1.0.12</span></div>
<button type="button" class="sb-collapse" id="sb-collapse" aria-label="收起侧边栏" aria-expanded="true">«</button>
</aside>
<div class="main">
<div class="wrap">
<div class="topbar">
<button class="ghost" id="menu-btn" aria-label="菜单"><svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M2 4h12M2 8h12M2 12h12"/></svg></button>
<img class="topbar-logo" src="/logo.png" alt="" aria-hidden="true"><span class="topbar-title" id="topbar-title">概览</span>
<div class="search-wrap"><span class="search-ic" aria-hidden="true"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"><circle cx="7" cy="7" r="4.6"/><path d="M10.6 10.6 14 14"/></svg></span><input type="search" id="top-search" data-i18n-ph="search.ph" data-i18n-aria="search.ph" placeholder="搜索设备 / 用户 / IP" autocomplete="off" role="combobox" aria-expanded="false" aria-controls="search-results" aria-autocomplete="list"><div class="search-results" id="search-results" role="listbox" hidden></div></div><button type="button" class="ghost iconbtn" id="theme-btn"></button><button type="button" class="ghost iconbtn" id="lang-btn"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.2"/><path d="M1.8 8h12.4"/><path d="M8 1.8c1.7 1.8 2.5 3.9 2.5 6.2s-.8 4.4-2.5 6.2c-1.7-1.8-2.5-3.9-2.5-6.2S6.3 3.6 8 1.8z"/></svg></button><div class="user-menu-wrap"><button type="button" class="user-chip" id="user-menu-btn" aria-haspopup="true" aria-expanded="false"><span id="who-av"></span><span id="who" class="muted"></span><svg class="caret" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 6l4 4 4-4"/></svg></button><div class="user-menu" id="user-menu" hidden><div class="um-head"><span id="um-av"></span><div><div class="um-name" id="um-name"></div><div class="um-sub" id="um-sub"></div></div></div><button type="button" id="profilemenu"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="5.4" r="2.6"/><path d="M3 13.4c.6-2.6 2.6-4 5-4s4.4 1.4 5 4"/></svg><span data-i18n="nav.profile">个人配置</span></button><button type="button" id="logout" class="danger"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 2.5H4.2A1.7 1.7 0 0 0 2.5 4.2v7.6A1.7 1.7 0 0 0 4.2 13.5H6"/><path d="M9.8 5.2 13 8l-3.2 2.8M12.8 8H6.5"/></svg><span data-i18n="app.logout">退出登录</span></button></div></div>
</div>
<div id="toast" role="status"></div>
<dialog id="av-dialog" style="max-width:420px;width:92vw">
<h2 data-i18n="av.title" style="margin-top:0">修改头像</h2>
<div class="av-grid" id="av-grid"></div>
<label data-i18n="av.upload">上传图片</label><input type="file" id="av-file" accept="image/*">
<div class="err" id="av-err"></div>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:12px 0 0"><button class="ghost" id="av-close" data-i18n="app.close">关闭</button></p>
</dialog>
<dialog id="confirm-dialog" style="max-width:420px;width:92vw">
<h2 id="confirm-title" style="margin-top:0" data-i18n="app.confirm">请确认</h2>
<p id="confirm-msg" style="margin:0"></p>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:16px 0 0"><button class="ghost" id="confirm-cancel" data-i18n="app.cancel">取消</button><button id="confirm-ok" class="danger" type="button">确定</button></p>
</dialog>
<dialog id="pwd-dialog" style="max-width:420px;width:92vw">
<h2 style="margin-top:0" data-i18n="usr.reset_pwd">重置密码</h2>
<p id="pwd-dialog-msg" style="margin:0"></p>
<label data-i18n="pwd.new">新密码</label><input id="pwd-dialog-input" type="password" autocomplete="new-password" placeholder="请输入密码" data-i18n-ph="usr.new_pass_ph">
<div class="err" id="pwd-dialog-err"></div>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:12px 0 0"><button class="ghost" id="pwd-dialog-cancel" data-i18n="app.cancel">取消</button><button id="pwd-dialog-ok" data-i18n="usr.reset_pwd">重置密码</button></p>
</dialog>
<dialog id="dev-owner-dialog" aria-labelledby="dev-owner-title" style="max-width:420px;width:92vw">
<h2 id="dev-owner-title" style="margin-top:0" data-i18n="dev.owner_title">修改所属用户</h2>
<p class="muted" id="dev-owner-device" style="margin:0"></p>
<form id="dev-owner-form" method="post">
<label for="dev-owner-select" data-i18n="dev.owner">所属用户</label>
<select id="dev-owner-select" name="username"></select>
<div class="err" id="dev-owner-err"></div>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:12px 0 0"><button type="button" class="ghost" id="dev-owner-cancel" data-i18n="app.cancel">取消</button><button type="submit" id="dev-owner-save" data-i18n="dev.save">保存</button></p>
</form>
</dialog>
<dialog id="dev-remark-dialog" aria-labelledby="dev-remark-title" style="max-width:420px;width:92vw">
<h2 id="dev-remark-title" style="margin-top:0" data-i18n="dev.remark_title">修改备注</h2>
<p class="muted" id="dev-remark-device" style="margin:0"></p>
<form id="dev-remark-form" method="post">
<label for="dev-remark-input" data-i18n="dev.remark">备注</label>
<input id="dev-remark-input" maxlength="100">
<div class="err" id="dev-remark-err"></div>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:12px 0 0"><button type="button" class="ghost" id="dev-remark-cancel" data-i18n="app.cancel">取消</button><button type="submit" id="dev-remark-save" data-i18n="dev.save">保存</button></p>
</form>
</dialog>
<dialog id="cfg-qr-dialog" closedby="any" aria-labelledby="cfg-qr-title" style="max-width:360px;width:92vw;text-align:center">
<h2 id="cfg-qr-title" style="margin-top:0" data-i18n="cfg.qr_btn">配置二维码</h2>
<canvas id="cfg-qr"></canvas>
<p class="muted" data-i18n="cfg.qr_hint">安卓客户端在服务器配置页点扫码图标，扫此码即可导入配置。</p>
<p style="margin:12px 0 0"><button class="ghost" id="cfg-qr-close" data-i18n="app.close">关闭</button></p>
</dialog>
<dialog id="grp-edit-dialog" aria-labelledby="grp-edit-title" style="max-width:420px;width:92vw">
<h2 id="grp-edit-title" style="margin-top:0"></h2>
<form id="grp-edit-form" method="post">
<label for="grp-edit-name" data-i18n="grp.name">名称</label>
<input id="grp-edit-name" required maxlength="64">
<label for="grp-edit-note" data-i18n="grp.note">备注</label>
<input id="grp-edit-note" maxlength="200">
<div class="err" id="grp-edit-err"></div>
<p style="display:flex;gap:8px;justify-content:flex-end;margin:12px 0 0"><button type="button" class="ghost" id="grp-edit-cancel" data-i18n="app.cancel">取消</button><button type="submit" id="grp-edit-save" data-i18n="dev.save">保存</button></p>
</form>
</dialog>
<section id="s-profile">
<div class="profile-col">
<div class="card account-card"><span id="profile-av"></span><div class="account-meta"><div class="account-name" id="profile-name"></div><div class="muted" id="profile-role"></div></div>
<button class="ghost" id="avamenu" data-i18n="av.title">修改头像</button></div>
<div class="card" id="email-card">
<div class="mfa-row"><span style="flex:1"><span data-i18n="profile.email">绑定邮箱</span><span class="muted" id="profile-email" style="margin-inline-start:10px"></span></span><button type="button" class="linkbtn" id="email-toggle" aria-expanded="false" data-i18n="pwd.open">修改</button></div>
<div class="err" id="email-err"></div><div class="ok" id="email-ok"></div>
<div id="email-form" style="display:none">
<div class="field-row set-row"><label for="email-input" data-i18n="usr.email">邮箱</label><input class="mono" id="email-input" type="email" autocomplete="email" placeholder="name@example.com" style="width:min(320px,100%)"></div>
<div id="email-code-row" style="display:none"><div class="field-row set-row"><label for="email-code" data-i18n="profile.email_code">邮箱验证码</label><input class="mono" id="email-code" inputmode="numeric" autocomplete="one-time-code" maxlength="6" style="width:120px"></div></div>
<div><button id="email-submit" data-i18n="dev.save">保存</button> <button id="email-verify" style="display:none" data-i18n="profile.email_verify">验证并保存</button> <button class="ghost" id="email-cancel" data-i18n="app.cancel">取消</button></div></div></div>
<div class="card" id="pwd-card">
<div class="mfa-row"><span id="pwd-status" data-i18n="pwd.title">修改密码</span><button type="button" class="linkbtn" id="pwd-toggle" aria-expanded="false" data-i18n="pwd.open">修改</button></div>
<div class="err" id="pwd-err"></div><div class="ok" id="pwd-ok"></div>
<div id="pwd-form" style="display:none">
<div class="pwd-grid">
<div><label class="req" data-i18n="pwd.old">旧密码</label><input id="pwd-old" type="password" placeholder="当前使用的密码" data-i18n-ph="pwd.old_ph"></div>
<div><label class="req" data-i18n="pwd.new">新密码</label><input id="pwd-new" type="password" placeholder="请输入新密码" data-i18n-ph="pwd.new_ph"></div>
<div><label class="req" data-i18n="pwd.confirm">确认新密码</label><input id="pwd-confirm" type="password" placeholder="再次输入新密码" data-i18n-ph="pwd.confirm_ph"></div>
</div>
<div><button id="pwd-submit" data-i18n="pwd.submit">确认修改</button> <button class="ghost" id="pwd-cancel" data-i18n="app.cancel">取消</button></div></div></div>
<div class="card" id="mfa-card">
<div class="mfa-row"><span id="mfa-status"></span><button type="button" class="linkbtn" id="mfa-toggle" aria-expanded="false"></button></div>
<div class="err" id="mfa-err"></div><div class="ok" id="mfa-ok"></div>
<div id="mfa-setup" style="display:none"><p class="muted" data-i18n="mfa.scan">用验证器 App 扫码，或手动输入密钥</p>
<div class="mfa-setup-grid"><canvas id="mfa-qr"></canvas>
<div class="mfa-fields"><label data-i18n="mfa.secret">密钥</label><div class="dl"><input class="mono" readonly id="mfa-secret"><button class="ghost" id="mfa-copy" data-i18n="app.copy">复制</button></div>
<label data-i18n="mfa.code">双重验证动态码</label><input id="mfa-enable-code" autocomplete="one-time-code" inputmode="numeric" placeholder="6 位动态码或恢复码" data-i18n-ph="mfa.code_ph">
<div><button id="mfa-enable" data-i18n="mfa.verify_enable">验证并开启</button></div></div></div></div>
<div id="mfa-manage" style="display:none">
<label class="req" data-i18n="auth.password">密码</label><input id="mfa-pwd" type="password" autocomplete="current-password">
<label data-i18n="mfa.code">双重验证动态码</label><input id="mfa-manage-code" autocomplete="one-time-code" placeholder="6 位动态码或恢复码" data-i18n-ph="mfa.code_ph">
<button id="mfa-regen" data-i18n="mfa.regen">重新生成恢复码</button> <button class="danger" id="mfa-disable" data-i18n="mfa.disable">关闭</button></div>
<div id="mfa-recovery" style="display:none"><p class="err" data-i18n="mfa.recovery_warn">恢复码只显示一次，请妥善保存。每个恢复码只能用一次。</p>
<pre id="mfa-codes" style="font-family:monospace;background:var(--inset);border:1px solid var(--border);border-radius:6px;padding:10px"></pre>
<button id="mfa-download" data-i18n="mfa.download">下载恢复码</button> <button class="ghost" id="mfa-saved" data-i18n="mfa.saved_close">我已经保存并下载恢复码</button></div>
</div>
</div>
</section>

<section id="s-overview" class="active">
<div class="row adminonly">
<div class="card stat-card" id="stat-card-users" role="button" tabindex="0"><div class="stat-ic ic-green"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="5.2" r="2.7"/><path d="M2.9 13.6c.6-2.8 2.7-4.3 5.1-4.3s4.5 1.5 5.1 4.3"/></svg></div><div class="muted" data-i18n="ov.users">注册用户</div><div class="stat" id="stat-users">-</div></div>
<div class="card stat-card" id="stat-card-devices" role="button" tabindex="0"><div class="stat-ic ic-blue"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2" y="2.5" width="12" height="9" rx="1.2"/><path d="M6 13.8h4M8 11.5v2.3"/></svg></div><div class="muted" data-i18n="ov.devices">已绑定设备</div><div class="stat" id="stat-devices">-</div></div>
<div class="card stat-card" id="stat-card-relays" role="button" tabindex="0"><div class="stat-ic ic-green"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="8" cy="8" r="2.2"/><circle cx="2.6" cy="3" r="1.6"/><circle cx="13.4" cy="3" r="1.6"/><circle cx="8" cy="13.6" r="1.6"/><path d="M3.8 4.1 6.4 6.4M12.2 4.1 9.6 6.4M8 10.2v1.8"/></svg></div><div class="muted" data-i18n="ov.relays">已注册中继</div><div class="stat" id="stat-relays">-</div><div class="stat-sub" id="stat-relays-online"></div></div>
<div class="card stat-card" id="stat-card-peers" role="button" tabindex="0"><div class="stat-ic ic-orange"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="2.5" y="1.8" width="11" height="4.8" rx="1.2"/><rect x="2.5" y="9.4" width="11" height="4.8" rx="1.2"/><path d="M4.85 4.2h.1M4.85 11.8h.1"/></svg></div><div class="muted" data-i18n="ov.peers">已注册终端（hbbs）</div><div class="stat" id="stat-peers">-</div></div>
</div>
<div class="err" id="ov-err"></div>
<div class="card adminonly"><h2 data-i18n="link.title">链路诊断</h2><div id="link-body" data-i18n="app.loading">加载中…</div></div>
<div class="card adminonly ov-stats-card"><div class="ov-stats-head"><h2 data-i18n="ov.stats">统计</h2></div><div class="ov-stats-body" id="ov-stats" data-i18n="app.loading">加载中…</div></div>
</section>

<section id="s-devices">
<div class="card">
<p class="muted"><button class="ghost" id="dev-refresh" data-i18n="dev.refresh">刷新</button> <span id="dev-updated"></span> <span class="dev-stale" id="dev-stale" data-i18n="dev.stale" hidden>数据可能过期</span> <button class="ghost" id="dev-details-toggle">详情</button></p>
<p><button class="ghost aud-tab active" data-devfilter="all" data-i18n="dev.filter_all">全部</button> <button class="ghost aud-tab" data-devfilter="online" data-i18n="dev.filter_online">在线</button> <button class="ghost aud-tab" data-devfilter="offline" data-i18n="dev.filter_offline">离线</button> <button class="ghost aud-tab" data-devfilter="unbound" data-i18n="dev.filter_unbound">未绑定</button> <select id="dev-group-filter" class="adminonly" style="width:160px" aria-label="分组" data-i18n-aria="dev.group"></select> <span id="dev-batch" class="adminonly" hidden><span class="muted" id="dev-selected"></span> <label for="dev-move-target" data-i18n="dev.move_to">移至</label> <select id="dev-move-target" style="width:160px"></select> <button id="dev-move-btn" data-i18n="dev.move">移动</button></span></p>
<div id="dev-list" data-i18n="app.loading">加载中…</div></div>
</section>


<section id="s-groups">
<div class="card adminonly">
<label class="switch-row"><input type="checkbox" id="grp-strict"> <span data-i18n="grp.strict">严格模式（所有设备仅归属人、管理员与被授权者可连接）</span></label>
</div>
<div class="card adminonly"><h2 data-i18n="grp.dg_title">设备组</h2>
<p><button id="grp-new-dg" data-i18n="grp.new_dg">新建设备组</button></p>
<div id="grp-dg-list" data-i18n="app.loading">加载中…</div></div>
</section>
<section id="s-ugroups">
<div class="card adminonly"><h2 data-i18n="grp.ug_title">用户组</h2>
<p><button id="grp-new-ug" data-i18n="grp.new_ug">新建用户组</button></p>
<div id="grp-ug-list" data-i18n="app.loading">加载中…</div></div>
</section>
<section id="s-perms">
<div class="card adminonly"><h2 data-i18n="grp.grant_title">授权</h2>
<div id="grp-grant-list" data-i18n="app.loading">加载中…</div>
<p class="filter-row" style="margin-top:12px">
<select id="grp-subject-type" style="width:130px" aria-label="授权对象" data-i18n-aria="grp.subject"><option value="user" data-i18n="grp.subject_user">用户</option><option value="user_group" data-i18n="grp.subject_ug">用户组</option></select>
<select id="grp-subject" style="width:180px" aria-label="授权对象" data-i18n-aria="grp.subject"></select>
<select id="grp-to-group" style="width:180px" aria-label="设备组" data-i18n-aria="grp.to_group"></select>
</p>
<p id="grp-perms" style="display:flex;gap:14px;flex-wrap:wrap;margin:8px 0">
<label class="switch-row"><input type="checkbox" class="grp-perm" value="1" checked> <span data-i18n="grp.perm_control">远程控制</span></label>
<label class="switch-row"><input type="checkbox" class="grp-perm" value="2"> <span data-i18n="grp.perm_file">文件传输</span></label>
<label class="switch-row"><input type="checkbox" class="grp-perm" value="4"> <span data-i18n="grp.perm_port">端口转发</span></label>
<label class="switch-row"><input type="checkbox" class="grp-perm" value="8"> <span data-i18n="grp.perm_terminal">终端</span></label>
<label class="switch-row"><input type="checkbox" class="grp-perm" value="16"> <span data-i18n="grp.perm_camera">摄像头</span></label>
</p>
<p><button id="grp-add-grant" data-i18n="grp.add_grant">添加授权</button></p>
</div>
</section>

<section id="s-relays">
<div class="card adminonly" id="relay-card">
<p class="muted" data-i18n="relay.desc">中继节点由常驻代理（relay-agent）管理：代理注册后每 20 秒心跳上报状态，控制台下发的配置随心跳响应加密回传。注册只建立管理关系，不会自动把节点加入中继轮询列表；在节点详情页可手动加入或移除轮询。</p>
<div class="err" id="relay-err"></div>
<label data-i18n="relay.label">备注（可选）</label><input id="relay-label" placeholder="如：香港中继" data-i18n-ph="relay.label_ph">
<label data-i18n="relay.expires">有效期（小时，1–168）</label><input id="relay-hours" type="number" value="24" min="1" max="168">
<button id="relay-gen" data-i18n="relay.gen">生成注册链接</button>
<div id="relay-new" style="margin-top:12px"></div>
<div id="relay-list" style="margin-top:12px" data-i18n="app.loading">加载中…</div>
<h2 style="margin-top:20px" data-i18n="relay.links_title">待使用的注册链接</h2>
<div id="relay-links" data-i18n="app.loading">加载中…</div></div>
<div class="card" id="relay-detail-card" style="display:none"><div id="relay-detail"></div></div>
</section>

<section id="s-logs">
<div class="card adminonly"><h2 data-i18n="log.op_title">操作日志</h2>
<p class="filter-row"><input id="log-user" placeholder="账号" data-i18n-ph="log.user_ph" style="width:160px"> <select id="log-action" style="width:150px"><option value="" data-i18n="log.all_actions">全部动作</option></select> <label for="log-from" data-i18n="aud.from">起始日期</label> <input id="log-from" type="date" lang="zh-CN" style="width:150px"> <label for="log-to" data-i18n="aud.to">结束日期</label> <input id="log-to" type="date" lang="zh-CN" style="width:150px"> <button id="log-search" data-i18n="aud.search">搜索</button> <button class="ghost" id="log-refresh" data-i18n="aud.refresh">刷新</button> <button class="danger" id="log-clear" data-i18n="log.clear">清空</button></p>
<div id="log-list" data-i18n="app.loading">加载中…</div>
<p class="pager" id="log-pager"></p></div>
<div class="card"><h2 data-i18n="log.presence_title">设备日志</h2>
<p><input id="pres-q" placeholder="设备 ID / 用户名" data-i18n-ph="log.presence_ph" style="width:200px"> <button id="pres-search" data-i18n="aud.search">搜索</button> <button class="ghost" id="pres-refresh" data-i18n="aud.refresh">刷新</button></p>
<div id="pres-list" data-i18n="app.loading">加载中…</div>
<p class="pager" id="pres-pager"></p></div>
<div class="card adminonly" id="locks-card"><h2 data-i18n="lock.title">被锁定 IP 与账号</h2>
<div id="locks-list" data-i18n="app.loading">加载中…</div></div>
<div class="card adminonly"><h2 data-i18n="log.srv_title">服务端日志</h2>
<p><button class="ghost" data-srvlog="hbbs">hbbs.log</button> <button class="ghost" data-srvlog="hbbr">hbbr.log</button> <select id="srvlog-lines" style="width:110px"><option value="100" data-i18n-lines="100">100 行</option><option value="200" selected data-i18n-lines="200">200 行</option><option value="500" data-i18n-lines="500">500 行</option><option value="1000" data-i18n-lines="1000">1000 行</option></select></p>
<pre class="logview" id="srvlog-view" data-i18n="log.srv_pick">选择要查看的日志文件</pre></div>
</section>

<section id="s-audit">
<div class="card">
<p class="muted" data-i18n="aud.desc">被控端上报的审计记录：连接会话、文件传输与告警。用户名来自设备绑定，未绑定设备只显示 ID。</p>
<p><button class="ghost aud-tab active" data-atab="conn" data-i18n="aud.tab_conn">连接</button> <button class="ghost aud-tab" data-atab="file" data-i18n="aud.tab_file">文件传输</button> <button class="ghost aud-tab" data-atab="alarm" data-i18n="aud.tab_alarm">告警</button> <button class="ghost" id="aud-export" data-i18n="aud.export">导出 CSV</button></p>
<p class="filter-row"><input id="aud-q" placeholder="搜索控制端/被控端 ID、用户名、主机名" data-i18n-ph="aud.search_ph" style="width:320px"> <button id="aud-search" data-i18n="aud.search">搜索</button>
<select id="aud-days" style="width:120px"><option value="1" data-i18n="aud.range_today">今天</option><option value="7" data-i18n="aud.range_7d">7 天</option><option value="30" selected data-i18n="aud.range_30d">30 天</option><option value="0" data-i18n="aud.range_all">全部</option></select>
<button class="ghost" id="aud-refresh" data-i18n="aud.refresh">刷新</button>
<label for="aud-from" data-i18n="aud.from">起始日期</label> <input id="aud-from" type="date" lang="zh-CN" style="width:150px"> <label for="aud-to" data-i18n="aud.to">结束日期</label> <input id="aud-to" type="date" lang="zh-CN" style="width:150px"></p>
<div id="aud-list" data-i18n="app.loading">加载中…</div>
<p class="pager" id="aud-pager"></p>
<div id="aud-list-file" style="display:none"></div>
<p class="pager" id="aud-pager-file" style="display:none"></p>
<div id="aud-list-alarm" style="display:none"></div>
<p class="pager" id="aud-pager-alarm" style="display:none"></p></div>
</section>

<section id="s-users">
<div class="card">
<p><button id="usr-new-toggle" data-i18n="usr.create">新建用户</button></p>
<div id="usr-new-form" style="display:none">
<div class="err" id="usr-new-err"></div><div class="ok" id="usr-new-ok"></div>
<label class="req" data-i18n="usr.username">用户名</label><input id="usr-new-name" placeholder="请输入用户名" data-i18n-ph="usr.new_name_ph" required>
<label class="req" data-i18n="usr.password">密码</label><input id="usr-new-pass" type="password" placeholder="请输入密码" data-i18n-ph="usr.new_pass_ph" required minlength="6">
<p style="display:flex;gap:8px;margin:12px 0 0"><button id="usr-new-btn" data-i18n="usr.create_submit">创建</button><button class="ghost" id="usr-new-cancel" data-i18n="app.cancel">取消</button></p>
</div>
<div id="user-list" style="margin-top:12px" data-i18n="app.loading">加载中…</div></div>
</section>

<section id="s-tokens">
<div class="card"><h2 data-i18n="tok.title">API key（供第三方系统集成）</h2>
<p class="muted"><span data-i18n="tok.desc1">请求带</span> <code>Authorization: Bearer rdt_...</code> <span data-i18n="tok.desc2">即可调用管理接口。API key 只在创建时显示一次。</span></p>
<div class="err" id="tok-err"></div><div class="ok" id="tok-new"></div>
<button id="tok-create" data-i18n="tok.create">添加 API key</button>
<div id="tok-list" style="margin-top:12px" data-i18n="app.loading">加载中…</div>
<div id="tok-calls" style="margin-top:12px"></div></div>
<div class="card adminonly"><h2 data-i18n="tok.calls_all">全部调用记录</h2>
<p class="filter-row"><input id="tok-all-q" placeholder="搜索账号 / key 名 / IP / 路径" data-i18n-ph="tok.calls_search_ph" style="width:320px"> <button id="tok-all-search" data-i18n="aud.search">搜索</button></p>
<div id="tok-all-list" data-i18n="app.loading">加载中…</div></div>
</section>

<section id="s-genclient">
<div class="card"><h2 data-i18n="gen.title">生成预绑定客户端</h2>
<p class="muted" data-i18n="gen.desc">生成的客户端已内置本服务器地址与密钥（编码进文件名）。安装模式双击即覆盖安装并写入配置；便携模式双击直接运行、不安装。把下载链接发给用户即可。</p>
<div class="err" id="gen-err"></div>
<label data-i18n="gen.label">备注（可选）</label><input id="gen-label" placeholder="如：公司办公电脑" data-i18n-ph="gen.label_ph">
<label data-i18n="gen.mode">模式</label><select id="gen-mode"><option value="install" data-i18n="gen.mode_install">安装模式（双击安装并写入配置）</option><option value="portable" data-i18n="gen.mode_portable">便携模式（双击直接运行，不安装）</option></select>
<button id="gen-btn" data-i18n="gen.btn">生成 Windows 客户端</button>
<div id="gen-list" style="margin-top:12px" data-i18n="app.loading">加载中…</div></div>
<div class="card"><h2 data-i18n="cfg.title">官方客户端手动配置</h2>
<p class="muted" data-i18n="cfg.desc">已经装好官方 RustDesk 客户端的用户不用下载上面的安装包：在官方客户端「设置 → 网络」里填入下面四项，保存后即可登录本服务器的账号使用。下面显示的值与生成客户端内置的配置完全一致。</p>
<div id="cfg-body" data-i18n="app.loading">加载中…</div></div>
<div class="card"><h2 data-i18n="dl.title">其他平台下载</h2>
<p class="muted" data-i18n="dl.desc">其他平台请下载官方 RustDesk 客户端，安装后按上方「官方客户端手动配置」填写服务器地址与密钥，即可登录本服务器的账号使用。默认显示官方直链；勾选「镜像加速」后切换为经 GitHub 镜像下载的加速链接（iOS 为 App Store 直链，不受影响）。</p>
<label class="switch-row"><input type="checkbox" id="dl-mirror"> <span data-i18n="dl.mirror">镜像加速</span></label>
<div id="dl-body" data-i18n="app.loading">加载中…</div></div>
</section>

<section id="s-cfg-basic">
<div class="card"><div class="set-savebar" ><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<div class="field-row set-row"><label class="req" for="set-host" data-i18n="set.host_label">服务器公网地址（域名或 IP，不要带端口，生成客户端必填）</label>
<input class="mono" id="set-host" placeholder="如 rd.example.com 或 203.0.113.10" data-i18n-ph="set.host_ph"></div>
<div class="field-row set-row"><label for="set-api" data-i18n="set.api_label">API 地址覆盖（可空，默认 http://公网地址:21114）</label>
<input class="mono" id="set-api" placeholder="可空" data-i18n-ph="set.api_ph"></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-mirror-en"> <span data-i18n="set.mirror_enabled">启用镜像加速（关：仅直连下载）</span></label></div>
<div class="field-row set-row"><label for="set-mirror" data-i18n="set.mirror_label">GitHub 加速镜像（可空，内置加速镜像）</label>
<input class="mono" id="set-mirror" placeholder="如 https://gh-proxy.com" data-i18n-ph="set.mirror_ph"></div>
<div class="field-row set-row"><label for="set-console-ip" data-i18n="set.console_ip">控制台 IP</label>
<select class="mono" id="set-console-ip" style="width:min(300px,100%)"></select></div>
<div class="field-row set-row"><label for="set-console-port" data-i18n="set.console_port">控制台端口</label>
<input id="set-console-port" type="number" min="1" max="65535" placeholder="90"></div>
<p class="muted" id="console-addr-note" style="display:none"></p>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-allowreg"> <span data-i18n="set.allowreg">允许开放注册（任何人可自助注册账号）</span></label>
<p class="muted" data-i18n="set.allowreg_note">关闭后仅管理员可建号；公网部署建议关闭。</p></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-allowrc"> <span data-i18n="set.allowrc">允许远程修改配置（通过心跳下发到所有客户端）</span></label>
<p class="muted" data-i18n="set.allowrc_note">开启后控制端可改被控端密码与配置，仅限自有设备开启。</p></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-mustlogin"> <span data-i18n="set.mustlogin">必须登录（所有客户端必须登录后才能连接）</span></label>
<p class="muted" data-i18n="set.mustlogin_note">开启后未登录的客户端无法连接；纯 ID+Key 部署请勿开启。</p></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-trustproxy"> <span data-i18n="set.trust_proxy">信任反向代理转发头（按 X-Forwarded-For 取来源 IP）</span></label>
<p class="muted" data-i18n="set.trust_proxy_note">仅在控制台经 WAF / 反向代理访问时开启；开启后控制台端口只允许反向代理连接，不要直接暴露。</p></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-mfareq"> <span data-i18n="mfa.set_required">强制开启双重验证（所有用户须绑定验证器）</span></label></div>
</div>
<div class="card"><h2 data-i18n="set.ports_title">监听端口</h2>
<p class="ports-badges" id="ports-line" data-i18n="set.ports_loading">读取中…</p></div>
<div class="set-duo">
<div class="card"><h2 data-i18n="set.tpl_title">官方客户端模板</h2>
<p class="muted" id="tpl-status" data-i18n="set.tpl_checking">检查中…</p>
<div class="card-spacer"></div>
<label data-i18n="set.tpl_ver_label">版本（可空 = 最新版）</label><input class="mono" id="tpl-ver" placeholder="如 1.4.2" data-i18n-ph="set.tpl_ver_ph">
<button id="tpl-btn" data-i18n="set.tpl_btn">下载/更新模板</button>
<div id="tpl-prog" style="display:none;margin-top:12px">
<div class="prog">
<div class="prog-bar" id="tpl-bar"></div>
</div>
<p class="muted" id="tpl-detail"></p>
</div>
</div>
<div class="card"><h2 data-i18n="set.upd_title">服务端版本更新</h2>
<p class="muted" id="upd-current" data-i18n="set.upd_loading">读取中…</p>
<div class="err" id="upd-err"></div>
<div class="card-spacer"></div>
<p style="margin:0"><button id="upd-check" data-i18n="set.upd_check">检测更新</button></p>
<label class="switch-row"><input type="checkbox" id="upd-prerelease"> <span data-i18n="set.upd_prerelease">检测预览版</span></label>
<div id="upd-result" style="display:none;margin-top:12px"></div>
<div id="upd-prog" style="display:none;margin-top:12px">
<div class="prog">
<div class="prog-bar" id="upd-bar"></div>
</div>
<p class="muted" id="upd-detail"></p>
</div>
</div>
</div>
</section>
<section id="s-cfg-db">
<div class="card"><h2 data-i18n="db.title">数据库</h2>
<div class="err" id="db-err"></div><div class="ok" id="db-ok"></div>
<div class="field-row set-row"><label data-i18n="db.current">当前后端</label><span id="db-current" class="mono"></span></div>
<p class="muted" id="db-pending" style="display:none" data-i18n="db.pending">已写入切换配置，重启服务端后生效。</p>
<div id="db-form">
<div class="field-row set-row"><label for="db-host" data-i18n="db.host">PostgreSQL 地址</label><input class="mono" id="db-host" placeholder="db.example.com"></div>
<div class="field-row set-row"><label for="db-port" data-i18n="db.port">端口</label><input id="db-port" type="number" min="1" max="65535" value="5432"></div>
<div class="field-row set-row"><label for="db-name" data-i18n="db.dbname">数据库名</label><input class="mono" id="db-name" placeholder="vantdesk"></div>
<div class="field-row set-row"><label for="db-user" data-i18n="db.username">用户名</label><input class="mono" id="db-user" placeholder="vantdesk"></div>
<div class="field-row set-row"><label for="db-pass" data-i18n="db.password">密码</label><input class="mono" id="db-pass" type="password" autocomplete="new-password"></div>
<div class="field-row set-row"><label for="db-ssl" data-i18n="db.sslmode">SSL 模式</label><select id="db-ssl"><option value="prefer" data-i18n="db.ssl_prefer">优先加密</option><option value="require" data-i18n="db.ssl_require">必须加密</option><option value="disable" data-i18n="db.ssl_disable">不加密</option></select></div>
<p style="display:flex;gap:8px;flex-wrap:wrap;margin:12px 0 0"><button type="button" class="ghost" id="db-test" data-i18n="db.test">测试连接</button><button type="button" id="db-migrate" data-i18n="db.migrate">一键迁移到 PostgreSQL</button></p>
<div id="db-preflight" style="display:none;margin-top:12px"></div>
</div>
<p id="db-rollback-row" style="display:none;margin:12px 0 0"><button type="button" class="danger" id="db-rollback" data-i18n="db.rollback">切回 SQLite</button></p>
<p class="muted" id="db-env" style="display:none" data-i18n="db.env_note">PostgreSQL 由 DATABASE_URL 环境变量指定。</p>
</div>
</section>
<section id="s-cfg-security">
<div class="card"><div class="set-savebar"><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<h2 style="margin-top:20px" data-i18n="lset.title">安全配置</h2>
<p class="lock-note" data-i18n="lset.note">锁定顺序：优先锁定公网 IP；获取不到公网 IP 时（如来源为内网地址），才锁定账号。两类锁定可分别开启、分别设置时长。</p>
<div class="lock-grid lock-rows">
<div class="lock-sub"><div class="lock-sub-head"><h3 data-i18n="lset.ip_title">IP 锁定</h3><span class="badge badge-priority" data-i18n="lset.priority">● 优先</span><label class="switch-row"><input type="checkbox" id="set-lock-ip-en" aria-label="启用 IP 锁定" data-i18n-aria="lset.ip_en"></label></div>
<div class="lock-fields">
<div><label data-i18n="lset.ip_max">IP 失败次数上限</label><input id="set-lock-ip-max" type="number" min="1" max="100000"></div>
<div><label data-i18n="lset.ip_secs">IP 锁定时长（秒）</label><input id="set-lock-ip-secs" type="number" min="60" max="43200"></div>
</div></div>
<div class="lock-sub"><div class="lock-sub-head"><h3 data-i18n="lset.acct_title">账号锁定</h3><span class="badge badge-fallback" data-i18n="lset.fallback">● 默认</span><label class="switch-row"><input type="checkbox" id="set-lock-acct-en" aria-label="启用账号锁定" data-i18n-aria="lset.acct_en"></label></div>
<div class="lock-fields">
<div><label data-i18n="lset.acct_max">账号失败次数上限</label><input id="set-lock-acct-max" type="number" min="1" max="1000"></div>
<div><label data-i18n="lset.acct_secs">账号锁定基础时长（秒，连续触发翻倍）</label><input id="set-lock-acct-secs" type="number" min="60" max="43200"></div>
</div></div>
</div>
<div class="lock-common">
<div><label data-i18n="lset.strategy">锁定策略</label>
<select id="set-lock-strategy"><option value="ip_first" data-i18n="lset.ip_first">优先锁 IP（公网来源计 IP，内网来源计账号）</option><option value="both" data-i18n="lset.both">IP 与账号都计</option></select></div>
<div><label data-i18n="lset.window">失败计数窗口（秒）</label><input id="set-lock-window" type="number" min="60" max="86400"></div>
<div><label data-i18n="lset.retention">操作日志保留天数（0 = 不自动清理）</label><input id="set-oplog-ret" type="number" min="0" max="3650"></div>
<div><label data-i18n="lset.unbound_retention">未绑定设备保留天数（0 = 不自动清理）</label><input id="set-unbound-ret" type="number" min="0" max="3650"></div>
</div>

<p style="display:flex;gap:8px;flex-wrap:wrap;margin:4px 0 0"><button type="button" class="ghost" id="lock-view" data-i18n="lset.view_locked">查看被锁定 IP</button></p></div>
</section>
<section id="s-cfg-sso">
<div class="card"><div class="set-savebar"><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<h2 style="margin-top:20px" data-i18n="nav.cfg-sso">单点登录(SSO)</h2>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-oidc-en"> <span data-i18n="sso.enabled">启用</span></label>
<label class="switch-row"><input type="checkbox" id="set-oidc-auto"> <span data-i18n="sso.auto_create">首次登录自动建号</span></label></div>
<div class="field-row set-row"><label for="set-oidc-issuer" data-i18n="sso.issuer">Issuer 地址</label><input class="mono" id="set-oidc-issuer" placeholder="https://idp.example.com/realms/main" style="width:min(440px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-cid" data-i18n="sso.client_id">Client ID</label><input class="mono" id="set-oidc-cid" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-secret" data-i18n="sso.client_secret">Client Secret</label><input class="mono" id="set-oidc-secret" type="password" autocomplete="new-password" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-scopes" data-i18n="sso.scopes">Scopes</label><input class="mono" id="set-oidc-scopes" placeholder="openid profile email" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-uclaim" data-i18n="sso.username_claim">用户名字段</label><input class="mono" id="set-oidc-uclaim" placeholder="preferred_username" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-aclaim" data-i18n="sso.admin_claim">管理员组字段</label><input class="mono" id="set-oidc-aclaim" placeholder="groups" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label for="set-oidc-avalue" data-i18n="sso.admin_value">管理员组值</label><input class="mono" id="set-oidc-avalue" placeholder="vantdesk-admins" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label data-i18n="sso.callback">回调地址</label><input class="mono" id="set-oidc-callback" readonly style="width:min(440px,100%)"></div>
</div>
</section>
<section id="s-cfg-ldap">
<div class="card"><div class="set-savebar"><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<h2 style="margin-top:20px" data-i18n="nav.cfg-ldap">企业LDAP/AD配置</h2>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-ldap-en"> <span data-i18n="sso.enabled">启用</span></label>
<label class="switch-row"><input type="checkbox" id="set-ldap-auto"> <span data-i18n="sso.auto_create">首次登录自动建号</span></label></div>
<div class="field-row set-row"><label for="set-ldap-host" data-i18n="sso.host">服务器地址</label><input class="mono" id="set-ldap-host" placeholder="dc.example.com" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-port" data-i18n="sso.port">端口</label><input id="set-ldap-port" type="number" min="1" max="65535"></div>
<div class="field-row set-row"><label for="set-ldap-enc" data-i18n="sso.encryption">加密方式</label><select id="set-ldap-enc"><option value="starttls" data-i18n="sso.enc_starttls">StartTLS</option><option value="ldaps" data-i18n="sso.enc_ldaps">LDAPS</option><option value="none" data-i18n="sso.enc_none">明文</option></select></div>
<div class="field-row set-row"><label for="set-ldap-binddn" data-i18n="sso.bind_dn">绑定 DN</label><input class="mono" id="set-ldap-binddn" placeholder="cn=svc,dc=example,dc=com" style="width:min(440px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-bindpw" data-i18n="sso.bind_password">绑定密码</label><input class="mono" id="set-ldap-bindpw" type="password" autocomplete="new-password" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-base" data-i18n="sso.base_dn">用户 Base DN</label><input class="mono" id="set-ldap-base" placeholder="ou=users,dc=example,dc=com" style="width:min(440px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-filter" data-i18n="sso.filter">用户过滤器</label><input class="mono" id="set-ldap-filter" placeholder="(|(sAMAccountName={username})(uid={username}))" style="width:min(440px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-uattr" data-i18n="sso.username_attr">用户名字段</label><input class="mono" id="set-ldap-uattr" placeholder="sAMAccountName" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-gattr" data-i18n="sso.group_attr">组字段</label><input class="mono" id="set-ldap-gattr" placeholder="memberOf" style="width:min(280px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-adming" data-i18n="sso.admin_group">管理员组 DN</label><input class="mono" id="set-ldap-adming" placeholder="cn=vantdesk-admins,ou=groups,dc=example,dc=com" style="width:min(440px,100%)"></div>
<div class="field-row set-row"><label for="set-ldap-gmap" data-i18n="sso.group_map">AD 组映射（一行一条：组DN = 用户组名）</label><textarea class="mono" id="set-ldap-gmap" rows="4" style="width:min(640px,100%)" placeholder="cn=ops,ou=groups,dc=example,dc=com = 运维"></textarea></div>
</div>
</section>
<section id="s-cfg-email">
<div class="card"><div class="set-savebar"><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<h2 style="margin-top:20px" data-i18n="nav.cfg-email">邮件配置</h2>
<div class="set-item"><label class="switch-row mail-alert-switch"><input type="checkbox" id="set-mail-en"> <span data-i18n="mail.alert">邮件告警</span></label></div>
<div class="field-row set-row" id="mail-recipients-row"><label for="set-mail-recipients" data-i18n="mail.recipients">收件人（多个逗号或换行分隔）</label><textarea class="mono" id="set-mail-recipients" rows="3" placeholder="ops@example.com" style="width:min(440px,100%)"></textarea></div>
<div class="field-row set-row"><label for="set-smtp-host" data-i18n="mail.host">SMTP 主机</label><input class="mono" id="set-smtp-host" placeholder="smtp.example.com" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-smtp-port" data-i18n="mail.port">SMTP 端口</label><input id="set-smtp-port" type="number" min="1" max="65535"></div>
<div class="field-row set-row"><label for="set-smtp-enc" data-i18n="sso.encryption">加密方式</label><select id="set-smtp-enc"><option value="ssl" data-i18n="mail.enc_ssl">SSL/TLS</option><option value="starttls" data-i18n="mail.enc_starttls">STARTTLS</option><option value="none" data-i18n="mail.enc_none">无（明文）</option></select></div>
<div class="field-row set-row"><label for="set-smtp-user" data-i18n="mail.username">SMTP 账号</label><input class="mono" id="set-smtp-user" autocomplete="username" style="width:min(320px,100%)"></div>
<div class="field-row set-row"><label for="set-smtp-pass" data-i18n="mail.password">SMTP 密码</label><span style="display:inline-flex;gap:8px;align-items:center"><input class="mono" id="set-smtp-pass" type="password" autocomplete="new-password" style="width:min(320px,100%)"><button type="button" class="linkbtn" id="mail-pw-clear" style="display:none" data-i18n="mail.clear_password">清除已保存密码</button></span></div>
<div class="field-row set-row"><label for="set-smtp-from" data-i18n="mail.from">发件人</label><input class="mono" id="set-smtp-from" placeholder="VantDesk &lt;alerts@example.com&gt;" style="width:min(360px,100%)"></div>
<p style="display:flex;gap:8px;flex-wrap:wrap;margin:4px 0 0"><button type="button" class="ghost" id="mail-test" data-i18n="ntf.test">测试发送</button></p>
</div>
</section>
<section id="s-cfg-push">
<div class="card"><div class="set-savebar"><span class="set-dirty" data-i18n="set.unsaved">有未保存更改</span><button type="button" class="set-save-btn" data-i18n="set.save">保存配置</button></div>
<div class="err set-err"></div><div class="ok set-ok"></div>
<div class="set-item"><label class="switch-row"><input type="checkbox" id="set-ntf-en"> <span data-i18n="ntf.enabled">启用推送</span></label>
<label class="switch-row"><input type="checkbox" id="set-ntf-login"> <span data-i18n="ntf.ev_login">登录事件</span></label>
<label class="switch-row"><input type="checkbox" id="set-ntf-device"> <span data-i18n="ntf.ev_device">设备上线/下线</span></label>
<label class="switch-row"><input type="checkbox" id="set-ntf-new"> <span data-i18n="ntf.ev_new">新设备</span></label></div>
<p style="display:flex;gap:8px;flex-wrap:wrap;margin:4px 0 0"><button type="button" class="ghost" id="ntf-test" data-i18n="ntf.test">测试发送</button></p></div>
<div class="card ntf-app" data-app="serverchan"><div class="ntf-app-head"><h2 data-i18n="ntf.app_serverchan">Server酱</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-serverchan-en" class="ntf-app-en" data-app="serverchan" aria-label="Server酱"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-sc" data-i18n="ntf.serverchan">Server酱 SendKey</label><input class="mono" id="set-ntf-sc" type="password" autocomplete="new-password"></div>
</div></div>
<div class="card ntf-app" data-app="dingtalk"><div class="ntf-app-head"><h2 data-i18n="ntf.app_dingtalk">钉钉</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-dingtalk-en" class="ntf-app-en" data-app="dingtalk" aria-label="钉钉"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-dt" data-i18n="ntf.dingtalk_url">钉钉机器人 Webhook</label><input class="mono" id="set-ntf-dt" type="password" autocomplete="new-password" placeholder="https://oapi.dingtalk.com/robot/send?access_token=…"></div>
<div class="field-row set-row"><label for="set-ntf-dts" data-i18n="ntf.dingtalk_secret">钉钉加签密钥（可空）</label><input class="mono" id="set-ntf-dts" type="password" autocomplete="new-password"></div>
</div></div>
<div class="card ntf-app" data-app="feishu"><div class="ntf-app-head"><h2 data-i18n="ntf.app_feishu">飞书</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-feishu-en" class="ntf-app-en" data-app="feishu" aria-label="飞书"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-fs" data-i18n="ntf.feishu_url">飞书机器人 Webhook</label><input class="mono" id="set-ntf-fs" type="password" autocomplete="new-password" placeholder="https://open.feishu.cn/open-apis/bot/v2/hook/…"></div>
<div class="field-row set-row"><label for="set-ntf-fss" data-i18n="ntf.feishu_secret">飞书签名密钥（可空）</label><input class="mono" id="set-ntf-fss" type="password" autocomplete="new-password"></div>
</div></div>
<div class="card ntf-app" data-app="wecom-bot"><div class="ntf-app-head"><h2 data-i18n="ntf.app_wecom_bot">企业微信群机器人</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-wecom-bot-en" class="ntf-app-en" data-app="wecom-bot" aria-label="企业微信群机器人"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-wc" data-i18n="ntf.wecom_url">企业微信群机器人 Webhook</label><input class="mono" id="set-ntf-wc" type="password" autocomplete="new-password" placeholder="https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=…"></div>
</div></div>
<div class="card ntf-app" data-app="wecom-app"><div class="ntf-app-head"><h2 data-i18n="ntf.app_wecom_app">企业微信自建应用</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-wecom-app-en" class="ntf-app-en" data-app="wecom-app" aria-label="企业微信自建应用"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-wcorp" data-i18n="ntf.wecom_corp">企业微信 CorpID</label><input class="mono" id="set-ntf-wcorp"></div>
<div class="field-row set-row"><label for="set-ntf-wagent" data-i18n="ntf.wecom_agent">企业微信应用 AgentID</label><input class="mono" id="set-ntf-wagent" inputmode="numeric"></div>
<div class="field-row set-row"><label for="set-ntf-wsecret" data-i18n="ntf.wecom_secret">企业微信应用 Secret</label><input class="mono" id="set-ntf-wsecret" type="password" autocomplete="new-password"></div>
<div class="field-row set-row"><label for="set-ntf-wto" data-i18n="ntf.wecom_touser">企业微信接收人（空=@all）</label><input class="mono" id="set-ntf-wto" placeholder="@all"></div>
</div></div>
<div class="card ntf-app" data-app="mp"><div class="ntf-app-head"><h2 data-i18n="ntf.app_mp">微信公众号模板消息</h2><label class="switch-row ntf-app-switch"><input type="checkbox" id="set-ntf-mp-en" class="ntf-app-en" data-app="mp" aria-label="微信公众号模板消息"></label></div><div class="ntf-app-body">
<div class="field-row set-row"><label for="set-ntf-mpapp" data-i18n="ntf.mp_appid">公众号 AppID</label><input class="mono" id="set-ntf-mpapp"></div>
<div class="field-row set-row"><label for="set-ntf-mpsecret" data-i18n="ntf.mp_secret">公众号 AppSecret</label><input class="mono" id="set-ntf-mpsecret" type="password" autocomplete="new-password"></div>
<div class="field-row set-row"><label for="set-ntf-mptpl" data-i18n="ntf.mp_template">公众号模板 ID</label><input class="mono" id="set-ntf-mptpl"></div>
<div class="field-row set-row"><label for="set-ntf-mpoid" data-i18n="ntf.mp_openid">公众号接收人 OpenID</label><input class="mono" id="set-ntf-mpoid"></div>
</div></div>
</section>
</div>
</div>
</div>

<script>
window.__pageTitleKey='app.title';
const $=id=>document.getElementById(id);
let ME=null;
async function api(url,opts={}){const r=await fetch(url,opts);if(r.status===401){location.href='/console/login';throw new Error('unauth');}return r.json();}
async function copyText(t,btn){let ok=false;try{await navigator.clipboard.writeText(t);ok=true;}catch(e){const ta=document.createElement('textarea');ta.value=t;ta.style.position='fixed';ta.style.opacity='0';document.body.appendChild(ta);ta.select();try{ok=document.execCommand('copy');}catch(_){}ta.remove();}if(btn){const o=btn.textContent;btn.textContent=ok?window.t('app.copied'):window.t('app.copy_failed');setTimeout(()=>btn.textContent=o,1200);}}
function esc(s){return String(s==null?'':s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));}
// All console timestamps render in the UI language, 24-hour clock.
function fmtTime(ts){return new Date(ts*1000).toLocaleString(curLang()==='en'?'en-US':'zh-CN',{hour12:false});}
function fmtClock(d){return d.toLocaleTimeString(curLang()==='en'?'en-US':'zh-CN',{hour12:false});}
// v43: responsive-table wrapper (see the CSS comment above). Returns the
// opening markup for a table: a keyboard-scrollable region with an
// accessible name, a fixed-layout table whose column headers are also
// exposed as --label-N CSS variables for the stacked-card layout, and
// a thead/tbody structure. Header entries may be '' (no label for that
// column, e.g. an actions column). Close with TABLE_CLOSE.
function cssStr(s){return String(s).replace(/\\/g,'\\\\').replace(/'/g,"\\'");}
function tableOpen(label,headers,minW,attrs,colgroup){
  let st='min-width:'+minW+'px';
  headers.forEach((h,i)=>{if(h)st+=';--label-'+(i+1)+':\''+cssStr(h)+'\'';});
  const th=headers.map(h=>'<th>'+esc(h)+'</th>').join('');
  return '<div class="table-wrapper" tabindex="0" role="region" aria-label="'+esc(label)+'"><table'+(attrs?' '+attrs:'')+' style="'+st+'">'+(colgroup||'')+'<thead><tr>'+th+'</tr></thead><tbody>';
}
const TABLE_CLOSE='</tbody></table></div>';
function pagerHtml(page,total,perPage,fnName){
  const pages=Math.max(1,Math.ceil(total/perPage));
  return '<button class="ghost" '+(page<=1?'disabled ':'')+'onclick="'+fnName+'('+(page-1)+')">'+t('aud.prev')+'</button><span class="muted">'+t('aud.page').replace('{p}',page).replace('{n}',pages).replace('{t}',total)+'</span><button class="ghost" '+(page>=pages?'disabled ':'')+'onclick="'+fnName+'('+(page+1)+')">'+t('aud.next')+'</button>';
}
function totalLine(n){return '<p class="muted" style="margin:0 0 8px">'+t('app.total').replace('{t}',n)+'</p>';}
// v44: click a truncated table cell to expand the full text in place,
// click again to collapse (single-line-overflow guide: do not rely on
// title alone, it is unreachable from the keyboard and on touch, so
// the click is the other route to the full text). Only cells that are
// actually truncated become interactive; tables re-render on every
// load, so a MutationObserver re-marks cells after each render and
// after section switches, and resize re-marks them too.
function toggleTrunc(td){
  const on=td.classList.toggle('expanded');
  td.setAttribute('aria-expanded',on?'true':'false');
}
function markTrunc(){
  document.querySelectorAll('td.trunc').forEach(td=>{
    if(td.classList.contains('expanded')){td.setAttribute('tabindex','0');td.setAttribute('aria-expanded','true');return;}
    if(td.scrollWidth>td.clientWidth+1){td.setAttribute('tabindex','0');td.setAttribute('aria-expanded','false');}
    else{td.removeAttribute('tabindex');td.removeAttribute('aria-expanded');}
  });
}
let truncTimer=null;
function scheduleMarkTrunc(){
  if(truncTimer)return;
  truncTimer=setTimeout(()=>{truncTimer=null;markTrunc();},50);
}
document.addEventListener('click',e=>{
  if(e.target.closest&&e.target.closest('button,a,input,select,textarea'))return;
  const td=e.target.closest?e.target.closest('td.trunc'):null;
  if(!td)return;
  if(!td.classList.contains('expanded')&&td.scrollWidth<=td.clientWidth+1)return;
  toggleTrunc(td);
});
document.addEventListener('keydown',e=>{
  if(e.key!=='Enter'&&e.key!==' ')return;
  const td=e.target;
  if(!td||td.tagName!=='TD'||!td.classList.contains('trunc'))return;
  if(!td.hasAttribute('tabindex'))return;
  e.preventDefault();
  toggleTrunc(td);
});
new MutationObserver(scheduleMarkTrunc).observe(document.documentElement,{childList:true,subtree:true,attributes:true,attributeFilter:['class']});
window.addEventListener('resize',scheduleMarkTrunc);
function loadFail(el,fnName,msg){el.innerHTML='<p class="err">'+window.t('app.load_failed')+(msg?(window.t('app.colon')+esc(msg)):'')+window.t('app.period')+'<button class="ghost" onclick="'+fnName+'()">'+window.t('app.retry')+'</button></p>';}
async function init(){
  applyI18n();
  applySbCollapsed();
  try{ ME=await api('/api/me'); }catch(e){ if(e.message!=='unauth')$('who').textContent=t('app.load_fail_refresh'); return; }
  if(!ME.ok){location.href='/console/login';return;}
  $('who').textContent=ME.username+(ME.is_admin?t('app.who_admin'):'');
  renderWhoAvatar();
  if(!ME.is_admin){document.querySelectorAll('.adminonly').forEach(e=>e.style.display='none');}
  if(ME.is_admin)loadOverview(); loadDevices();
  if(ME.mfa_required&&!ME.mfa_enabled&&!location.hash)location.hash='#/profile';
  window.addEventListener('hashchange',routeFromHash);
  routeFromHash();
}
window.__onLangChange=()=>{
  syncThemeBtn();syncLangBtn();pwdRender();
  if(ME)$('who').textContent=ME.username+(ME.is_admin?t('app.who_admin'):'');
  const active=document.querySelector('nav button[data-s].active');
  const s=(active&&active.dataset.s)||'overview';
  setTopTitle(s);applySbCollapsed();
  if(s==='overview')loadOverview(); if(s==='devices')loadDevices();
  if(s==='relays')loadDevices();
  if(s==='groups'||s==='ugroups'||s==='perms')loadGroups();
  if(s==='logs'){if(ME&&ME.is_admin){loadOpLog(LOG_PAGE);loadLocks();}loadPresence(PRES_PAGE);}
  if(s==='audit')loadAuditCurrent();
  if(s==='users')loadUsers(); if(s==='tokens')loadTokens();
  if(s==='genclient'){loadGen();loadCfg();loadDl();} if(s.indexOf('cfg-')===0)loadSettings();
  if(s==='profile')loadMfa();
  if(RELAY_DETAIL_ID)showRelay(RELAY_DETAIL_ID);
  renderWhoAvatar();
  syncDevDetailsToggle();
};
// v38: hash routing — the console section lives in the URL (#/devices,
// #/devices/relay-3), so a refresh or browser back/forward restores the
// same view instead of always landing on overview.
const SECTIONS=['overview','devices','groups','ugroups','perms','audit','users','tokens','genclient','cfg-basic','cfg-db','cfg-security','cfg-sso','cfg-ldap','cfg-email','cfg-push','relays','logs','profile'];
const OLD_HASH={'settings':'cfg-basic'};
function sectionAllowed(s){
  if(SECTIONS.indexOf(s)<0)return false;
  if(['overview','users','ugroups','perms','relays','groups','cfg-basic','cfg-db','cfg-security','cfg-sso','cfg-ldap','cfg-email','cfg-push'].indexOf(s)>=0)return !!(ME&&ME.is_admin);
  return true;
}
function parseHash(){
  const m=(location.hash||'').match(/^#\/([a-z-]+)(?:\/relay-(\d+))?$/);
  if(m&&OLD_HASH[m[1]])m[1]=OLD_HASH[m[1]];
  if(!m||!sectionAllowed(m[1]))return {s:(ME&&ME.is_admin)?'overview':'devices',relay:null};
  // Relay detail moved to its own page in the console refresh; the
  // pre-refresh deep link #/devices/relay-N keeps working and is
  // canonicalized to #/relays/relay-N by routeFromHash.
  if(m[1]==='devices'&&m[2])return {s:'relays',relay:parseInt(m[2],10)};
  return {s:m[1],relay:(m[1]==='relays'&&m[2])?parseInt(m[2],10):null};
}
function showSection(s,relay){
  setTopTitle(s);
  document.querySelectorAll('nav button').forEach(x=>x.classList.remove('active'));
  const btn=document.querySelector('nav button[data-s="'+s+'"]');
  if(btn){btn.classList.add('active');document.querySelectorAll('.nav-sub.open').forEach(x=>x.classList.remove('open'));document.querySelectorAll('nav button[data-parent].open').forEach(x=>{x.classList.remove('open');x.setAttribute('aria-expanded','false');});const sub=btn.closest('.nav-sub');if(sub){sub.classList.add('open');const par=document.querySelector('nav button[data-parent="'+sub.dataset.sub+'"]');if(par){par.classList.add('active','open');par.setAttribute('aria-expanded','true');}}}
  document.querySelectorAll('section').forEach(x=>x.classList.remove('active'));
  $('s-'+s).classList.add('active');
  if(s!=='relays')closeRelayDetail();
  if(s==='overview')loadOverview();
  if(s==='devices')loadDevices();
  if(s==='groups'||s==='ugroups'||s==='perms')loadGroups();
  if(s==='relays'){
    if(relay){ loadDevices().then(()=>{ const r=parseHash(); if(r.s==='relays'&&r.relay===relay&&RELAY_DETAIL_ID!==relay)showRelay(relay); }); }
    else{ closeRelayDetail(); loadDevices(); }
  }
  if(s==='logs'){ if(ME&&ME.is_admin){ loadOpLog(LOG_PAGE); loadLocks(); } loadPresence(PRES_PAGE); }
  if(s==='audit')loadAuditCurrent();
  if(s==='users')loadUsers(); if(s==='tokens')loadTokens();
  if(s==='genclient'){loadGen();loadCfg();loadDl();} if(s.indexOf('cfg-')===0)loadSettings();
  if(s==='profile')loadMfa();
}
function routeFromHash(){
  const r=parseHash();
  const want=r.relay?'#/relays/relay-'+r.relay:'#/'+r.s;
  if(location.hash&&location.hash!==want)history.replaceState(null,'',want);
  showSection(r.s,r.relay);
}
// v46: sidebar collapse (Vben layout). The collapsed state persists in
// localStorage; under 1024px the sidebar is an icon rail by CSS and
// the toggle is hidden, so there is nothing to sync from JS.
const SB=$('sidebar');
let sbCollapsed=false;
try{sbCollapsed=localStorage.getItem('rdp-sb-collapsed')==='1';}catch(e){}
function applySbCollapsed(){
  SB.classList.toggle('collapsed',sbCollapsed);
  const b=$('sb-collapse');
  const k=sbCollapsed?'nav.expand':'nav.collapse';
  b.textContent=sbCollapsed?'»':'«';
  b.setAttribute('aria-label',t(k));
  b.title=t(k);
  b.setAttribute('aria-expanded',sbCollapsed?'false':'true');
}
function setTopTitle(s){const el=$('topbar-title');if(el)el.textContent=t('nav.'+s);}
$('sb-collapse').onclick=()=>{
  sbCollapsed=!sbCollapsed;
  try{localStorage.setItem('rdp-sb-collapsed',sbCollapsed?'1':'0');}catch(e){}
  applySbCollapsed();
};
document.querySelectorAll('nav button[data-s]').forEach(b=>b.onclick=()=>{
  const h='#/'+b.dataset.s;
  if(location.hash===h)routeFromHash(); else location.hash=h;
});
document.querySelectorAll('nav button[data-parent]').forEach(b=>b.onclick=()=>{
  const sub=document.querySelector('.nav-sub[data-sub="'+b.dataset.parent+'"]');
  const rail=SB.classList.contains('collapsed')||window.innerWidth<=1080;
  if(rail&&sub){const first=[...sub.querySelectorAll('button[data-s]')].find(x=>x.style.display!=='none'&&sectionAllowed(x.dataset.s));if(first){first.click();return;}}
  const open=sub&&sub.classList.toggle('open');
  b.classList.toggle('open',!!open);b.setAttribute('aria-expanded',open?'true':'false');
});
$('dev-refresh').onclick=()=>loadDevices();
// Device list state: cached payload for client-side filters, a 30 s
// auto-refresh (only while the devices section is visible), and a
// stale flag when the data is over 60 s old.
let DEV_CACHE=null,DEV_FILTER='all',DEV_TIMER=null,DEV_LAST_LOAD=0,DEV_RENDERED=[],DEV_GROUP_FILTER='all',DEV_SELECTED=new Set();
function devIsOnline(d,now){return (now-d.last_seen)<300;}
function renderDevStat(){
  if(!ME||!ME.is_admin||!DEV_CACHE)return;
  const devs=DEV_CACHE.devices||[];
  $('stat-devices').textContent=devs.length;
}
function renderDevices(){
  const j=DEV_CACHE; if(!j)return;
  let list=j.devices||[];
  if(DEV_FILTER==='online')list=list.filter(d=>devIsOnline(d,j.now));
  else if(DEV_FILTER==='offline')list=list.filter(d=>!devIsOnline(d,j.now));
  else if(DEV_FILTER==='unbound')list=list.filter(d=>!d.username);
  if(DEV_GROUP_FILTER==='none')list=list.filter(d=>!d.group_id);
  else if(DEV_GROUP_FILTER!=='all')list=list.filter(d=>String(d.group_id)===DEV_GROUP_FILTER);
  DEV_RENDERED=list;
  syncDevGroupControls();
  if(!list.length){$('dev-list').innerHTML='<p class="muted">'+t('dev.empty')+'</p>';return;}
  const admin=!!(ME&&ME.is_admin);
  const headers=admin?['',t('dev.id'),t('dev.status'),t('dev.hostname'),t('dev.remark'),t('dev.os'),t('dev.owner'),t('dev.group'),t('dev.version'),t('dev.last_seen'),t('dev.last_relay')]:[t('dev.id'),t('dev.status'),t('dev.hostname'),t('dev.remark'),t('dev.os'),t('dev.owner'),t('dev.group'),t('dev.version'),t('dev.last_seen'),t('dev.last_relay')];
  const cols=admin?'<colgroup><col style="width:3%"><col style="width:9%"><col style="width:6%"><col style="width:11%"><col style="width:11%"><col style="width:12%"><col style="width:11%"><col style="width:9%"><col style="width:6%"><col style="width:12%"><col style="width:10%"></colgroup>':'<colgroup><col style="width:10%"><col style="width:7%"><col style="width:12%"><col style="width:12%"><col style="width:13%"><col style="width:12%"><col style="width:9%"><col style="width:6%"><col style="width:12%"><col style="width:7%"></colgroup>';
  $('dev-list').innerHTML=totalLine(list.length)+tableOpen(t('dev.title'),headers,920,'',cols)+
    list.map((d,i)=>`<tr>${admin?'<td><input type="checkbox" class="dev-check" data-i="'+i+'"'+(DEV_SELECTED.has(d.device_id+'|'+d.uuid)?' checked':'')+' aria-label="'+esc(d.device_id)+'"></td>':''}<td class="mono">${esc(d.device_id)}</td><td>${devIsOnline(d,j.now)?'<span class="pill on">'+t('dev.online')+'</span>':'<span class="pill off">'+t('dev.offline')+'</span>'}</td><td class="trunc" title="${esc(d.hostname||'-')}">${esc(d.hostname||'-')}</td><td><button type="button" class="linkbtn" title="${t('dev.remark_title')}" onclick="openDevRemark(${i})">${d.remark?esc(d.remark):t('dev.remark_click')}</button></td><td class="trunc" title="${esc(d.os||'-')}">${d.os?'<span class="os-chip">'+esc(d.os)+'</span>':'-'}</td>${devOwnerCell(d,i,admin)}<td class="trunc" title="${esc(d.group_name||t('dev.ungrouped'))}">${d.group_name?esc(d.group_name):'<span class=muted>'+t('dev.ungrouped')+'</span>'}</td><td class="mono">${esc(d.version||'-')}</td><td class="trunc" title="${esc(d.last_seen?fmtTime(d.last_seen):'-')}">${d.last_seen?fmtTime(d.last_seen):'-'}</td><td class="trunc mono" title="${esc(d.last_relay||'-')}">${esc(d.last_relay||'-')}</td></tr>`).join('')+TABLE_CLOSE;
  document.querySelectorAll('.dev-check').forEach(c=>c.onchange=()=>{
    const d=DEV_RENDERED[parseInt(c.dataset.i,10)]; if(!d)return;
    const k=d.device_id+'|'+d.uuid;
    if(c.checked)DEV_SELECTED.add(k); else DEV_SELECTED.delete(k);
    syncDevBatch();
  });
  syncDevDetailsToggle();
}
function devOwnerCell(d,i,admin){
  const badge=d.owner_source==='manual'?'<span class="badge">'+t('dev.manual')+'</span>':'';
  if(!admin){
    const name=d.username?esc(d.username):'<span class=muted>'+t('dev.unbound')+'</span>';
    return '<td class="trunc" title="'+esc(d.username||t('dev.unbound'))+'">'+name+badge+'</td>';
  }
  const label=d.username?esc(d.username):t('dev.owner_click');
  return '<td><button type="button" class="linkbtn" title="'+t('dev.owner_title')+'" onclick="openDevOwner('+i+')">'+label+'</button>'+badge+'</td>';
}
let DEV_OWNER_TARGET=null;
async function openDevOwner(i){
  const d=DEV_RENDERED[i]; if(!d)return;
  let j; try{ j=await api('/api/admin/users'); }catch(e){ if(e.message!=='unauth')showToast(t('app.network_err'),'err'); return; }
  if(!j.ok){ showToast(j.error||t('app.op_failed'),'err'); return; }
  DEV_OWNER_TARGET=d;
  $('dev-owner-device').textContent=(d.hostname?d.hostname+' · ':'')+d.device_id;
  $('dev-owner-err').textContent='';
  const sel=$('dev-owner-select'); sel.innerHTML='';
  const unbound=document.createElement('option'); unbound.value=''; unbound.textContent=t('dev.unbound'); sel.appendChild(unbound);
  (j.users||[]).filter(u=>!u.disabled).forEach(u=>{const o=document.createElement('option');o.value=u.username;o.textContent=u.username;sel.appendChild(o);});
  sel.value=d.username||'';
  if(sel.value!==(d.username||''))sel.value='';
  $('dev-owner-dialog').showModal();
  sel.focus();
}
$('dev-owner-cancel').onclick=()=>$('dev-owner-dialog').close();
$('dev-owner-form').addEventListener('submit',async e=>{
  e.preventDefault();
  const d=DEV_OWNER_TARGET; if(!d)return;
  const btn=$('dev-owner-save'); if(btn.disabled)return; btn.disabled=true;
  try{
    const j=await api('/api/admin/devices/owner',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({device_id:d.device_id,uuid:d.uuid,username:$('dev-owner-select').value})});
    if(j.ok){ $('dev-owner-dialog').close(); showToast(t('set.saved'),'ok'); loadDevices(); }
    else $('dev-owner-err').textContent=j.error||t('app.op_failed');
  }catch(err){ if(err.message!=='unauth')$('dev-owner-err').textContent=t('app.network_err'); }
  btn.disabled=false;
});
let DEV_REMARK_TARGET=null;
function openDevRemark(i){
  const d=DEV_RENDERED[i]; if(!d)return;
  DEV_REMARK_TARGET=d;
  $('dev-remark-device').textContent=(d.hostname?d.hostname+' · ':'')+d.device_id;
  $('dev-remark-err').textContent='';
  $('dev-remark-input').value=d.remark||'';
  $('dev-remark-dialog').showModal();
  $('dev-remark-input').focus();
}
$('dev-remark-cancel').onclick=()=>$('dev-remark-dialog').close();
$('dev-remark-form').addEventListener('submit',async e=>{
  e.preventDefault();
  const d=DEV_REMARK_TARGET; if(!d)return;
  const btn=$('dev-remark-save'); if(btn.disabled)return; btn.disabled=true;
  try{
    const j=await api('/api/devices/remark',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({device_id:d.device_id,uuid:d.uuid,remark:$('dev-remark-input').value})});
    if(j.ok){ $('dev-remark-dialog').close(); showToast(t('set.saved'),'ok'); loadDevices(); }
    else $('dev-remark-err').textContent=j.error||t('app.op_failed');
  }catch(err){ if(err.message!=='unauth')$('dev-remark-err').textContent=t('app.network_err'); }
  btn.disabled=false;
});
function syncDevDetailsToggle(){
  const b=$('dev-details-toggle'); if(!b)return;
  const wrap=document.querySelector('#dev-list .table-wrapper');
  b.textContent=t(wrap&&wrap.classList.contains('show-all')?'dev.hide_details':'dev.show_details');
}
document.querySelectorAll('[data-devfilter]').forEach(b=>b.onclick=()=>{
  DEV_FILTER=b.dataset.devfilter;
  document.querySelectorAll('[data-devfilter]').forEach(x=>x.classList.toggle('active',x===b));
  renderDevices();
});
$('dev-details-toggle').onclick=()=>{
  const wrap=document.querySelector('#dev-list .table-wrapper');
  if(!wrap)return;
  wrap.classList.toggle('show-all');
  syncDevDetailsToggle();
};
function devAutoTick(){
  if($('s-devices').classList.contains('active')&&document.visibilityState==='visible'){
    const y=window.scrollY;
    loadDevices().then(()=>{window.scrollTo(0,y);});
  }else if(DEV_LAST_LOAD&&Date.now()-DEV_LAST_LOAD>60000){
    const st=$('dev-stale'); if(st)st.hidden=false;
  }
}
if(!DEV_TIMER)DEV_TIMER=setInterval(devAutoTick,30000);
document.addEventListener('visibilitychange',()=>{if(document.visibilityState==='visible'&&$('s-devices').classList.contains('active'))loadDevices();});

// ---- device groups & authorization (v1.0.1) ----
let GRP=null,GRP_EDIT=null;
function permLabels(perms){
  const defs=[[1,'grp.perm_control'],[2,'grp.perm_file'],[4,'grp.perm_port'],[8,'grp.perm_terminal'],[16,'grp.perm_camera']];
  return defs.filter(d=>perms&d[0]).map(d=>t(d[1])).join(curLang()==='en'?', ':'、');
}
async function loadGroups(){
  let j; try{ j=await api('/api/admin/groups'); }catch(e){ if(e.message!=='unauth')loadFail($('grp-dg-list'),'loadGroups'); return; }
  if(!j.ok){ loadFail($('grp-dg-list'),'loadGroups',j.error); return; }
  GRP=j; renderGroups();
}
function renderGroups(){
  if(!GRP)return;
  $('grp-strict').checked=!!GRP.strict;
  const dg=GRP.device_groups||[],ug=GRP.user_groups||[],grants=GRP.grants||[];
  $('grp-dg-list').innerHTML=!dg.length?'<p class="muted">'+t('grp.empty')+'</p>':
    tableOpen(t('grp.dg_title'),[t('grp.name'),t('grp.note'),t('grp.devices'),t('grp.grants'),t('usr.actions')],640,'','<colgroup><col style="width:24%"><col style="width:30%"><col style="width:12%"><col style="width:12%"><col style="width:22%"></colgroup>')+
    dg.map(g=>'<tr><td class="trunc" title="'+esc(g.name)+'">'+esc(g.name)+'</td><td class="trunc" title="'+esc(g.note||'-')+'">'+esc(g.note||'-')+'</td><td>'+g.device_count+'</td><td>'+g.grant_count+'</td><td><button type="button" class="linkbtn" onclick="openGrpEdit(\'dg\','+g.id+')">'+t('grp.rename')+'</button> <button type="button" class="linkbtn danger" onclick="delDeviceGroup('+g.id+')">'+t('app.delete')+'</button></td></tr>').join('')+TABLE_CLOSE;
  $('grp-ug-list').innerHTML=!ug.length?'<p class="muted">'+t('grp.empty')+'</p>':
    tableOpen(t('grp.ug_title'),[t('grp.name'),t('grp.members'),t('usr.actions')],720,'','<colgroup><col style="width:20%"><col style="width:56%"><col style="width:24%"></colgroup>')+
    ug.map(g=>{
      const chips=(g.members||[]).map(m=>'<span class="badge">'+esc(m)+' <button type="button" class="linkbtn" title="'+t('app.delete')+'" aria-label="'+t('app.delete')+' '+esc(m)+'" onclick="removeMember('+g.id+',\''+esc(m)+'\')">×</button></span>').join(' ');
      const opts=(GRP.users||[]).filter(u=>(g.members||[]).indexOf(u)<0).map(u=>'<option value="'+esc(u)+'">'+esc(u)+'</option>').join('');
      return '<tr><td class="trunc" title="'+esc(g.name)+'">'+esc(g.name)+'</td><td>'+chips+' <select id="grp-member-'+g.id+'" style="width:150px" aria-label="'+t('grp.add_member')+'"><option value="">'+t('grp.pick_user')+'</option>'+opts+'</select> <button type="button" class="ghost" onclick="addMember('+g.id+')">'+t('grp.add_member')+'</button></td><td><button type="button" class="linkbtn" onclick="openGrpEdit(\'ug\','+g.id+')">'+t('grp.rename')+'</button> <button type="button" class="linkbtn danger" onclick="delUserGroup('+g.id+')">'+t('app.delete')+'</button></td></tr>';
    }).join('')+TABLE_CLOSE;
  const dgName=id=>{const g=dg.find(x=>x.id===id);return g?g.name:'#'+id;};
  $('grp-grant-list').innerHTML=!grants.length?'<p class="muted">'+t('grp.empty')+'</p>':
    tableOpen(t('grp.grant_title'),[t('grp.subject'),t('grp.to_group'),t('grp.perms'),t('usr.actions')],720,'','<colgroup><col style="width:26%"><col style="width:22%"><col style="width:36%"><col style="width:16%"></colgroup>')+
    grants.map(g=>'<tr><td class="trunc" title="'+esc(g.subject)+'">'+esc(g.subject)+' <span class="badge">'+t(g.subject_type==='user'?'grp.subject_user':'grp.subject_ug')+'</span></td><td class="trunc" title="'+esc(dgName(g.device_group_id))+'">'+esc(dgName(g.device_group_id))+'</td><td>'+esc(permLabels(g.perms))+'</td><td><button type="button" class="linkbtn danger" onclick="delGrant('+g.id+')">'+t('app.delete')+'</button></td></tr>').join('')+TABLE_CLOSE;
  syncGrantForm();
}
function syncGrantForm(){
  if(!GRP)return;
  const type=$('grp-subject-type').value;
  const subjects=type==='user'?(GRP.users||[]):(GRP.user_groups||[]).map(g=>g.name);
  $('grp-subject').innerHTML='<option value="">'+t('grp.pick_subject')+'</option>'+subjects.map(x=>'<option value="'+esc(x)+'">'+esc(x)+'</option>').join('');
  $('grp-to-group').innerHTML='<option value="">'+t('grp.pick_group')+'</option>'+(GRP.device_groups||[]).map(g=>'<option value="'+g.id+'">'+esc(g.name)+'</option>').join('');
}
$('grp-subject-type').onchange=syncGrantForm;
$('grp-strict').onchange=async()=>{
  const box=$('grp-strict');
  if(!box.checked){
    box.checked=true;
    const ok=await openConfirm(t('set.confirm_off').replace('{n}',t('grp.strict')),t('set.confirm_disable'),true);
    if(!ok)return;
    box.checked=false;
  }
  try{
    const j=await api('/api/admin/policy',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({strict:box.checked})});
    if(j.ok){ if(GRP)GRP.strict=j.strict; showToast(t('grp.saved'),'ok'); }
    else{ box.checked=!box.checked; showToast(j.error||t('app.op_failed'),'err'); }
  }catch(e){ box.checked=!box.checked; if(e.message!=='unauth')showToast(t('app.network_err'),'err'); }
};
function openGrpEdit(kind,id){
  GRP_EDIT={kind:kind,id:id||null};
  const list=kind==='dg'?(GRP?GRP.device_groups:[]):(GRP?GRP.user_groups:[]);
  const cur=id?list.find(g=>g.id===id):null;
  $('grp-edit-title').textContent=id?t('grp.rename'):(kind==='dg'?t('grp.new_dg'):t('grp.new_ug'));
  $('grp-edit-name').value=cur?cur.name:'';
  $('grp-edit-note').value=cur?(cur.note||''):'';
  $('grp-edit-err').textContent='';
  $('grp-edit-dialog').showModal();
  $('grp-edit-name').focus();
  if(cur)$('grp-edit-name').select();
}
$('grp-new-dg').onclick=()=>openGrpEdit('dg',null);
$('grp-new-ug').onclick=()=>openGrpEdit('ug',null);
$('grp-edit-cancel').onclick=()=>$('grp-edit-dialog').close();
$('grp-edit-form').addEventListener('submit',async e=>{
  e.preventDefault();
  if(!GRP_EDIT)return;
  const btn=$('grp-edit-save'); if(btn.disabled)return; btn.disabled=true;
  const base=GRP_EDIT.kind==='dg'?'/api/admin/device-groups':'/api/admin/user-groups';
  const url=GRP_EDIT.id?base+'/'+GRP_EDIT.id:base;
  try{
    const j=await api(url,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({name:$('grp-edit-name').value.trim(),note:$('grp-edit-note').value.trim()})});
    if(j.ok){ $('grp-edit-dialog').close(); showToast(t('grp.saved'),'ok'); loadGroups(); }
    else $('grp-edit-err').textContent=j.error||t('app.op_failed');
  }catch(err){ if(err.message!=='unauth')$('grp-edit-err').textContent=t('app.network_err'); }
  btn.disabled=false;
});
async function delDeviceGroup(id){
  const g=GRP&&GRP.device_groups.find(x=>x.id===id); if(!g)return;
  if(!await openConfirm(t('grp.del_dg_confirm').replace('{n}',g.name),t('app.delete')))return;
  const j=await api('/api/admin/device-groups/'+id,{method:'DELETE'}).catch(()=>null);
  if(j&&j.ok){ showToast(t('grp.saved'),'ok'); loadGroups(); } else showToast((j&&j.error)||t('app.op_failed'),'err');
}
async function delUserGroup(id){
  const g=GRP&&GRP.user_groups.find(x=>x.id===id); if(!g)return;
  if(!await openConfirm(t('grp.del_ug_confirm').replace('{n}',g.name),t('app.delete')))return;
  const j=await api('/api/admin/user-groups/'+id,{method:'DELETE'}).catch(()=>null);
  if(j&&j.ok){ showToast(t('grp.saved'),'ok'); loadGroups(); } else showToast((j&&j.error)||t('app.op_failed'),'err');
}
async function addMember(id){
  const sel=$('grp-member-'+id); if(!sel||!sel.value)return;
  const j=await api('/api/admin/user-groups/'+id+'/members',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:sel.value,action:'add'})}).catch(()=>null);
  if(j&&j.ok)loadGroups(); else showToast((j&&j.error)||t('app.op_failed'),'err');
}
async function removeMember(id,username){
  const j=await api('/api/admin/user-groups/'+id+'/members',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:username,action:'remove'})}).catch(()=>null);
  if(j&&j.ok)loadGroups(); else showToast((j&&j.error)||t('app.op_failed'),'err');
}
$('grp-add-grant').onclick=async()=>{
  let perms=0;
  document.querySelectorAll('.grp-perm').forEach(c=>{ if(c.checked)perms|=parseInt(c.value,10); });
  if(!perms){ showToast(t('grp.need_perm'),'err'); return; }
  const subject=$('grp-subject').value, gid=parseInt($('grp-to-group').value,10);
  if(!subject||!gid){ showToast(t('app.op_failed'),'err'); return; }
  const j=await api('/api/admin/grants',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({subject_type:$('grp-subject-type').value,subject:subject,device_group_id:gid,perms:perms})}).catch(()=>null);
  if(j&&j.ok){ showToast(t('grp.saved'),'ok'); loadGroups(); } else showToast((j&&j.error)||t('app.op_failed'),'err');
};
async function delGrant(id){
  if(!await openConfirm(t('grp.del_grant_confirm'),t('app.delete')))return;
  const j=await api('/api/admin/grants/'+id,{method:'DELETE'}).catch(()=>null);
  if(j&&j.ok){ showToast(t('grp.saved'),'ok'); loadGroups(); } else showToast((j&&j.error)||t('app.op_failed'),'err');
}
// device list group filter + batch move
function syncDevGroupControls(){
  const groups=(DEV_CACHE&&DEV_CACHE.device_groups)||[];
  const f=$('dev-group-filter'),mv=$('dev-move-target');
  if(f){
    const cur=DEV_GROUP_FILTER;
    f.innerHTML='<option value="all">'+t('dev.group_all')+'</option><option value="none">'+t('dev.ungrouped')+'</option>'+groups.map(g=>'<option value="'+g.id+'">'+esc(g.name)+'</option>').join('');
    f.value=cur; if(f.value!==cur){DEV_GROUP_FILTER='all';f.value='all';}
  }
  if(mv){
    const cur=mv.value;
    mv.innerHTML='<option value="">'+t('dev.ungrouped')+'</option>'+groups.map(g=>'<option value="'+g.id+'">'+esc(g.name)+'</option>').join('');
    mv.value=cur;
  }
  syncDevBatch();
}
function syncDevBatch(){
  const bar=$('dev-batch'); if(!bar)return;
  bar.hidden=DEV_SELECTED.size===0;
  $('dev-selected').textContent=t('dev.selected').replace('{n}',DEV_SELECTED.size);
}
$('dev-group-filter').onchange=()=>{DEV_GROUP_FILTER=$('dev-group-filter').value;renderDevices();};
$('dev-move-btn').onclick=async()=>{
  const devices=[...DEV_SELECTED].map(k=>{const p=k.split('|');return {device_id:p[0],uuid:p.slice(1).join('|')};});
  if(!devices.length)return;
  const gid=$('dev-move-target').value;
  const j=await api('/api/admin/devices/group',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({devices:devices,group_id:gid?parseInt(gid,10):null})}).catch(()=>null);
  if(j&&j.ok){ DEV_SELECTED.clear(); showToast(t('grp.saved'),'ok'); loadDevices(); }
  else showToast((j&&j.error)||t('app.op_failed'),'err');
};
$('profilemenu').onclick=()=>{location.hash='#/profile';};
$('logout').onclick=async()=>{try{await api('/api/auth/logout',{method:'POST'});}catch(e){} location.href='/console/login';};
$('pwd-submit').onclick=async()=>{
  const btn=$('pwd-submit'); if(btn.disabled)return; btn.disabled=true;
  $('pwd-err').textContent='';$('pwd-ok').textContent='';
  const old=$('pwd-old').value, nw=$('pwd-new').value, cf=$('pwd-confirm').value;
  if(!old){$('pwd-err').textContent=t('pwd.empty_old');btn.disabled=false;return;}
  if(nw.length<6){$('pwd-err').textContent=t('pwd.short');btn.disabled=false;return;}
  if(nw!==cf){$('pwd-err').textContent=t('pwd.mismatch');btn.disabled=false;return;}
  try{
    const j=await api('/api/auth/change-password',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({old_password:old,new_password:nw})});
    if(j.ok){$('pwd-old').value='';$('pwd-new').value='';$('pwd-confirm').value='';$('pwd-ok').textContent=t('pwd.ok');PWD_OPEN=false;pwdRender();}else{$('pwd-err').textContent=j.error||t('app.failed');}
  }catch(e){ if(e.message!=='unauth')$('pwd-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
let PWD_OPEN=false;
function pwdRender(){
  $('pwd-form').style.display=PWD_OPEN?'':'none';
  const tg=$('pwd-toggle');
  tg.textContent=PWD_OPEN?t('pwd.collapse'):t('pwd.open');
  tg.setAttribute('aria-expanded',PWD_OPEN?'true':'false');
}
$('pwd-toggle').onclick=()=>{PWD_OPEN=!PWD_OPEN;pwdRender();if(PWD_OPEN)$('pwd-old').focus();};
$('pwd-cancel').onclick=()=>{
  $('pwd-old').value='';$('pwd-new').value='';$('pwd-confirm').value='';
  $('pwd-err').textContent='';$('pwd-ok').textContent='';
  PWD_OPEN=false;pwdRender();
};
let MFA_CODES=[];
function mfaShowCodes(codes){MFA_CODES=codes;$('mfa-codes').textContent=codes.join('\n');$('mfa-recovery').style.display='';}
let MFA_OPEN=false,MFA_STATE=null;
async function mfaRender(){
  const j=MFA_STATE; if(!j)return;
  $('mfa-status').textContent=t('mfa.title')+' '+(j.enabled?t('mfa.on'):t('mfa.off'))+(j.enabled?' · '+t('mfa.left')+' '+j.recovery_left:'')+((j.required&&!j.enabled)?' · '+t('mfa.required'):'');
  const tg=$('mfa-toggle');
  tg.textContent=MFA_OPEN?t('mfa.collapse'):(j.enabled?t('mfa.manage'):t('mfa.bind'));
  tg.setAttribute('aria-expanded',MFA_OPEN?'true':'false');
  $('mfa-setup').style.display=(MFA_OPEN&&!j.enabled)?'':'none';
  $('mfa-manage').style.display=(MFA_OPEN&&j.enabled)?'':'none';
  if(MFA_OPEN&&!j.enabled&&!$('mfa-secret').value){
    const s=await api('/api/me/mfa/setup',{method:'POST'});
    if(s.ok){$('mfa-secret').value=s.secret;drawQr('mfa-qr',s.uri);}
  }
}
async function loadMfa(){
  const j=await api('/api/me/mfa'); if(!j.ok)return;
  MFA_STATE=j;
  if(j.required&&!j.enabled)MFA_OPEN=true;
  await mfaRender();
}
$('mfa-toggle').onclick=()=>{MFA_OPEN=!MFA_OPEN;mfaRender();};
function drawQr(id,text){
  const cv=$(id);if(!cv)return;let qr=null;
  for(let tn=1;tn<=40&&!qr;tn++){try{const q=qrcode(tn,'M');q.addData(text);q.make();qr=q;}catch(e){}}
  if(!qr)return;const n=qr.getModuleCount(),m=4,cell=4,size=(n+2*m)*cell;
  cv.width=size;cv.height=size;const ctx=cv.getContext('2d');if(!ctx)return;
  ctx.fillStyle='#ffffff';ctx.fillRect(0,0,size,size);ctx.fillStyle='#000000';
  for(let r=0;r<n;r++)for(let c=0;c<n;c++)if(qr.isDark(r,c))ctx.fillRect((c+m)*cell,(r+m)*cell,cell,cell);
}
$('mfa-copy').onclick=e=>copyText($('mfa-secret').value,e.target);
$('mfa-enable').onclick=async()=>{
  $('mfa-err').textContent='';
  const j=await api('/api/me/mfa/enable',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({code:$('mfa-enable-code').value})});
  if(j.ok){$('mfa-ok').textContent=t('mfa.on');mfaShowCodes(j.recovery_codes);$('mfa-secret').value='';MFA_OPEN=false;await loadMfa();}
  else $('mfa-err').textContent=j.error||t('app.failed');
};
async function mfaManage(path){
  $('mfa-err').textContent='';
  const j=await api(path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({password:$('mfa-pwd').value,code:$('mfa-manage-code').value})});
  if(j.ok){$('mfa-pwd').value='';$('mfa-manage-code').value='';if(j.recovery_codes)mfaShowCodes(j.recovery_codes);MFA_OPEN=false;await loadMfa();}
  else $('mfa-err').textContent=j.error||t('app.failed');
}
$('mfa-regen').onclick=()=>mfaManage('/api/me/mfa/recovery');
$('mfa-disable').onclick=()=>mfaManage('/api/me/mfa/disable');
$('mfa-download').onclick=()=>{
  const acct=(ME&&ME.username?String(ME.username):'').replace(/[\r\n]+/g,' ');
  const head='VantDesk 双重验证恢复码 / Two-factor authentication recovery codes\n'
    +'账号 / Account: '+acct+'\n'
    +'用途：登录时无法使用验证器 App 时，用恢复码完成第二步验证。每个恢复码只能使用一次，请妥善保存，无需与他人分享。\n'
    +'Purpose: Use a recovery code for the second sign-in step when your authenticator app is unavailable. Each code works once. Keep them safe and do not share.\n\n';
  const blob=new Blob([head+MFA_CODES.join('\n')+'\n'],{type:'text/plain'});
  const a=document.createElement('a');a.href=URL.createObjectURL(blob);a.download='recovery-codes.txt';a.click();URL.revokeObjectURL(a.href);
};
$('mfa-saved').onclick=()=>{MFA_CODES=[];$('mfa-codes').textContent='';$('mfa-recovery').style.display='none';};

// ---- small top toast (brief hints, no modal popups) ----
let toastTimer=null;
function showToast(msg,kind){
  const el=$('toast');
  el.textContent=(kind==='ok'?'✓ ':'')+msg;
  el.className=kind==='ok'?'ok':kind==='err'?'err':'';
  el.style.display='block';
  if(toastTimer)clearTimeout(toastTimer);
  toastTimer=setTimeout(()=>{el.style.display='none';},2500);
}

// ---- shared confirm / password dialogs (native <dialog>, same
// styling as the avatar dialog; replaces confirm()/prompt()/alert()
// so feedback stays in-page and in-theme) ----
let __confirmResolve=null;
function openConfirm(msg,okLabel,danger){
  return new Promise(res=>{
    __confirmResolve=res;
    $('confirm-msg').textContent=msg;
    const ok=$('confirm-ok');
    ok.textContent=okLabel;
    ok.className=danger===false?'':'danger';
    $('confirm-dialog').showModal();
  });
}
$('confirm-cancel').onclick=()=>{$('confirm-dialog').close();};
$('confirm-ok').onclick=()=>{if(__confirmResolve){__confirmResolve(true);__confirmResolve=null;}$('confirm-dialog').close();};
$('confirm-dialog').addEventListener('close',()=>{if(__confirmResolve){__confirmResolve(false);__confirmResolve=null;}});
let __pwdResolve=null;
function openPwdDialog(name){
  return new Promise(res=>{
    __pwdResolve=res;
    $('pwd-dialog-msg').textContent=t('usr.pwd_prompt').replace('{n}',name);
    $('pwd-dialog-input').value='';
    $('pwd-dialog-err').textContent='';
    $('pwd-dialog').showModal();
    $('pwd-dialog-input').focus();
  });
}
$('pwd-dialog-cancel').onclick=()=>{$('pwd-dialog').close();};
$('pwd-dialog-ok').onclick=()=>{
  const v=$('pwd-dialog-input').value;
  if(v.length<6){$('pwd-dialog-err').textContent=t('pwd.short');return;}
  if(__pwdResolve){__pwdResolve(v);__pwdResolve=null;}
  $('pwd-dialog').close();
};
$('pwd-dialog').addEventListener('close',()=>{if(__pwdResolve){__pwdResolve(null);__pwdResolve=null;}});

// ---- theme (light / dark / system, persisted in localStorage) ----
// The topbar control is an icon button: a click cycles
// light -> dark -> system; the icon and title follow the mode.
const THEME_MODES=['light','dark','system'];
const THEME_ICONS={
light:'<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><circle cx="8" cy="8" r="3"/><path d="M8 1.6v1.7M8 12.7v1.7M1.6 8h1.7M12.7 8h1.7M3.4 3.4l1.2 1.2M11.4 11.4l1.2 1.2M12.6 3.4l-1.2 1.2M4.6 11.4l-1.2 1.2"/></svg>',
dark:'<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M13.4 10.4A5.9 5.9 0 1 1 5.6 2.6a4.7 4.7 0 0 0 7.8 7.8z"/></svg>',
system:'<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="1.8" y="2.8" width="12.4" height="9" rx="1.2"/><path d="M6 14.6h4M8 11.8v2.8"/></svg>'};
let themeMode='system';
try{themeMode=localStorage.getItem('rdp-theme')||'system';}catch(e){}
if(THEME_MODES.indexOf(themeMode)<0)themeMode='system';
function syncThemeBtn(){
  const b=$('theme-btn'); if(!b)return;
  b.innerHTML=THEME_ICONS[themeMode];
  b.title=t('theme.'+themeMode);
  b.setAttribute('aria-label',t('theme.'+themeMode));
}
$('theme-btn').onclick=()=>{
  themeMode=THEME_MODES[(THEME_MODES.indexOf(themeMode)+1)%THEME_MODES.length];
  document.documentElement.dataset.theme=themeMode;
  try{localStorage.setItem('rdp-theme',themeMode);}catch(e){}
  syncThemeBtn();
};
syncThemeBtn();

// ---- language (topbar globe icon toggles zh <-> en) ----
function syncLangBtn(){
  const b=$('lang-btn'); if(!b)return;
  const name=curLang()==='zh'?'中文':'English';
  b.title=name;
  b.setAttribute('aria-label',name);
}
$('lang-btn').onclick=()=>{setLang(curLang()==='zh'?'en':'zh');};
syncLangBtn();

// ---- topbar user menu (avatar / change password / logout) ----
const userMenu=$('user-menu');
const userMenuBtn=$('user-menu-btn');
function closeUserMenu(){userMenu.hidden=true;userMenuBtn.setAttribute('aria-expanded','false');}
userMenuBtn.onclick=e=>{
  e.stopPropagation();
  if(userMenu.hidden){userMenu.hidden=false;userMenuBtn.setAttribute('aria-expanded','true');}
  else closeUserMenu();
};
document.addEventListener('click',e=>{
  if(!userMenu.hidden&&!(e.target.closest&&e.target.closest('.user-menu-wrap')))closeUserMenu();
});
document.addEventListener('keydown',e=>{if(e.key!=='Escape')return;closeUserMenu();if(SB.classList.contains('open')){closeDrawer();$('menu-btn').focus();}});
userMenu.addEventListener('click',()=>closeUserMenu());

// ---- topbar search: devices + users from the console's own
// account-scoped endpoints (same data the devices/users pages show).
const searchInput=$('top-search');
const searchBox=$('search-results');
let searchTimer=null,searchSeq=0,searchActive=-1;
function closeSearch(){searchBox.hidden=true;searchBox.innerHTML='';searchActive=-1;searchInput.removeAttribute('aria-activedescendant');searchInput.setAttribute('aria-expanded','false');}
async function runSearch(q){
  const seq=++searchSeq;
  let devs=[],users=[];
  try{const j=await api('/api/devices'); if(j&&j.ok)devs=j.devices||[];}
  catch(e){ if(e.message==='unauth')return; }
  if(ME&&ME.is_admin){
    try{const j=await api('/api/admin/users'); if(j&&j.ok)users=j.users||[];}
    catch(e){ if(e.message==='unauth')return; }
  }
  if(seq!==searchSeq||document.activeElement!==searchInput)return;
  searchActive=-1;searchInput.removeAttribute('aria-activedescendant');
  const needle=q.toLowerCase();
  const dm=devs.filter(d=>[d.device_id,d.hostname,d.username,d.last_relay].some(v=>(v||'').toLowerCase().includes(needle))).slice(0,6);
  const um=users.filter(u=>(u.username||'').toLowerCase().includes(needle)).slice(0,5);
  if(!dm.length&&!um.length){
    searchBox.innerHTML='<div class="srch-empty">'+esc(t('search.empty'))+'</div>';
    searchBox.hidden=false;
    searchInput.setAttribute('aria-expanded','true');
    return;
  }
  let h='';
  if(dm.length){
    h+='<div class="srch-group">'+esc(t('search.devices'))+'</div>'+dm.map((d,i)=>'<button type="button" class="srch-item" role="option" id="srch-item-d'+i+'" aria-selected="false" data-kind="dev" data-id="'+esc(d.device_id)+'"><span>'+esc(d.hostname||d.device_id)+'</span><span class="sub">'+esc(d.device_id)+(d.username?' · '+esc(d.username):'')+(d.last_relay?' · '+esc(d.last_relay):'')+'</span></button>').join('');
  }
  if(um.length){
    h+='<div class="srch-group">'+esc(t('search.users'))+'</div>'+um.map((u,i)=>'<button type="button" class="srch-item" role="option" id="srch-item-u'+i+'" aria-selected="false" data-kind="usr" data-id="'+esc(u.username)+'"><span>'+esc(u.username)+'</span><span class="sub">'+esc(u.is_admin?t('usr.admin'):t('usr.regular'))+'</span></button>').join('');
  }
  searchBox.innerHTML=h;
  searchBox.hidden=false;
  searchInput.setAttribute('aria-expanded','true');
}
function locateInTable(section,wrapSel,text){
  if(location.hash==='#/'+section)routeFromHash(); else location.hash='#/'+section;
  let tries=0;
  const iv=setInterval(()=>{
    tries++;
    const wrap=document.querySelector(wrapSel);
    const cell=wrap?Array.from(wrap.querySelectorAll('td')).find(td=>td.textContent.includes(text)):null;
    if(cell){
      clearInterval(iv);
      const tr=cell.closest('tr');
      tr.classList.add('srch-hit');
      tr.scrollIntoView({block:'center',behavior:'smooth'});
      setTimeout(()=>tr.classList.remove('srch-hit'),2600);
    }else if(tries>15)clearInterval(iv);
  },200);
}
searchInput.addEventListener('input',()=>{
  const q=searchInput.value.trim();
  if(searchTimer)clearTimeout(searchTimer);
  if(!q){closeSearch();return;}
  searchTimer=setTimeout(()=>runSearch(q),220);
});
function setSearchActive(i){
  const items=searchBox.querySelectorAll('.srch-item');
  if(!items.length){searchActive=-1;return;}
  searchActive=Math.max(0,Math.min(i,items.length-1));
  items.forEach((it,j)=>{it.classList.toggle('active',j===searchActive);it.setAttribute('aria-selected',j===searchActive?'true':'false');});
  const cur=items[searchActive];
  if(cur.id)searchInput.setAttribute('aria-activedescendant',cur.id);
}
searchInput.addEventListener('keydown',e=>{
  if(e.key==='Escape'){closeSearch();searchInput.blur();}
  else if(e.key==='ArrowDown'){e.preventDefault();setSearchActive(searchActive+1);}
  else if(e.key==='ArrowUp'){e.preventDefault();setSearchActive(searchActive-1);}
  else if(e.key==='Enter'){const items=searchBox.querySelectorAll('.srch-item');const f=searchActive>=0?items[searchActive]:items[0];if(f)f.click();}
});
searchBox.addEventListener('click',e=>{
  const b=e.target.closest?e.target.closest('.srch-item'):null;
  if(!b)return;
  const kind=b.getAttribute('data-kind'),id=b.getAttribute('data-id');
  closeSearch();
  searchInput.value='';
  if(kind==='dev')locateInTable('devices','#dev-list',id);
  else locateInTable('users','#user-list',id);
});
document.addEventListener('click',e=>{
  if(e.target.closest&&!e.target.closest('.search-wrap'))closeSearch();
});

// ---- mobile drawer ----
const sbOverlay=$('sb-overlay');
function closeDrawer(){SB.classList.remove('open');sbOverlay.classList.remove('show');}
$('menu-btn').onclick=()=>{SB.classList.add('open');sbOverlay.classList.add('show');const f=SB.querySelector('nav button');if(f)f.focus();};
sbOverlay.onclick=closeDrawer;
document.querySelectorAll('nav button[data-s]').forEach(b=>b.addEventListener('click',closeDrawer));

// ---- avatars ----
// Preset ids mirror the server-side AVATAR_PRESETS list; each preset
// is a small inline SVG (background + simple glyph), rendered at any
// size. Uploaded avatars are data: URLs and render as <img>.
const AV_PRESETS={
cat:{bg:'#f59e0b',fg:'#fff7ed',d:'M20 30c-6 0-10-5-10-11 0-2 1-4 2-5C11 10 15 7 20 7s9 3 11 7c1 1 2 3 2 5 0 6-4 11-10 11zM16 17h.1M24 17h.1M20 21c1 1 2 1 3 0'},
fox:{bg:'#ea580c',fg:'#fff7ed',d:'M8 8l8 5h8l8-5-2 12c-1 6-5 10-10 10S11 26 10 20L8 8zM16 20h.1M24 20h.1'},
owl:{bg:'#0ea5e9',fg:'#f0f9ff',d:'M20 6c7 0 12 5 12 13 0 8-5 13-12 13S8 27 8 19C8 11 13 6 20 6zM15 18h.1M25 18h.1M20 22v3'},
panda:{bg:'#334155',fg:'#f8fafc',d:'M12 10a4 4 0 1 1 3-6M28 10a4 4 0 1 0-3-6M20 8c7 0 11 5 11 12s-4 12-11 12S9 27 9 20s4-12 11-12zM15 19h.1M25 19h.1M20 24h.1'},
robot:{bg:'#6366f1',fg:'#eef2ff',d:'M20 4v5M14 9h12a6 6 0 0 1 6 6v8a6 6 0 0 1-6 6H14a6 6 0 0 1-6-6v-8a6 6 0 0 1 6-6zM16 18h.1M24 18h.1M16 24h8'},
frog:{bg:'#22c55e',fg:'#f0fdf4',d:'M13 12a5 5 0 1 1 2-8M27 12a5 5 0 1 0-2-8M20 10c7 0 12 4 12 10s-5 10-12 10S8 26 8 20s5-10 12-10zM15 20h.1M25 20h.1'},
whale:{bg:'#0284c7',fg:'#f0f9ff',d:'M6 22c0-6 6-11 13-11 4 0 7 1 9 3l6-3-1 6c3 2 5 5 5 8 0 7-6 12-14 12S6 29 6 22zM14 19h.1'},
rocket:{bg:'#7c3aed',fg:'#f5f3ff',d:'M20 4c4 3 6 8 6 14l-6 6-6-6c0-6 2-11 6-14zM20 12a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zM14 24l-4 4M26 24l4 4'},
planet:{bg:'#0891b2',fg:'#ecfeff',d:'M20 10a8 8 0 1 1 0 16 8 8 0 0 1 0-16zM5 26c8 3 22 3 30-2M8 15c6-3 18-3 24 1'},
mountain:{bg:'#0d9488',fg:'#f0fdfa',d:'M4 30L16 12l5 7 4-5 11 16H4zM16 12l2 3'},
bolt:{bg:'#eab308',fg:'#fefce8',d:'M22 4L8 22h8l-2 8L28 14h-8l2-10z'},
leaf:{bg:'#65a30d',fg:'#f7fee7',d:'M32 8C20 8 10 14 9 26c0 2 0 4 1 6 1-2 2-4 4-5C18 30 30 22 32 8zM12 28C16 20 22 14 28 11'}};
function avatarHtml(v,size){
  size=size||32;
  if(v&&v.indexOf('data:')===0)return '<span class="avatar" style="width:'+size+'px;height:'+size+'px"><img src="'+v+'" alt=""></span>';
  const p=AV_PRESETS[v]||AV_PRESETS.cat;
  return '<span class="avatar" style="width:'+size+'px;height:'+size+'px"><svg viewBox="0 0 40 40"><rect width="40" height="40" fill="'+p.bg+'"/><path d="'+p.d+'" fill="none" stroke="'+p.fg+'" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"/></svg></span>';
}
function renderWhoAvatar(){
  if(!ME)return;
  $('who-av').innerHTML=avatarHtml(ME.avatar,30);
  const ua=$('um-av'); if(ua)ua.innerHTML=avatarHtml(ME.avatar,36);
  const pa=$('profile-av'); if(pa)pa.innerHTML=avatarHtml(ME.avatar,64);
  const pn=$('profile-name'); if(pn)pn.textContent=ME.username;
  const pr=$('profile-role'); if(pr)pr.textContent=ME.is_admin?t('usr.admin'):t('usr.regular');
  const un=$('um-name'); if(un)un.textContent=ME.username;
  const us=$('um-sub'); if(us)us.textContent=ME.is_admin?t('usr.admin'):t('usr.regular');
  const pe=$('profile-email'); if(pe)pe.textContent=ME.email?(ME.email+' · '+t(ME.email_verified?'profile.email_verified':'profile.email_unverified')):t('profile.email_none');
}
$('email-toggle').onclick=()=>{
  const f=$('email-form'); const open=f.style.display==='none';
  f.style.display=open?'':'none';
  $('email-toggle').setAttribute('aria-expanded',open?'true':'false');
  $('email-toggle').textContent=t(open?'pwd.collapse':'pwd.open');
  if(open)$('email-input').value=(ME&&ME.email)||'';
};
$('email-cancel').onclick=()=>{ $('email-form').style.display='none'; $('email-toggle').setAttribute('aria-expanded','false'); $('email-toggle').textContent=t('pwd.open'); };
$('email-submit').onclick=async()=>{
  $('email-err').textContent=''; $('email-ok').textContent='';
  try{
    const j=await api('/api/me/email',{method:'PATCH',headers:{'Content-Type':'application/json'},body:JSON.stringify({email:$('email-input').value.trim()})});
    if(j.ok&&j.pending){ $('email-code-row').style.display=''; $('email-verify').style.display=''; $('email-ok').textContent=t('profile.email_sent'); $('email-code').focus(); }
    else if(j.ok){ ME.email=j.email; ME.email_verified=!!j.email_verified; renderWhoAvatar(); $('email-ok').textContent=t('profile.email_ok'); $('email-cancel').onclick(); }
    else $('email-err').textContent=j.error||t('app.failed');
  }catch(e){ if(e.message!=='unauth')$('email-err').textContent=t('app.network_err'); }
};
$('email-verify').onclick=async()=>{
  $('email-err').textContent='';
  try{
    const j=await api('/api/me/email/verify',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({code:$('email-code').value.trim()})});
    if(j.ok){ ME.email=j.email; ME.email_verified=true; renderWhoAvatar(); $('email-code-row').style.display='none'; $('email-verify').style.display='none'; $('email-ok').textContent=t('profile.email_verify_ok'); $('email-cancel').onclick(); }
    else $('email-err').textContent=j.error||t('app.failed');
  }catch(e){ if(e.message!=='unauth')$('email-err').textContent=t('app.network_err'); }
};
$('avamenu').onclick=()=>{
  $('av-err').textContent='';
  $('av-grid').innerHTML=Object.keys(AV_PRESETS).map(k=>'<button type="button" class="av-opt'+(ME&&ME.avatar===k?' sel':'')+'" data-av="'+k+'" title="'+k+'">'+avatarHtml(k,44)+'</button>').join('');
  document.querySelectorAll('.av-opt').forEach(b=>b.onclick=()=>saveAvatar(b.dataset.av));
  $('av-dialog').showModal();
};
$('av-close').onclick=()=>$('av-dialog').close();
async function saveAvatar(v){
  $('av-err').textContent='';
  try{
    const j=await api('/api/me/avatar',{method:'PATCH',headers:{'Content-Type':'application/json'},body:JSON.stringify({avatar:v})});
    if(j.ok){ME.avatar=j.avatar;renderWhoAvatar();$('av-dialog').close();}
    else $('av-err').textContent=j.error||t('app.failed');
  }catch(e){ if(e.message!=='unauth')$('av-err').textContent=t('app.network_err'); }
}
$('av-file').onchange=()=>{
  const f=$('av-file').files[0]; if(!f)return;
  const img=new Image();
  img.onload=()=>{
    const c=document.createElement('canvas');
    const s=Math.min(1,128/Math.max(img.width,img.height));
    c.width=Math.max(1,Math.round(img.width*s)); c.height=Math.max(1,Math.round(img.height*s));
    c.getContext('2d').drawImage(img,0,0,c.width,c.height);
    URL.revokeObjectURL(img.src);
    saveAvatar(c.toDataURL('image/png'));
  };
  img.onerror=()=>{$('av-err').textContent=t('av.bad_image');};
  img.src=URL.createObjectURL(f);
};

// ---- log management ----
let LOG_PAGE=1;
const OP_ACTIONS=['login_ok','login_fail','logout','change_password','reset_password','create_user','delete_user','settings_save','gen_client','delete_gen_client','delete_token','delete_relay','unlock','oplog_clear','device_bind','device_unbind','mfa_enable','mfa_disable','mfa_recovery','mfa_reset','email_update'];
(function(){
  const sel=$('log-action');
  OP_ACTIONS.forEach(a=>{const o=document.createElement('option');o.value=a;o.textContent='';o.dataset.i18n='log.act.'+a;sel.appendChild(o);});
})();
function logRange(){
  let from=0,to=0;
  const f=$('log-from').value, tv=$('log-to').value;
  if(f)from=Math.floor(new Date(f+'T00:00:00').getTime()/1000);
  if(tv)to=Math.floor(new Date(tv+'T23:59:59').getTime()/1000);
  return {from:from,to:to};
}
async function loadOpLog(page){
  LOG_PAGE=page||1;
  const r=logRange();
  const qs=new URLSearchParams({page:LOG_PAGE,page_size:50,user:$('log-user').value.trim(),action:$('log-action').value});
  if(r.from)qs.set('from',r.from); if(r.to)qs.set('to',r.to);
  let j; try{ j=await api('/api/admin/op-log?'+qs.toString()); }catch(e){ if(e.message!=='unauth')loadFail($('log-list'),'loadOpLog'); return; }
  if(!j.ok){ loadFail($('log-list'),'loadOpLog',j.error); return; }
  if(!j.items.length){ $('log-list').innerHTML='<p class="muted">'+t('log.empty')+'</p>'; }
  else{
    $('log-list').innerHTML=tableOpen(t('log.op_title'),[t('log.time'),t('usr.username'),t('log.ip'),t('log.action'),t('log.detail')],760,'','<colgroup><col style="width:18%"><col style="width:13%"><col style="width:14%"><col style="width:12%"><col style="width:43%"></colgroup>')+
    j.items.map(x=>'<tr><td class="trunc" title="'+esc(fmtTime(x.ts))+'">'+fmtTime(x.ts)+'</td><td class="trunc" title="'+esc(x.username)+'">'+esc(x.username)+'</td><td class="trunc mono" title="'+esc(x.ip||'-')+'">'+esc(x.ip||'-')+'</td><td>'+esc(t('log.act.'+x.action)===('log.act.'+x.action)?x.action:t('log.act.'+x.action))+'</td><td class="trunc" title="'+esc(x.detail||'-')+'">'+esc(x.detail||'-')+'</td></tr>').join('')+TABLE_CLOSE;
  }
  $('log-pager').innerHTML=pagerHtml(LOG_PAGE,j.total,50,'loadOpLog');
}
let PRES_PAGE=1;
async function loadPresence(page){
  PRES_PAGE=page||1;
  const qs=new URLSearchParams({page:PRES_PAGE,page_size:50,q:$('pres-q').value.trim()});
  let j; try{ j=await api('/api/presence?'+qs.toString()); }catch(e){ if(e.message!=='unauth')loadFail($('pres-list'),'loadPresence'); return; }
  if(!j.ok){ loadFail($('pres-list'),'loadPresence',j.error); return; }
  if(!j.items.length){ $('pres-list').innerHTML='<p class="muted">'+t('log.empty')+'</p>'; }
  else{
    $('pres-list').innerHTML=tableOpen(t('log.presence_title'),[t('log.time'),t('dev.id'),t('usr.username'),t('log.event')],760,'','<colgroup><col style="width:22%"><col style="width:24%"><col style="width:24%"><col style="width:30%"></colgroup>')+
    j.items.map(x=>'<tr><td class="trunc" title="'+esc(fmtTime(x.ts))+'">'+fmtTime(x.ts)+'</td><td class="trunc mono" title="'+esc(x.device_id)+'">'+esc(x.device_id)+'</td><td class="trunc" title="'+esc(x.username||'')+'">'+(x.username?esc(x.username):'<span class=muted>'+t('dev.unbound')+'</span>')+'</td><td>'+(x.event==='online'?'<span class="pill on">'+t('dev.online')+'</span>':'<span class="pill off">'+t('dev.offline')+'</span>')+'</td></tr>').join('')+TABLE_CLOSE;
  }
  $('pres-pager').innerHTML=pagerHtml(PRES_PAGE,j.total,50,'loadPresence');
}
$('pres-search').onclick=()=>loadPresence(1);
$('pres-refresh').onclick=()=>loadPresence(PRES_PAGE);
$('log-search').onclick=()=>loadOpLog(1);
$('log-refresh').onclick=()=>loadOpLog(LOG_PAGE);
$('log-clear').onclick=async()=>{
  if(!ME||!ME.is_admin){showToast(t('lock.admin_only'),'err');return;}
  if(!(await openConfirm(t('log.clear_confirm'),t('log.clear'),true)))return;
  const j=await api('/api/admin/op-log',{method:'DELETE'});
  if(j.ok)loadOpLog(1); else showToast(j.error||t('app.op_failed'),'err');
};
document.querySelectorAll('[data-srvlog]').forEach(b=>b.onclick=async()=>{
  const lines=$('srvlog-lines').value;
  const view=$('srvlog-view');
  view.textContent=t('app.loading');
  try{
    const j=await api('/api/admin/server-log?name='+b.dataset.srvlog+'&lines='+lines);
    view.textContent=j.ok?(j.content||t('log.empty')):(j.error||t('app.failed'));
  }catch(e){ if(e.message!=='unauth')view.textContent=t('app.network_err'); }
});
async function loadLocks(){
  if(!ME||!ME.is_admin){$('locks-card').style.display='none';return;}
  let j; try{ j=await api('/api/admin/locks'); }catch(e){ if(e.message!=='unauth')loadFail($('locks-list'),'loadLocks'); return; }
  if(!j.ok){ loadFail($('locks-list'),'loadLocks',j.error); return; }
  const rows=[];
  (j.ips||[]).forEach(x=>rows.push({kind:'ip',key:x.key,until:x.locked_until,level:x.level}));
  (j.accounts||[]).forEach(x=>rows.push({kind:'account',key:x.key,until:x.locked_until,level:x.level}));
  if(!rows.length){ $('locks-list').innerHTML='<p class="muted">'+t('lock.empty')+'</p>'; return; }
  window.__LOCKS=rows;
  $('locks-list').innerHTML=tableOpen(t('lock.title'),[t('lock.kind'),t('lock.key'),t('lock.until'),t('lock.level'),t('usr.actions')],680,'','<colgroup><col style="width:12%"><col style="width:30%"><col style="width:24%"><col style="width:10%"><col style="width:24%"></colgroup>')+
  rows.map((x,i)=>'<tr><td>'+(x.kind==='ip'?t('lock.kind_ip'):t('lock.kind_account'))+'</td><td class="trunc mono" title="'+esc(x.key)+'">'+esc(x.key)+'</td><td class="trunc" title="'+esc(fmtTime(x.until))+'">'+fmtTime(x.until)+'</td><td>'+x.level+'</td><td><button class="linkbtn" onclick="unlockLock('+i+')">'+t('lock.unlock')+'</button></td></tr>').join('')+TABLE_CLOSE;
}
async function unlockLock(i){
  if(!ME||!ME.is_admin){showToast(t('lock.admin_only'),'err');return;}
  const x=window.__LOCKS[i]; if(!x)return;
  const j=await api('/api/admin/locks/unlock',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({kind:x.kind,key:x.key})});
  if(j.ok)loadLocks(); else showToast(j.error||t('app.op_failed'),'err');
}

async function loadOverview(){
  if(!ME.is_admin)return;
  let j; try{ j=await api('/api/admin/overview'); }catch(e){ if(e.message!=='unauth')$('ov-err').textContent=t('ov.load_fail'); return; }
  if(!j.ok){ $('ov-err').textContent=t('ov.load_fail2')+(j.error||t('app.unknown_err')); return; }
  $('ov-err').textContent='';
  $('stat-users').textContent=j.users; $('stat-peers').textContent=j.peers; $('stat-relays').textContent=j.relays; $('stat-relays-online').textContent=t('ov.relays_online').replace('{n}',j.relays_online); if(DEV_CACHE)renderDevStat(); else $('stat-devices').textContent=j.devices;
  renderOvStats(j.stats||[],j.stats_daily||[]);
  loadLinkCheck();
}
function fmtDurLong(sec){
  sec=Math.max(0,Math.round(sec||0));
  if(sec>=86400)return Math.floor(sec/86400)+'d '+Math.floor(sec%86400/3600)+'h';
  return fmtDur(sec);
}
let OV_STATS_SEL=[0,0,0,0]; // per-chart selected range in days; 0 = not switched yet
let OV_TIP_UNPIN=[]; // unpin callbacks for the current render's tooltips
document.addEventListener('pointerdown',e=>OV_TIP_UNPIN.forEach(f=>f(e)));
function renderOvStats(stats,daily){
  const byDays={}; stats.forEach(s=>byDays[s.days]=s);
  const pct=v=>v==null?'-':(v*100).toFixed(1)+'%';
  const metrics=[
    {label:t('ov.st_conns'),color:'var(--accent)',get:s=>s.conns,fmt:v=>String(v)},
    {label:t('ov.st_dur'),color:'var(--stat-orange)',get:s=>s.dur_sec,fmt:fmtDurLong},
    {label:t('ov.st_files'),color:'var(--stat-green)',get:s=>s.files,fmt:v=>String(v)},
    {label:t('ov.st_online'),color:'var(--stat-blue)',get:s=>s.online_rate,fmt:pct,scale:1,tip:t('ov.st_online_tip')},
  ];
  const md=ts=>{const d=new Date(ts*1000);return (d.getMonth()+1)+'/'+d.getDate();};
  const rangeLabel=days=>days===1?t('ov.st_today'):t('ov.st_'+days+'d');
  const chart=(m,mi,days)=>{
    const rows=daily.slice(-days);
    const vals=rows.map(d=>m.get(d));
    const max=m.scale||Math.max(0,...vals.map(v=>v||0));
    const slot=300/Math.max(1,rows.length);
    const bw=Math.min(28,Math.max(4,slot*0.6));
    const n=rows.length;
    const bars=rows.map((d,i)=>{
      const v=vals[i],h=max>0&&v?Math.max(2,Math.round(v/max*56)):0;
      const today=i===n-1;
      return '<rect class="ov-band" x="'+(i*slot)+'" y="0" width="'+slot+'" height="64"/>'+
        (h?'<rect class="ov-bar" style="animation-delay:'+(i*8)+'ms" x="'+(i*slot+(slot-bw)/2)+'" y="'+(64-h)+'" width="'+bw+'" height="'+h+'" rx="1.5" fill="'+m.color+'" opacity="'+(today?1:.55)+'" pointer-events="none"/>':'')+
        '<rect class="ov-hit" tabindex="'+(i===n-1?0:-1)+'" role="img" aria-label="'+esc(md(d.date)+' '+m.label+' '+m.fmt(v))+'" data-i="'+i+'" x="'+(i*slot)+'" y="0" width="'+slot+'" height="72" fill="transparent"/>';
    }).join('');
    // No standing value labels: hovering / tapping / focusing a
    // column shows the highlight band + tooltip card instead.
    return '<div class="ov-chart-wrap"><svg class="ov-chart-svg" viewBox="0 0 300 72" preserveAspectRatio="none" role="img" aria-label="'+esc(m.label)+'">'+bars+
      '<line x1="0" y1="64.5" x2="300" y2="64.5" stroke="var(--border-2)"/></svg>'+
      '<div class="ov-chart-tip" role="tooltip"><div class="ov-tip-date"></div><div class="ov-tip-row"><span class="ov-tip-dot" style="background:'+m.color+'"></span><span class="ov-tip-name">'+esc(m.label)+'</span><span class="ov-tip-val"></span></div></div></div>';
  };
  $('ov-stats').innerHTML='<div class="ov-stats-grid">'+metrics.map((m,mi)=>{
    const sel=OV_STATS_SEL[mi];
    const days=sel||30;
    const rows=daily.slice(-days);
    const total=sel&&byDays[sel]?m.fmt(m.get(byDays[sel])):'';
    const head=sel?'<span><span class="ov-chart-today-label">'+esc(rangeLabel(sel))+'</span><span class="ov-chart-today">'+esc(total)+'</span></span>':'<span></span>';
    const axis=rows.length>1?'<span>'+esc(md(rows[0].date))+'</span><span>'+esc(md(rows[rows.length-1].date))+'</span>'
      :'<span></span><span>'+(rows.length?esc(md(rows[0].date)):'')+'</span>';
    const btns=[1,3,7,30].map(d=>'<button type="button" data-ovrange="'+mi+':'+d+'" aria-pressed="'+(sel===d)+'"'+(sel===d?' class="active"':'')+'>'+esc(rangeLabel(d))+'</button>').join('');
    return '<div'+(m.tip?' title="'+esc(m.tip)+'"':'')+'><div class="ov-chart-head"><h3>'+esc(m.label)+'</h3>'+head+'</div>'+chart(m,mi,days)+
      '<div class="ov-chart-axis">'+axis+'</div>'+
      '<div class="ov-range" role="group" aria-label="'+esc(m.label)+'">'+btns+'</div></div>';
  }).join('')+'</div>';
  document.querySelectorAll('[data-ovrange]').forEach(b=>b.onclick=()=>{
    const parts=b.dataset.ovrange.split(':');
    OV_STATS_SEL[Number(parts[0])]=Number(parts[1]);
    renderOvStats(stats,daily);
  });
  // Column tooltip: hover (mouse/pen), tap (touch, pinned until
  // tapped elsewhere), keyboard focus with arrow-key roving.
  OV_TIP_UNPIN=[];
  const tipDate=ts=>new Date(ts*1000).toLocaleDateString(curLang()==='en'?'en-US':'zh-CN',{month:'long',day:'numeric'});
  document.querySelectorAll('#ov-stats .ov-chart-wrap').forEach((wrap,mi)=>{
    const m=metrics[mi],days=OV_STATS_SEL[mi]||30,rows=daily.slice(-days);
    const tip=wrap.querySelector('.ov-chart-tip'),bands=wrap.querySelectorAll('.ov-band'),hits=wrap.querySelectorAll('.ov-hit');
    let pinned=-1,lastPointer='mouse';
    const hide=()=>{tip.classList.remove('show');bands.forEach(b=>b.classList.remove('on'));};
    const show=i=>{
      const d=rows[i]; if(!d)return;
      tip.querySelector('.ov-tip-date').textContent=tipDate(d.date);
      tip.querySelector('.ov-tip-val').textContent=m.fmt(m.get(d));
      bands.forEach((b,bi)=>b.classList.toggle('on',bi===i));
      tip.classList.add('show');
      const W=wrap.clientWidth,tw=tip.offsetWidth,n=rows.length;
      const slotL=i/n*W,slotR=(i+1)/n*W;
      let left=slotR+8;                       // right of the column
      if(left+tw>W)left=slotL-tw-8;           // flip to the left side
      tip.style.left=Math.max(0,Math.min(left,W-tw))+'px';
    };
    hits.forEach((hit,i)=>{
      hit.addEventListener('pointerenter',e=>{if(e.pointerType!=='touch'&&pinned<0)show(i);});
      hit.addEventListener('pointerdown',e=>{lastPointer=e.pointerType;});
      hit.addEventListener('click',()=>{
        if(lastPointer!=='touch')return;
        if(pinned===i){pinned=-1;hide();}else{pinned=i;show(i);}
      });
      hit.addEventListener('focus',()=>show(i));
      hit.addEventListener('blur',()=>{if(pinned<0)hide();});
      hit.addEventListener('keydown',e=>{
        const j=e.key==='ArrowRight'?i+1:e.key==='ArrowLeft'?i-1:-1;
        if(j>=0&&j<hits.length){e.preventDefault();hits.forEach((h,hi)=>h.setAttribute('tabindex',hi===j?0:-1));hits[j].focus();}
        if(e.key==='Escape'){pinned=-1;hide();hit.blur();}
      });
    });
    wrap.addEventListener('pointerleave',e=>{if(e.pointerType!=='touch'&&pinned<0)hide();});
    OV_TIP_UNPIN.push(e=>{if(pinned>=0&&!wrap.contains(e.target)){pinned=-1;hide();}});
  });
}
async function loadLinkCheck(){
  let j; try{ j=await api('/api/admin/link-check'); }catch(e){ return; }
  if(!j.ok)return;
  const row=(k,v)=>'<div class="link-row"><span class="link-k">'+esc(k)+'</span><span>'+v+'</span></div>';
  const pill=(cls,txt)=>'<span class="pill '+cls+'">'+esc(txt)+'</span>';
  const rows=[];
  rows.push(row(t('link.k_relays'),j.relays?pill(j.relays_online?'on':'off',t('link.online_n').replace('{o}',j.relays_online).replace('{t}',j.relays)):pill('warn',t('link.no_relay'))));
  if(j.hbbr_down)rows.push(row(t('link.k_warn'),pill('warn',t('link.hbbr_down').replace('{n}',j.hbbr_down))));
  rows.push(row(t('link.k_rotation'),j.rotation?pill('on',t('link.entries').replace('{n}',j.rotation)):pill('warn',t('link.rotation_empty'))));
  rows.push(row(t('link.k_devices'),pill(j.devices_online?'on':'off',t('link.online_n').replace('{o}',j.devices_online).replace('{t}',j.devices))));
  rows.push(row(t('link.k_relayed'),esc(t('link.devices_n').replace('{n}',j.relayed_devices))));
  if(j.devices>0&&j.relayed_devices*2>j.devices)rows.push(row(t('link.k_warn'),pill('warn',t('link.all_relayed'))));
  $('link-body').innerHTML=rows.join('');
}
async function loadDevices(){
  let j; try{ j=await api('/api/devices'); }catch(e){ if(e.message!=='unauth')loadFail($('dev-list'),'loadDevices'); return; }
  if(!j.ok){ loadFail($('dev-list'),'loadDevices',j.error); return; }
  DEV_CACHE=j; DEV_LAST_LOAD=Date.now();
  const st=$('dev-stale'); if(st)st.hidden=true;
  $('dev-updated').textContent=t('dev.updated')+fmtClock(new Date());
  renderDevices();
  renderDevStat();
  renderRelays(j.relays||[]);
  if(ME&&ME.is_admin)loadRelayLinks();
}
function goSection(s){if(location.hash==='#/'+s)routeFromHash();else location.hash='#/'+s;}
$('stat-card-users').onclick=()=>goSection('users');
$('stat-card-devices').onclick=()=>{DEV_FILTER='online';document.querySelectorAll('[data-devfilter]').forEach(x=>x.classList.toggle('active',x.dataset.devfilter==='online'));goSection('devices');};
$('stat-card-relays').onclick=()=>goSection('relays');
$('stat-card-peers').onclick=()=>goSection('logs');
document.querySelectorAll('.stat-card').forEach(c=>c.addEventListener('keydown',e=>{if(e.key==='Enter'||e.key===' '){e.preventDefault();c.click();}}));
let AUDIT_PAGE=1;
function fmtDur(sec){
  if(sec==null||isNaN(sec))return '-';
  sec=Math.max(0,Math.round(sec));
  const h=Math.floor(sec/3600),m=Math.floor(sec%3600/60),s=sec%60;
  if(h)return h+'h '+m+'m';
  if(m)return m+'m '+s+'s';
  return s+'s';
}
function whoCell(id,name,username){
  const main=esc(name||id||'-');
  const sub=[id,username].filter(Boolean).map(esc).join(' · ');
  return main+(sub&&sub!==main?'<br><span class="muted mono">'+sub+'</span>':'');
}
function auditFilterQS(page){
  const q=$('aud-q').value.trim(), days=$('aud-days').value;
  const from=$('aud-from').value, to=$('aud-to').value;
  let qs='q='+encodeURIComponent(q)+'&days='+encodeURIComponent(days)+'&page='+page+'&per_page=20';
  // Plain calendar dates, sent as-is: the server attaches its local
  // zone (see audit_date_span). Either end may be empty (open).
  if(from)qs+='&from='+encodeURIComponent(from);
  if(to)qs+='&to='+encodeURIComponent(to);
  return qs;
}
let AUDIT_TAB='conn', AUDITF_PAGE=1, AUDITA_PAGE=1;
function loadAuditCurrent(page){
  if(AUDIT_TAB==='file')loadAuditFiles(page==null?AUDITF_PAGE:page);
  else if(AUDIT_TAB==='alarm')loadAuditAlarms(page==null?AUDITA_PAGE:page);
  else loadAudit(page==null?AUDIT_PAGE:page);
}
function setAuditTab(tab){
  AUDIT_TAB=tab;
  document.querySelectorAll('[data-atab]').forEach(b=>b.classList.toggle('active',b.dataset.atab===tab));
  $('aud-list').style.display=tab==='conn'?'':'none';
  $('aud-pager').style.display=tab==='conn'?'':'none';
  $('aud-list-file').style.display=tab==='file'?'':'none';
  $('aud-pager-file').style.display=tab==='file'?'':'none';
  $('aud-list-alarm').style.display=tab==='alarm'?'':'none';
  $('aud-pager-alarm').style.display=tab==='alarm'?'':'none';
  loadAuditCurrent(1);
}
document.querySelectorAll('[data-atab]').forEach(b=>b.onclick=()=>setAuditTab(b.dataset.atab));
function auditPager(el,page,total,perPage,fn){
  const pages=Math.max(1,Math.ceil(total/perPage));
  el.innerHTML='<button class="ghost" data-pg="prev"'+(page<=1?' disabled':'')+'>'+t('aud.prev')+'</button><span class="muted">'+t('aud.page').replace('{p}',page).replace('{n}',pages).replace('{t}',total)+'</span><button class="ghost" data-pg="next"'+(page>=pages?' disabled':'')+'>'+t('aud.next')+'</button>';
  el.querySelector('[data-pg="prev"]').onclick=()=>fn(page-1);
  el.querySelector('[data-pg="next"]').onclick=()=>fn(page+1);
}
async function loadAuditFiles(page){
  AUDITF_PAGE=Math.max(1,page||1);
  let j; try{ j=await api('/api/audit/files?'+auditFilterQS(AUDITF_PAGE)); }catch(e){ if(e.message!=='unauth')loadFail($('aud-list-file'),'loadAuditFiles'); return; }
  if(!j.ok){ loadFail($('aud-list-file'),'loadAuditFiles',j.error); return; }
  if(!j.records.length){$('aud-list-file').innerHTML='<p class="muted">'+t('aud.empty')+'</p>';}
  else{$('aud-list-file').innerHTML=tableOpen(t('aud.tab_file'),[t('aud.col_time'),t('aud.col_controlled'),t('aud.col_controller'),t('audf.col_dir'),t('audf.col_path'),t('audf.col_files')],780,'','<colgroup><col style="width:16%"><col style="width:17%"><col style="width:17%"><col style="width:8%"><col style="width:20%"><col style="width:22%"></colgroup>')+
    j.records.map(r=>{
      const fnames=(r.files||[]).map(f=>esc(f[0]||'')+(f[1]?' ('+f[1]+')':'')).join(', ');
      return `<tr><td class="trunc" title="${esc(fmtTime(r.received_at))}">${fmtTime(r.received_at)}</td><td>${whoCell(r.device_id,r.hostname,r.username)}</td><td>${whoCell(r.peer_id,r.peer_name,r.peer_username)}</td><td>${r.typ===0?t('audf.send'):r.typ===1?t('audf.recv'):r.typ}</td><td class="trunc" title="${esc(r.path||'-')}">${esc(r.path||'-')}</td><td class="trunc" title="${esc(fnames)}"><span class="muted">${r.num}</span>${fnames?' · '+fnames:''}</td></tr>`;
    }).join('')+TABLE_CLOSE;}
  auditPager($('aud-pager-file'),AUDITF_PAGE,j.total,j.per_page,loadAuditFiles);
}
function alarmTypeName(typ){const k='auda.t'+typ;const s=t(k);return s===k?t('auda.other')+' ('+typ+')':s;}
async function loadAuditAlarms(page){
  AUDITA_PAGE=Math.max(1,page||1);
  let j; try{ j=await api('/api/audit/alarms?'+auditFilterQS(AUDITA_PAGE)); }catch(e){ if(e.message!=='unauth')loadFail($('aud-list-alarm'),'loadAuditAlarms'); return; }
  if(!j.ok){ loadFail($('aud-list-alarm'),'loadAuditAlarms',j.error); return; }
  if(!j.records.length){$('aud-list-alarm').innerHTML='<p class="muted">'+t('aud.empty')+'</p>';}
  else{$('aud-list-alarm').innerHTML=tableOpen(t('aud.tab_alarm'),[t('aud.col_time'),t('aud.col_controlled'),t('auda.col_type'),t('auda.col_source'),t('auda.col_detail')],780,'','<colgroup><col style="width:16%"><col style="width:18%"><col style="width:18%"><col style="width:20%"><col style="width:28%"></colgroup>')+
    j.records.map(r=>{
      const info=r.info||{};
      const detail=info.message||info.conn_type||'';
      const raw=JSON.stringify(info);
      return `<tr><td class="trunc" title="${esc(fmtTime(r.received_at))}">${fmtTime(r.received_at)}</td><td>${whoCell(r.device_id,r.hostname,r.username)}</td><td>${esc(alarmTypeName(r.typ))}</td><td>${whoCell(r.peer_id,r.peer_name,r.peer_username)}${r.ip?'<br><span class="muted mono">'+esc(r.ip)+'</span>':''}</td><td class="trunc" title="${esc(raw)}">${detail?esc(detail):'<span class="muted">'+esc(raw)+'</span>'}</td></tr>`;
    }).join('')+TABLE_CLOSE;}
  auditPager($('aud-pager-alarm'),AUDITA_PAGE,j.total,j.per_page,loadAuditAlarms);
}
async function exportAudit(){
  const q=$('aud-q').value.trim(), days=$('aud-days').value;
  const from=$('aud-from').value, to=$('aud-to').value;
  let url='/api/audit/export?type='+AUDIT_TAB+'&q='+encodeURIComponent(q)+'&days='+encodeURIComponent(days);
  if(from)url+='&from='+encodeURIComponent(from);
  if(to)url+='&to='+encodeURIComponent(to);
  let r; try{ r=await fetch(url); }catch(e){ showToast(t('app.network_err'),'err'); return; }
  if(!r.ok){ let msg=t('app.op_failed'); try{ const j=await r.json(); if(j.error)msg=j.error; }catch(e){} showToast(msg,'err'); return; }
  const blob=await r.blob();
  const cd=r.headers.get('Content-Disposition')||'';
  const m=cd.match(/filename="([^"]+)"/);
  const a=document.createElement('a');
  a.href=URL.createObjectURL(blob);
  a.download=m?m[1]:'audit-'+AUDIT_TAB+'.csv';
  document.body.appendChild(a); a.click(); a.remove();
  setTimeout(()=>URL.revokeObjectURL(a.href),4000);
}
$('aud-export').onclick=exportAudit;
async function disconnectSession(deviceId,connId){
  if(!(await openConfirm(t('aud.disconnect_confirm'),t('aud.disconnect'),true)))return;
  const j=await api('/api/audit/disconnect',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({device_id:deviceId,conn_id:connId})});
  if(j.ok){ showToast(t('aud.disconnect_sent'),'ok'); loadAudit(AUDIT_PAGE); } else showToast(j.error||t('app.op_failed'),'err');
}
async function loadAudit(page){
  AUDIT_PAGE=Math.max(1,page||1);
  let url='/api/audit/sessions?'+auditFilterQS(AUDIT_PAGE);
  let j; try{ j=await api(url); }catch(e){ if(e.message!=='unauth')loadFail($('aud-list'),'loadAudit'); return; }
  if(!j.ok){ loadFail($('aud-list'),'loadAudit',j.error); return; }
  if(!j.sessions.length){$('aud-list').innerHTML='<p class="muted">'+t('aud.empty')+'</p>';}
  else{$('aud-list').innerHTML=tableOpen(t('aud.title'),[t('aud.col_started'),t('aud.col_controller'),t('aud.col_controlled'),t('aud.col_ip'),t('aud.col_relay'),t('aud.col_relay_server'),t('aud.col_duration'),t('aud.col_status')],860,'','<colgroup><col style="width:16%"><col style="width:16%"><col style="width:16%"><col style="width:11%"><col style="width:8%"><col style="width:15%"><col style="width:8%"><col style="width:10%"></colgroup>')+
    j.sessions.map(s=>{
      const open=s.ended_at==null;
      const dur=open?fmtDur(Date.now()/1000-s.started_at):fmtDur(s.duration_sec);
      const relay=s.relayed===true?t('aud.relayed'):s.relayed===false?t('aud.direct'):t('aud.unknown');
      const closedMark=s.closed_by==='stale'?' <span class="muted">'+t('aud.closed_stale')+'</span>':s.closed_by==='offline'?' <span class="muted">'+t('aud.closed_offline')+'</span>':'';
      const statusCell=open?'<span class="pill on">'+t('aud.open')+'</span> <button class="linkbtn danger" data-disc-did="'+esc(s.device_id)+'" data-disc-cid="'+s.conn_id+'">'+t('aud.disconnect')+'</button>':'<span class="pill off">'+t('aud.closed')+'</span>'+closedMark;
      return `<tr><td class="trunc" title="${esc(fmtTime(s.started_at))}">${fmtTime(s.started_at)}</td><td>${whoCell(s.controller_id,s.controller_name,s.controller_username)}</td><td>${whoCell(s.device_id,s.controlled_hostname,s.controlled_username)}</td><td class="trunc mono" title="${esc(s.controller_ip||'-')}">${esc(s.controller_ip||'-')}</td><td>${relay}</td><td class="trunc" title="${esc(s.relay_server||'-')}">${esc(s.relay_server||'-')}</td><td class="nowrap">${dur}</td><td>${statusCell}</td></tr>`;
    }).join('')+TABLE_CLOSE;}
  $('aud-pager').innerHTML=pagerHtml(AUDIT_PAGE,j.total,j.per_page,'loadAudit');
  document.querySelectorAll('#aud-list [data-disc-did]').forEach(b=>{b.onclick=()=>disconnectSession(b.dataset.discDid,+b.dataset.discCid);});
}
$('aud-search').onclick=()=>loadAuditCurrent(1);
$('aud-days').onchange=()=>loadAuditCurrent(1);
// A set date overrides the relative days window, so the days
// selector is disabled while either date is set; clearing both
// dates restores it (and the next search uses days again).
function syncAuditRange(){
  $('aud-days').disabled=!!($('aud-from').value||$('aud-to').value);
}
$('aud-from').addEventListener('input',syncAuditRange);
$('aud-from').addEventListener('change',syncAuditRange);
$('aud-to').addEventListener('input',syncAuditRange);
$('aud-to').addEventListener('change',syncAuditRange);
syncAuditRange();
$('aud-refresh').onclick=()=>loadAuditCurrent();
$('aud-q').addEventListener('keydown',e=>{if(e.key==='Enter')loadAuditCurrent(1);});
let RELAYS=[];
function renderRelays(relays){
  if(!ME||!ME.is_admin)return;
  RELAYS=relays;
  const el=$('relay-list'); if(!el)return;
  if(!relays.length){el.innerHTML='<p class="muted">'+t('relay.empty')+'</p>';return;}
  el.innerHTML=tableOpen(t('relay.title'),[t('relay.node'),t('relay.status'),t('relay.address'),t('relay.port'),t('relay.sessions'),t('relay.throughput'),t('relay.last_hb')],760,'','<colgroup><col style="width:17%"><col style="width:10%"><col style="width:22%"><col style="width:9%"><col style="width:10%"><col style="width:13%"><col style="width:19%"></colgroup>')+
    relays.map(r=>`<tr><td><a href="javascript:void(0)" onclick="showRelay(${r.id})">${esc(r.name)}</a><span class="badge">${t('relay.badge')}</span></td><td>${r.online?'<span class="pill on">'+t('relay.online')+'</span>':'<span class="pill off">'+t('relay.offline')+'</span>'}</td><td class="trunc mono" title="${esc(r.address||r.public_ip||r.last_ip||'-')}">${esc(r.address||r.public_ip||r.last_ip||'-')}</td><td class="mono">${r.listen_port||'-'}</td><td>${r.sessions}</td><td>${r.total_kbps} kb/s</td><td class="trunc" title="${r.last_heartbeat?esc(fmtTime(r.last_heartbeat)):t('relay.never')}">${r.last_heartbeat?fmtTime(r.last_heartbeat):t('relay.never')}</td></tr>`).join('')+TABLE_CLOSE;
}
async function loadRelayLinks(){
  let j; try{ j=await api('/api/admin/relays/reg-tokens'); }catch(e){ if(e.message!=='unauth')$('relay-links').innerHTML='<p class="err">'+t('relay.load_fail')+'</p>'; return; }
  if(!j.ok){ $('relay-links').innerHTML='<p class="err">'+esc(j.error||t('relay.load_fail'))+'</p>'; return; }
  const open=j.tokens.filter(x=>!x.used_at);
  if(!open.length){$('relay-links').innerHTML='<p class="muted">'+t('relay.links_empty')+'</p>';return;}
  $('relay-links').innerHTML=tableOpen(t('relay.links_title'),[t('relay.label'),t('relay.links_created'),t('relay.links_expires'),t('usr.actions')],560,'','<colgroup><col style="width:30%"><col style="width:25%"><col style="width:25%"><col style="width:20%"></colgroup>')+
    open.map(x=>`<tr><td class="trunc" title="${esc(x.label||x.token_id.slice(0,8))}">${esc(x.label||x.token_id.slice(0,8))}</td><td class="trunc" title="${esc(fmtTime(x.created_at))}">${fmtTime(x.created_at)}</td><td class="trunc" title="${esc(fmtTime(x.expires_at))}">${fmtTime(x.expires_at)}</td><td><button class="linkbtn danger" onclick="relayRevokeLink('${esc(x.token_id)}')">${t('relay.links_revoke')}</button></td></tr>`).join('')+TABLE_CLOSE;
}
async function relayRevokeLink(tokenId){
  if(!(await openConfirm(t('relay.links_revoke_confirm'),t('relay.links_revoke'),true)))return;
  const j=await api('/api/admin/relays/reg-tokens/'+encodeURIComponent(tokenId),{method:'DELETE'});
  if(j.ok)loadRelayLinks(); else showToast(j.error||t('app.op_failed'),'err');
}
$('relay-gen').onclick=async()=>{
  const btn=$('relay-gen'); if(btn.disabled)return; btn.disabled=true;
  try{
    const hours=parseInt($('relay-hours').value,10)||24;
    const j=await api('/api/admin/relays/reg-token',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({label:$('relay-label').value,expires_hours:Math.max(1,Math.min(168,hours))})});
    if(j.ok){
      $('relay-err').textContent='';
      const cmd='relay-agent register --link '+j.link;
      $('relay-new').innerHTML='<p class="ok">'+t('relay.link_once')+'</p><div class="dl" style="margin-top:6px"><input readonly value="'+esc(j.link)+'"><button class="ghost" onclick="copyText(this.closest(\'.dl\').querySelector(\'input\').value,this)">'+t('app.copy')+'</button></div><p class="muted">'+t('relay.link_expires')+fmtTime(j.expires_at)+'</p><p class="muted">'+t('relay.cmd_label')+'</p><div class="dl"><input readonly value="'+esc(cmd)+'"><button class="ghost" onclick="copyText(this.closest(\'.dl\').querySelector(\'input\').value,this)">'+t('app.copy')+'</button></div><p><button class="ghost" id="relay-ai-copy">'+t('relay.ai_prompt')+'</button></p>';
      $('relay-ai-copy').onclick=e=>copyText(t('relay.ai_text').replace('{cmd}',cmd),e.target);
      loadRelayLinks();
    }else{$('relay-err').textContent=j.error||t('relay.gen_fail');}
  }catch(e){ if(e.message!=='unauth')$('relay-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
let RELAY_DETAIL_ID=null;
let RELAY_DETAIL_NAME='';
async function showRelay(id){
  let j; try{ j=await api('/api/admin/relays/'+id); }catch(e){ if(e.message!=='unauth')showToast(t('relay.load_fail'),'err'); return; }
  if(!j.ok){ showToast(j.error||t('relay.load_fail'),'err'); if(location.hash==='#/relays/relay-'+id)location.hash='#/relays'; return; }
  const active=document.querySelector('nav button.active');
  if(!active||active.dataset.s!=='relays')return;
  RELAY_DETAIL_ID=id;
  const h='#/relays/relay-'+id;
  if(location.hash!==h)location.hash=h;
  RELAY_DETAIL_NAME=j.node.name||'';
  const n=j.node, cfg=n.config||{};
  const lim=v=>(v==null?'':v);
  $('relay-detail').innerHTML='<p><button class="ghost" onclick="backRelay()">'+t('relay.detail_back')+'</button></p>'+
    '<h2>'+esc(n.name)+'<span class="badge">'+t('relay.badge')+'</span></h2>'+
    '<div class="kv-grid">'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.status')+'</span><span class="kv-v">'+(n.online?'<span class="pill on">'+t('relay.online')+'</span>':'<span class="pill off">'+t('relay.offline')+'</span>')+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.address')+'</span><span class="kv-v mono">'+esc(n.address||n.public_ip||n.last_ip||t('relay.unknown_time'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.rotation')+'</span><span class="kv-v">'+(n.in_rotation?'<span class="pill on">'+t('relay.rotation_in')+'</span>':'<span class="pill off">'+t('relay.rotation_out')+'</span>')+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.port')+'</span><span class="kv-v mono">'+(n.listen_port||'-')+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.last_ip')+'</span><span class="kv-v mono">'+esc(n.last_ip||t('relay.unknown_time'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.agent_ver')+'</span><span class="kv-v mono">'+esc(n.agent_version||t('relay.unknown_time'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.hbbr_ver')+'</span><span class="kv-v mono">'+esc(n.hbbr_version||t('relay.unknown_time'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.hbbr_running')+'</span><span class="kv-v">'+(n.hbbr_running?'<span class="pill on">'+t('relay.hbbr_running')+'</span>':'<span class="pill off">'+t('relay.hbbr_down')+'</span>')+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.started_at')+'</span><span class="kv-v">'+(n.hbbr_started_at?fmtTime(n.hbbr_started_at):t('relay.unknown_time'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.last_hb')+'</span><span class="kv-v">'+(n.last_heartbeat?fmtTime(n.last_heartbeat):t('relay.never'))+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.sessions')+'</span><span class="kv-v">'+n.sessions+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.throughput')+'</span><span class="kv-v mono">'+n.total_kbps+' kb/s</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.key_done')+'</span><span class="kv-v">'+(n.key_delivered?'<span class="pill on">'+t('relay.key_done')+'</span>':'<span class="pill warn">'+t('relay.key_pending')+'</span>')+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.cfg_ver')+'</span><span class="kv-v mono">'+n.applied_version+' / '+n.config_version+'</span></div>'+
    '<div class="kv-item"><span class="kv-k">'+t('relay.pending_cmd')+'</span><span class="kv-v">'+esc(n.pending_command||'-')+'</span></div></div>'+
    '<h2 style="margin-top:20px">'+t('relay.cfg_title')+'</h2>'+
    '<p class="muted">'+t('relay.port_change_note')+'</p><div class="err" id="relay-cfg-err"></div><div class="ok" id="relay-cfg-ok"></div>'+
    '<label>'+t('relay.port')+'</label><input id="rcfg-port" type="number" value="'+(cfg.port||21117)+'">'+
    '<label>'+t('relay.limit_speed')+'</label><input id="rcfg-ls" type="number" style="width:min(320px,100%)" step="any" min="0" value="'+lim(cfg.limit_speed)+'" placeholder="'+t('relay.default_hint')+'">'+
    '<label>'+t('relay.limit_total')+'</label><input id="rcfg-tb" type="number" style="width:min(320px,100%)" step="any" min="0" value="'+lim(cfg.total_bandwidth)+'" placeholder="'+t('relay.default_hint')+'">'+
    '<label>'+t('relay.limit_single')+'</label><input id="rcfg-sb" type="number" style="width:min(320px,100%)" step="any" min="0" value="'+lim(cfg.single_bandwidth)+'" placeholder="'+t('relay.default_hint')+'">'+
    '<p><button id="rcfg-push" onclick="relayPushCfg('+n.id+')">'+t('relay.push')+'</button> '+
    '<button class="ghost" aria-pressed="'+(n.in_rotation?'true':'false')+'" onclick="relayToggleRotation('+n.id+','+(n.in_rotation?'true':'false')+')">'+t(n.in_rotation?'relay.rotation_remove':'relay.rotation_add')+'</button> '+
    '<button class="ghost" onclick="relayRestart('+n.id+')">'+t('relay.restart')+'</button> '+
    '<button class="linkbtn danger" onclick="relayDelete('+n.id+')">'+t('relay.delete')+'</button></p>';
  $('relay-detail-card').style.display='';
  $('relay-detail-card').scrollIntoView({behavior:'smooth'});
}
function closeRelayDetail(){ RELAY_DETAIL_ID=null; RELAY_DETAIL_NAME=''; $('relay-detail-card').style.display='none'; }
function backRelay(){ closeRelayDetail(); if(location.hash!== '#/relays')location.hash='#/relays'; }
async function relayPushCfg(id){
  const btn=$('rcfg-push'); if(btn.disabled)return; btn.disabled=true;
  const num=v=>{const s=String(v).trim(); if(!s)return null; const n=parseFloat(s); return isNaN(n)?null:n;};
  try{
    const j=await api('/api/admin/relays/'+id+'/config',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({port:parseInt($('rcfg-port').value,10),limit_speed:num($('rcfg-ls').value),total_bandwidth:num($('rcfg-tb').value),single_bandwidth:num($('rcfg-sb').value)})});
    if(j.ok){$('relay-cfg-err').textContent='';$('relay-cfg-ok').textContent=t('relay.push_ok');showRelay(id);}else{$('relay-cfg-ok').textContent='';$('relay-cfg-err').textContent=j.error||t('relay.push_fail');}
  }catch(e){ if(e.message!=='unauth')$('relay-cfg-err').textContent=t('app.network_err'); }
  btn.disabled=false;
}
async function relayRestart(id){
  if(!(await openConfirm(t('relay.restart_confirm'),t('relay.restart'),true)))return;
  const j=await api('/api/admin/relays/'+id+'/restart',{method:'POST'});
  if(j.ok){showToast(t('relay.restart_ok'),'ok');showRelay(id);}else showToast(j.error||t('app.op_failed'),'err');
}
async function relayToggleRotation(id,inRotation){
  const j=await api('/api/admin/relays/'+id+'/rotation',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({in_rotation:!inRotation})});
  if(j.ok){if(!j.live_updated)showToast(t('relay.rotation_restart_hint'));showRelay(id);}else showToast(j.error||t('app.op_failed'),'err');
}
async function relayDelete(id){
  if(!(await openConfirm(t('relay.delete_confirm').replace('{n}',RELAY_DETAIL_NAME),t('relay.delete'),true)))return;
  const j=await api('/api/admin/relays/'+id,{method:'DELETE'});
  if(j.ok){if(j.rotation_warning)showToast(j.rotation_warning);backRelay();loadDevices();}else showToast(j.error||t('app.op_failed'),'err');
}
let USERS=[];
async function loadUsers(){
  let j; try{ j=await api('/api/admin/users'); }catch(e){ if(e.message!=='unauth')loadFail($('user-list'),'loadUsers'); return; }
  if(!j.ok){ loadFail($('user-list'),'loadUsers',j.error); return; }
  USERS=j.users;
  $('user-list').innerHTML=totalLine(j.users.length)+tableOpen(t('usr.title'),[t('usr.username'),t('usr.email'),t('usr.role'),t('usr.source'),t('usr.status'),t('usr.created'),t('usr.actions')],980,'','<colgroup><col style="width:16%"><col style="width:20%"><col style="width:8%"><col style="width:8%"><col style="width:8%"><col style="width:16%"><col style="width:24%"></colgroup>')+
    j.users.map((u,i)=>`<tr><td class="trunc" title="${esc(u.username)}">${avatarHtml(u.avatar,26)} ${esc(u.username)}</td><td class="trunc" title="${esc(u.email||'')}">${u.email?esc(u.email)+' <span class="badge">'+t(u.email_verified?'profile.email_verified':'profile.email_unverified')+'</span>':'-'}</td><td><span class="badge">${u.is_admin?t('usr.admin'):t('usr.regular')}</span></td><td><span class="badge">${t('usr.src_'+(u.source||'local'))}</span></td><td>${u.disabled?'<span class="pill off">'+t('usr.disabled')+'</span>':'<span class="pill on">'+t('usr.active')+'</span>'}</td><td class="trunc" title="${esc(fmtTime(u.created_at))}">${fmtTime(u.created_at)}</td>
    <td><button class="linkbtn" onclick="uact(USERS[${i}].username,'${u.disabled?'enable':'disable'}')">${u.disabled?t('usr.enable'):t('usr.disable')}</button>
    <button class="linkbtn" onclick="uact(USERS[${i}].username,'${u.is_admin?'unadmin':'admin'}')">${u.is_admin?t('usr.unadmin'):t('usr.make_admin')}</button>
    <button class="linkbtn" onclick="upwd(USERS[${i}].username)">${t('usr.reset_pwd')}</button>
    ${u.mfa_enabled?`<button class="linkbtn" onclick="uact(USERS[${i}].username,'mfa_reset')">${t('mfa.reset')}</button>`:''}
    <button class="linkbtn danger" onclick="uact(USERS[${i}].username,'delete')">${t('app.delete')}</button></td></tr>`).join('')+TABLE_CLOSE;
}
async function uact(name,act){
  if(act==='delete'&&!(await openConfirm(t('usr.delete_confirm').replace('{n}',name),t('app.delete'),true)))return;
  if(act==='mfa_reset'&&!(await openConfirm(t('mfa.reset_confirm').replace('{n}',name),t('mfa.reset'),true)))return;
  if(act==='disable'&&!(await openConfirm(t('usr.disable_confirm').replace('{n}',name),t('usr.disable'),true)))return;
  if(act==='admin'&&!(await openConfirm(t('usr.admin_confirm').replace('{n}',name),t('usr.make_admin'),true)))return;
  if(act==='unadmin'&&!(await openConfirm(t('usr.unadmin_confirm').replace('{n}',name),t('usr.unadmin'),true)))return;
  const j=await api('/api/admin/users/'+encodeURIComponent(name)+'/'+act,{method:'POST'}); if(j.ok)loadUsers(); else showToast(j.error||t('app.op_failed'),'err');
}
async function upwd(name){
  const pw=await openPwdDialog(name); if(!pw)return;
  const j=await api('/api/admin/users/'+encodeURIComponent(name)+'/password',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({password:pw})});
  if(j.ok)showToast(t('usr.pwd_reset'),'ok'); else showToast(j.error||t('app.failed'),'err');
}
$('usr-new-toggle').onclick=()=>{
  const f=$('usr-new-form');
  const show=f.style.display==='none';
  f.style.display=show?'':'none';
  if(show)$('usr-new-name').focus();
};
$('usr-new-cancel').onclick=()=>{
  $('usr-new-name').value='';$('usr-new-pass').value='';
  $('usr-new-err').textContent='';$('usr-new-ok').textContent='';
  $('usr-new-form').style.display='none';
};
$('usr-new-btn').onclick=async()=>{
  const btn=$('usr-new-btn'); if(btn.disabled)return; btn.disabled=true;
  $('usr-new-err').textContent='';$('usr-new-ok').textContent='';
  try{
    const j=await api('/api/admin/users',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:$('usr-new-name').value,password:$('usr-new-pass').value})});
    if(j.ok){$('usr-new-name').value='';$('usr-new-pass').value='';$('usr-new-ok').textContent=t('usr.created_ok');loadUsers();}else{$('usr-new-err').textContent=j.error||t('app.failed');}
  }catch(e){ if(e.message!=='unauth')$('usr-new-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
let TOKENS=[];
async function loadTokens(){
  let j; try{ j=await api('/api/tokens'); }catch(e){ if(e.message!=='unauth')loadFail($('tok-list'),'loadTokens'); return; }
  if(!j.ok){ loadFail($('tok-list'),'loadTokens',j.error); return; }
  TOKENS=j.tokens;
  $('tok-list').innerHTML=j.tokens.length?totalLine(j.tokens.length)+tableOpen(t('tok.title'),[t('tok.remark'),t('tok.created'),t('tok.last_used'),t('tok.calls_30d'),t('usr.actions')],640,'','<colgroup><col style="width:24%"><col style="width:22%"><col style="width:22%"><col style="width:14%"><col style="width:18%"></colgroup>')+
    j.tokens.map((t,i)=>`<tr><td class="trunc" title="${esc(t.name)}">${esc(t.name)}</td><td class="trunc" title="${esc(fmtTime(t.created_at))}">${fmtTime(t.created_at)}</td><td class="trunc" title="${t.last_used_at?esc(fmtTime(t.last_used_at)):'-'}">${t.last_used_at?fmtTime(t.last_used_at):'-'}</td><td class="mono">${t.calls_30d||0}</td><td class="nowrap"><button class="linkbtn" onclick="tcalls(${i},1)">${window.t('tok.calls')}</button> <button class="linkbtn danger" onclick="tdel(${i})">${window.t('tok.revoke')}</button></td></tr>`).join('')+TABLE_CLOSE:'<p class="muted">'+t('tok.empty')+'</p>';
  if(ME&&ME.is_admin)loadTokAll(TOK_ALL_PAGE);
}
function fmtDurMs(ms){return ms>=1000?(ms/1000).toFixed(1)+' s':ms+' ms';}
function callStatusPill(s){return '<span class="pill '+(s<400?'on':'err')+' mono">'+s+'</span>';}
function callRows(items,admin){
  return items.map(c=>`<tr><td class="trunc" title="${esc(fmtTime(c.ts))}">${fmtTime(c.ts)}</td>${admin?`<td class="trunc" title="${esc(c.username)}">${esc(c.username)}</td><td class="trunc" title="${esc(c.token_name)}">${esc(c.token_name)}</td>`:''}<td class="mono">${esc(c.method)}</td><td class="trunc mono" title="${esc(c.path)}">${esc(c.path)}</td><td>${callStatusPill(c.status)}</td><td class="mono">${esc(c.ip||'-')}</td><td class="mono">${fmtDurMs(c.duration_ms)}</td></tr>`).join('');
}
let TOK_CALL_ID=0;
async function tcalls(i,page){
  const tk=TOKENS[i]; if(!tk)return;
  if(TOK_CALL_ID===tk.id&&page===0){TOK_CALL_ID=0;$('tok-calls').innerHTML='';return;}
  TOK_CALL_ID=tk.id;
  let j; try{ j=await api('/api/tokens/'+tk.id+'/calls?page='+page+'&page_size=20'); }catch(e){ if(e.message!=='unauth')loadFail($('tok-calls'),'loadTokens'); return; }
  if(!j.ok){ loadFail($('tok-calls'),'loadTokens',j.error); return; }
  const head='<p style="margin:0 0 8px"><span class="muted">'+esc(tk.name)+' · '+t('tok.calls')+'</span> <button class="linkbtn" onclick="tcalls('+i+',0)">'+t('app.close')+'</button></p>';
  $('tok-calls').innerHTML=head+(j.items.length?tableOpen(t('tok.calls'),[t('log.time'),t('tok.method'),t('tok.path'),t('dev.status'),'IP',t('tok.duration')],640,'','<colgroup><col style="width:22%"><col style="width:10%"><col style="width:30%"><col style="width:10%"><col style="width:16%"><col style="width:12%"></colgroup>')+callRows(j.items,false)+TABLE_CLOSE+'<p class="pager">'+pagerHtml(j.page,j.total,j.page_size,'tokCallsPage')+'</p>':'<p class="muted">'+t('tok.calls_empty')+'</p>');
}
function tokCallsPage(p){const i=TOKENS.findIndex(x=>x.id===TOK_CALL_ID);if(i>=0)tcalls(i,p);}
let TOK_ALL_PAGE=1;
async function loadTokAll(page){
  TOK_ALL_PAGE=page;
  const q=encodeURIComponent($('tok-all-q').value.trim());
  let j; try{ j=await api('/api/admin/token-calls?page='+page+'&page_size=20&q='+q); }catch(e){ if(e.message!=='unauth')loadFail($('tok-all-list'),'loadTokens'); return; }
  if(!j.ok){ loadFail($('tok-all-list'),'loadTokens',j.error); return; }
  $('tok-all-list').innerHTML=j.items.length?tableOpen(t('tok.calls_all'),[t('log.time'),t('log.user_ph'),t('tok.remark'),t('tok.method'),t('tok.path'),t('dev.status'),'IP',t('tok.duration')],860,'','<colgroup><col style="width:18%"><col style="width:12%"><col style="width:14%"><col style="width:8%"><col style="width:24%"><col style="width:8%"><col style="width:10%"><col style="width:6%"></colgroup>')+callRows(j.items,true)+TABLE_CLOSE+'<p class="pager">'+pagerHtml(j.page,j.total,j.page_size,'loadTokAll')+'</p>':'<p class="muted">'+t('tok.calls_empty')+'</p>';
}
$('tok-all-search').onclick=()=>loadTokAll(1);
$('tok-all-q').addEventListener('keydown',e=>{if(e.key==='Enter')loadTokAll(1);});
$('tok-create').onclick=async()=>{
  const btn=$('tok-create'); if(btn.disabled)return; btn.disabled=true;
  try{
    const j=await api('/api/tokens',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({})});
    if(j.ok){$('tok-err').textContent='';$('tok-new').innerHTML=t('tok.new_label')+'<div class="dl" style="margin-top:6px"><input readonly id="tok-new-val" value="'+esc(j.token)+'"><button class="ghost" onclick="copyText(document.getElementById(\'tok-new-val\').value,this)">'+t('app.copy')+'</button></div><div style="margin-top:6px"><label for="tok-new-remark">'+t('tok.remark')+'</label><input id="tok-new-remark" placeholder="'+t('tok.remark_ph')+'"></div><div style="margin-top:6px"><button class="ghost" id="tok-save-name" onclick="tren('+j.id+')">'+t('tok.save_remark')+'</button> <button class="ghost" id="tok-close" onclick="document.getElementById(\'tok-new\').innerHTML=\'\'">'+t('app.close')+'</button></div>'; loadTokens();}else{$('tok-err').textContent=j.error||t('app.failed');}
  }catch(e){ if(e.message!=='unauth')$('tok-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
async function tdel(i){
  const t=TOKENS[i]; if(!t)return;
  if(!(await openConfirm(window.t('tok.revoke_confirm').replace('{n}',t.name),window.t('tok.revoke'),true)))return;
  const j=await api('/api/tokens/'+t.id,{method:'DELETE'}); if(j.ok)loadTokens(); else showToast(j.error||window.t('tok.revoke_failed'),'err');
}
async function tren(id){
  const j=await api('/api/tokens/'+id,{method:'PATCH',headers:{'Content-Type':'application/json'},body:JSON.stringify({name:$('tok-new-remark').value})});
  if(j.ok)loadTokens(); else $('tok-err').textContent=j.error||t('app.failed');
}
let GEN=[];
async function loadGen(){
  let j; try{ j=await api('/api/admin/gen-clients'); }catch(e){ if(e.message!=='unauth')loadFail($('gen-list'),'loadGen'); return; }
  if(!j.ok){ loadFail($('gen-list'),'loadGen',j.error); return; }
  GEN=j.clients;
  $('gen-list').innerHTML=j.clients.length?totalLine(j.clients.length)+tableOpen(t('gen.title'),[t('gen.file'),t('gen.remark'),t('gen.by'),t('gen.time'),t('gen.link'),t('usr.actions')],860,'class="gent"','<colgroup><col style="width:24%"><col style="width:10%"><col style="width:8%"><col style="width:15%"><col style="width:29%"><col style="width:14%"></colgroup>')+
    j.clients.map((c,i)=>`<tr><td class="fname">${esc(c.filename)}</td><td class="trunc" title="${esc(c.label||'-')}">${esc(c.label||'-')}</td><td class="trunc" title="${esc(c.created_by||'-')}">${esc(c.created_by||'-')}</td><td class="trunc" title="${esc(fmtTime(c.created_at))}">${fmtTime(c.created_at)}</td>
    <td><div class="dl"><input class="mono" readonly value="${esc(c.short_link||c.download_url)}" title="${esc(c.download_url)}"><button class="ghost" onclick="copyText(this.closest('.dl').querySelector('input').value,this)">${t('app.copy')}</button><button class="ghost" onclick="window.open(this.closest('.dl').querySelector('input').value,'_blank')">${t('app.download')}</button></div><button class="linkbtn" onclick="copyText(GEN[${i}].download_url,this)">${t('gen.full_link')}</button></td>
    <td class="nowrap"><button class="linkbtn danger" onclick="gdel(${i})">${t('app.delete')}</button></td></tr>`).join('')+TABLE_CLOSE:'<p class="muted">'+(ME.is_admin?t('gen.empty_admin'):t('gen.empty_user'))+'</p>';
}
async function loadCfg(){
  let j; try{ j=await api('/api/client-config'); }catch(e){ if(e.message!=='unauth')loadFail($('cfg-body'),'loadCfg'); return; }
  if(!j.ok){ loadFail($('cfg-body'),'loadCfg',j.error); return; }
  if(!j.configured){ $('cfg-body').innerHTML='<p class="muted">'+(ME.is_admin?t('cfg.unconfigured_admin'):t('cfg.unconfigured_user'))+'</p>'; return; }
  const row=(label,val)=>'<div class="field-row cfg-row"><label>'+label+'</label><input class="mono" readonly value="'+esc(val)+'"><button class="ghost" onclick="copyText(this.closest(\'.cfg-row\').querySelector(\'input\').value,this)">'+t('app.copy')+'</button></div>';
  $('cfg-body').innerHTML=row(t('cfg.host'),j.host)+row(t('cfg.relay'),j.relay)+row(t('cfg.api'),j.api)+row(t('cfg.key'),j.key)+'<div class="dl" style="margin-top:8px"><input type="hidden" value="'+esc(j.share)+'"><button onclick="copyText(this.closest(\'.dl\').querySelector(\'input\').value,this)">'+t('cfg.copy_all')+'</button><button type="button" class="ghost" onclick="openCfgQr()">'+t('cfg.qr_btn')+'</button></div><p class="muted">'+t('cfg.copy_hint')+'</p>';
  CFG_SHARE=j.share;
}
let CFG_SHARE='';
function openCfgQr(){if(!CFG_SHARE)return;drawCfgQr('config='+CFG_SHARE);$('cfg-qr-dialog').showModal();}
$('cfg-qr-close').onclick=()=>$('cfg-qr-dialog').close();
$('cfg-qr-dialog').addEventListener('click',e=>{if(e.target===$('cfg-qr-dialog'))$('cfg-qr-dialog').close();});
function drawCfgQr(text){
  const cv=document.getElementById('cfg-qr');if(!cv)return;
  let qr=null;
  for(let tn=1;tn<=40&&!qr;tn++){try{const q=qrcode(tn,'M');q.addData(text);q.make();qr=q;}catch(e){}}
  if(!qr)return;
  const n=qr.getModuleCount(),m=4,cell=3,size=(n+2*m)*cell;
  cv.width=size;cv.height=size;
  const ctx=cv.getContext('2d');if(!ctx)return;
  ctx.fillStyle='#ffffff';ctx.fillRect(0,0,size,size);
  ctx.fillStyle='#000000';
  for(let r=0;r<n;r++)for(let c=0;c<n;c++)if(qr.isDark(r,c))ctx.fillRect((c+m)*cell,(r+m)*cell,cell,cell);
}
let DL_DATA=null;
let DL_MIRROR=false;
try{DL_MIRROR=localStorage.getItem('rdp-dl-mirror')==='1';}catch(e){}
function renderDl(){
  if(!DL_DATA)return;
  const j=DL_DATA;
  if(!j.platforms.length){$('dl-body').innerHTML='<p class="muted">'+t('dl.empty')+'</p>';return;}
  const row=p=>{
    let href=p.url, label=t('dl.official');
    if(p.id==='ios'){label=t('dl.appstore');}
    else if(DL_MIRROR&&p.mirrors&&p.mirrors.length){href=p.mirrors[0];label=t('dl.mirror_link');}
    return '<tr><td>'+esc(curLang()==='en'?(p.name_en||p.name):p.name)+'</td><td class="fname">'+esc(p.file||'App Store')+'</td><td class="nowrap"><a href="'+esc(href)+'" target="_blank" rel="noopener">'+label+'</a></td></tr>';
  };
  $('dl-body').innerHTML='<p class="muted">'+t('dl.latest')+esc(j.version)+'</p>'+tableOpen(t('dl.title'),[t('dl.platform'),t('dl.file'),t('dl.download')],520,'','<colgroup><col style="width:20%"><col style="width:55%"><col style="width:25%"></colgroup>')+j.platforms.map(row).join('')+TABLE_CLOSE;
}
async function loadDl(){
  let j; try{ j=await api('/api/client-downloads'); }catch(e){ if(e.message!=='unauth')loadFail($('dl-body'),'loadDl'); return; }
  if(!j.ok){ loadFail($('dl-body'),'loadDl',j.error); return; }
  DL_DATA=j; renderDl();
}
$('dl-mirror').checked=DL_MIRROR;
$('dl-mirror').onchange=e=>{DL_MIRROR=e.target.checked;try{localStorage.setItem('rdp-dl-mirror',DL_MIRROR?'1':'0');}catch(_){}renderDl();};
$('gen-btn').onclick=async()=>{
  const btn=$('gen-btn'); if(btn.disabled)return; btn.disabled=true;
  try{
    const j=await api('/api/admin/gen-client',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({label:$('gen-label').value,install:$('gen-mode').value==='install'})});
    if(j.ok){$('gen-err').textContent='';loadGen();}else{$('gen-err').textContent=j.error||t('gen.failed');}
  }catch(e){ if(e.message!=='unauth')$('gen-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
async function gdel(i){
  const c=GEN[i]; if(!c)return;
  if(!(await openConfirm(t('gen.delete_confirm').replace('{n}',(c.label||c.filename)),t('app.delete'),true)))return;
  const j=await api('/api/admin/gen-clients/'+c.id,{method:'DELETE'}); if(j.ok)loadGen(); else showToast(j.error||t('gen.delete_failed'),'err');
}
function setErr(v){document.querySelectorAll('.set-err').forEach(e=>e.textContent=v);}
function setOk(v){document.querySelectorAll('.set-ok').forEach(e=>e.textContent=v);}
async function loadSettings(){
  let j; try{ j=await api('/api/admin/settings'); }catch(e){ if(e.message!=='unauth')setErr(t('set.load_fail')); return; }
  if(!j.ok){ setErr(t('set.load_fail2')+(j.error||t('app.unknown_err'))); return; }
  $('set-host').value=j.settings.public_host||''; $('set-api').value=j.settings.api_url_override||'';
  $('set-mirror').value=j.settings.github_mirror||'';
  $('set-mirror-en').checked=!!j.settings.github_mirror_enabled;
  $('set-allowreg').checked=j.settings.allow_register!==false;
  $('set-allowrc').checked=!!j.settings.allow_remote_config;
  $('set-mustlogin').checked=!!j.settings.must_login;
  $('set-trustproxy').checked=!!j.settings.trust_proxy_headers;
  $('set-mfareq').checked=!!j.settings.mfa_required;
  $('set-lock-strategy').value=j.settings.lock_strategy||'ip_first';
  $('set-lock-ip-en').checked=j.settings.lock_ip_enabled!==false;
  $('set-lock-acct-en').checked=j.settings.lock_account_enabled!==false;
  $('set-lock-ip-max').value=j.settings.lock_ip_max||'';
  $('set-lock-acct-max').value=j.settings.lock_account_max||'';
  $('set-lock-window').value=j.settings.lock_window_secs||'';
  $('set-lock-ip-secs').value=j.settings.lock_ip_secs||'';
  $('set-lock-acct-secs').value=j.settings.lock_account_secs||'';
  $('set-oplog-ret').value=j.settings.op_log_retention_days||'90';
  $('set-unbound-ret').value=j.settings.unbound_device_retention_days||'0';
  const S=j.settings;
  $('set-oidc-en').checked=!!S.oidc_enabled; $('set-oidc-auto').checked=S.oidc_auto_create!==false;
  $('set-oidc-issuer').value=S.oidc_issuer||''; $('set-oidc-cid').value=S.oidc_client_id||'';
  $('set-oidc-secret').value=''; $('set-oidc-secret').placeholder=S.oidc_client_secret_set?t('sso.secret_set'):'';
  $('set-oidc-scopes').value=S.oidc_scopes||''; $('set-oidc-uclaim').value=S.oidc_username_claim||'';
  $('set-oidc-aclaim').value=S.oidc_admin_claim||''; $('set-oidc-avalue').value=S.oidc_admin_value||'';
  $('set-oidc-callback').value=location.origin+'/sso/callback';
  $('set-ldap-en').checked=!!S.ldap_enabled; $('set-ldap-auto').checked=S.ldap_auto_create!==false;
  $('set-ldap-host').value=S.ldap_host||''; $('set-ldap-port').value=S.ldap_port||'389';
  $('set-ldap-enc').value=S.ldap_encryption||'starttls'; $('set-ldap-binddn').value=S.ldap_bind_dn||'';
  $('set-ldap-bindpw').value=''; $('set-ldap-bindpw').placeholder=S.ldap_bind_password_set?t('sso.secret_set'):'';
  $('set-ldap-base').value=S.ldap_base_dn||''; $('set-ldap-filter').value=S.ldap_filter||'';
  $('set-ldap-uattr').value=S.ldap_username_attr||''; $('set-ldap-gattr').value=S.ldap_group_attr||'';
  $('set-ldap-adming').value=S.ldap_admin_group||''; $('set-ldap-gmap').value=S.ldap_group_map||'';
  $('set-ntf-en').checked=!!S.notify_enabled; $('set-ntf-login').checked=S.notify_event_login!==false;
  $('set-ntf-device').checked=S.notify_event_device!==false; $('set-ntf-new').checked=S.notify_event_new_device!==false;
  for(const [id,set] of [['set-ntf-sc',S.notify_serverchan_key_set],['set-ntf-dt',S.notify_dingtalk_url_set],['set-ntf-dts',S.notify_dingtalk_secret_set],['set-ntf-fs',S.notify_feishu_url_set],['set-ntf-fss',S.notify_feishu_secret_set],['set-ntf-wc',S.notify_wecom_url_set],['set-ntf-wsecret',S.notify_wecom_secret_set],['set-ntf-mpsecret',S.notify_mp_secret_set]]){$(id).value='';$(id).placeholder=set?t('sso.secret_set'):$(id).placeholder;}
  $('set-ntf-wcorp').value=S.notify_wecom_corp_id||''; $('set-ntf-wagent').value=S.notify_wecom_agent_id||'';
  $('set-ntf-wto').value=S.notify_wecom_touser||''; $('set-ntf-mpapp').value=S.notify_mp_app_id||'';
  $('set-ntf-mptpl').value=S.notify_mp_template_id||''; $('set-ntf-mpoid').value=S.notify_mp_openid||'';
  $('set-mail-recipients').value=S.notify_email_recipients||'';
  $('set-smtp-host').value=S.smtp_host||''; $('set-smtp-port').value=S.smtp_port||'465';
  $('set-smtp-enc').value=S.smtp_encryption||'ssl'; $('set-smtp-enc').dataset.prev=$('set-smtp-enc').value;
  $('set-smtp-user').value=S.smtp_username||''; $('set-smtp-from').value=S.smtp_from||'';
  $('set-smtp-pass').value=''; $('set-smtp-pass').placeholder=S.smtp_password_set?t('sso.secret_set'):'';
  $('mail-pw-clear').style.display=S.smtp_password_set?'':'none';
  window.__smtpPwClear=false;
  {const mailConfigured=!!(S.smtp_host&&S.notify_email_recipients&&S.smtp_from);
   $('set-mail-en').checked=(S.notify_email_enabled===null||S.notify_email_enabled===undefined)?mailConfigured:!!S.notify_email_enabled;}
  const NTF_CONFIGURED={serverchan:!!S.notify_serverchan_key_set,dingtalk:!!S.notify_dingtalk_url_set,feishu:!!S.notify_feishu_url_set,'wecom-bot':!!S.notify_wecom_url_set,'wecom-app':!!(S.notify_wecom_corp_id&&S.notify_wecom_agent_id&&S.notify_wecom_secret_set),mp:!!(S.notify_mp_app_id&&S.notify_mp_secret_set&&S.notify_mp_template_id&&S.notify_mp_openid)};
  for(const app of NTF_APPS){const el=$('set-ntf-'+app+'-en');if(!el)continue;const v=S['notify_'+app.replace(/-/g,'_')+'_enabled'];el.checked=(v===null||v===undefined)?!!NTF_CONFIGURED[app]:!!v;}
  {const sel=$('set-console-ip'); const opts=(S.console_ip_options&&S.console_ip_options.length)?S.console_ip_options.slice():['0.0.0.0','127.0.0.1'];
   const cur=S.console_ip||'';
   if(cur&&!opts.includes(cur))opts.push(cur);
   sel.innerHTML=opts.map(ip=>'<option value="'+esc(ip)+'">'+esc(ip==='0.0.0.0'?t('set.console_all'):ip==='127.0.0.1'?t('set.console_local'):ip)+'</option>').join('');
   sel.value=cur||'0.0.0.0';
   window.__consoleLoaded={ip:sel.value,port:String(S.console_port||'')};
   $('set-console-port').value=S.console_port||'';}
  const carg=!!S.console_arg;
  $('set-console-ip').disabled=carg; $('set-console-port').disabled=carg;
  const cnote=$('console-addr-note'); cnote.style.display=carg?'':'none'; cnote.textContent=carg?t('set.console_arg'):'';
  syncNtfApps(); syncGates();
  clearSettingsDirty();
  if(j.ports){const badge=(k,v)=>'<span class="port-badge">'+esc(t(k))+' <b class="mono">'+esc(String(v))+'</b></span>';
    let pl=badge('set.port_id',j.ports.rendezvous)+badge('set.port_nat',j.ports.nat_test)+badge('set.port_ws',j.ports.ws_rendezvous)+badge('set.port_relay',j.ports.relay)+badge('set.port_ws',j.ports.ws_relay)+badge('set.port_api',j.ports.api);
    if(j.ports.console)pl+=badge('set.port_console',j.ports.console_listen);
    if(j.ports.tls)pl+='<span class="port-badge">'+esc(t('set.port_https'))+'</span>';
    $('ports-line').innerHTML=pl;}
  $('tpl-status').textContent=j.template_ready?(t('set.tpl_ready')+(j.template_version||'')):t('set.tpl_not_dl');
  pollTpl();
  loadUpdate();
  loadDatabase();
}
async function saveSettings(){
  const btns=[...document.querySelectorAll('.set-save-btn')]; if(btns.some(b=>b.disabled))return; btns.forEach(b=>b.disabled=true);
  setOk(''); setErr('');
  try{
    const numOrUndef=(id)=>{const v=$(id).value.trim();if(v==='')return undefined;const n=parseInt(v,10);return isNaN(n)?undefined:n;};
    const __cl=window.__consoleLoaded||{ip:'',port:''};
    const __cip=$('set-console-ip').value, __cport=$('set-console-port').value.trim();
    const __consoleChanged=(__cip!==__cl.ip||__cport!==__cl.port);
    const consoleIpSend=__consoleChanged?__cip:undefined;
    const consolePortSend=__consoleChanged?numOrUndef('set-console-port'):undefined;
    const j=await api('/api/admin/settings',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({public_host:$('set-host').value,api_url_override:$('set-api').value,github_mirror:$('set-mirror').value,github_mirror_enabled:$('set-mirror-en').checked,allow_register:$('set-allowreg').checked,allow_remote_config:$('set-allowrc').checked,must_login:$('set-mustlogin').checked,trust_proxy_headers:$('set-trustproxy').checked,mfa_required:$('set-mfareq').checked,lock_strategy:$('set-lock-strategy').value,lock_ip_enabled:$('set-lock-ip-en').checked,lock_account_enabled:$('set-lock-acct-en').checked,lock_ip_max:numOrUndef('set-lock-ip-max'),lock_account_max:numOrUndef('set-lock-acct-max'),lock_window_secs:numOrUndef('set-lock-window'),lock_ip_secs:numOrUndef('set-lock-ip-secs'),lock_account_secs:numOrUndef('set-lock-acct-secs'),op_log_retention_days:numOrUndef('set-oplog-ret'),unbound_device_retention_days:numOrUndef('set-unbound-ret'),oidc_enabled:$('set-oidc-en').checked,oidc_auto_create:$('set-oidc-auto').checked,oidc_issuer:$('set-oidc-issuer').value,oidc_client_id:$('set-oidc-cid').value,oidc_client_secret:$('set-oidc-secret').value,oidc_scopes:$('set-oidc-scopes').value,oidc_username_claim:$('set-oidc-uclaim').value,oidc_admin_claim:$('set-oidc-aclaim').value,oidc_admin_value:$('set-oidc-avalue').value,ldap_enabled:$('set-ldap-en').checked,ldap_auto_create:$('set-ldap-auto').checked,ldap_host:$('set-ldap-host').value,ldap_port:numOrUndef('set-ldap-port'),ldap_encryption:$('set-ldap-enc').value,ldap_bind_dn:$('set-ldap-binddn').value,ldap_bind_password:$('set-ldap-bindpw').value,ldap_base_dn:$('set-ldap-base').value,ldap_filter:$('set-ldap-filter').value,ldap_username_attr:$('set-ldap-uattr').value,ldap_group_attr:$('set-ldap-gattr').value,ldap_admin_group:$('set-ldap-adming').value,ldap_group_map:$('set-ldap-gmap').value,notify_enabled:$('set-ntf-en').checked,notify_serverchan_enabled:$('set-ntf-serverchan-en').checked,notify_dingtalk_enabled:$('set-ntf-dingtalk-en').checked,notify_feishu_enabled:$('set-ntf-feishu-en').checked,notify_wecom_bot_enabled:$('set-ntf-wecom-bot-en').checked,notify_wecom_app_enabled:$('set-ntf-wecom-app-en').checked,notify_mp_enabled:$('set-ntf-mp-en').checked,notify_event_login:$('set-ntf-login').checked,notify_event_device:$('set-ntf-device').checked,notify_event_new_device:$('set-ntf-new').checked,notify_serverchan_key:$('set-ntf-sc').value,notify_dingtalk_url:$('set-ntf-dt').value,notify_dingtalk_secret:$('set-ntf-dts').value,notify_feishu_url:$('set-ntf-fs').value,notify_feishu_secret:$('set-ntf-fss').value,notify_wecom_url:$('set-ntf-wc').value,notify_wecom_corp_id:$('set-ntf-wcorp').value,notify_wecom_agent_id:$('set-ntf-wagent').value,notify_wecom_secret:$('set-ntf-wsecret').value,notify_wecom_touser:$('set-ntf-wto').value,notify_mp_app_id:$('set-ntf-mpapp').value,notify_mp_secret:$('set-ntf-mpsecret').value,notify_mp_template_id:$('set-ntf-mptpl').value,notify_mp_openid:$('set-ntf-mpoid').value,notify_email_enabled:$('set-mail-en').checked,notify_email_recipients:$('set-mail-recipients').value,smtp_host:$('set-smtp-host').value,smtp_port:numOrUndef('set-smtp-port'),smtp_encryption:$('set-smtp-enc').value,smtp_username:$('set-smtp-user').value,smtp_password:$('set-smtp-pass').value,smtp_password_clear:!!window.__smtpPwClear,smtp_from:$('set-smtp-from').value,console_ip:consoleIpSend,console_port:consolePortSend})});
    if(j.ok){setOk(j.console_restart?(t('set.console_restart')+j.console_restart):t('set.saved'));clearSettingsDirty();loadSettings();}else{setErr(j.error||t('app.failed'));loadSettings();}
  }catch(e){ if(e.message!=='unauth')setErr(t('app.network_err')); }
  btns.forEach(b=>b.disabled=false);
}

document.addEventListener('click',async e=>{
  if(!e.target||e.target.id!=='ntf-test')return;
  const btn=e.target; btn.disabled=true; const old=btn.textContent; btn.textContent=t('ntf.testing');
  try{
    const j=await api('/api/admin/notify/test',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({notify_serverchan_enabled:$('set-ntf-serverchan-en').checked,notify_dingtalk_enabled:$('set-ntf-dingtalk-en').checked,notify_feishu_enabled:$('set-ntf-feishu-en').checked,notify_wecom_bot_enabled:$('set-ntf-wecom-bot-en').checked,notify_wecom_app_enabled:$('set-ntf-wecom-app-en').checked,notify_mp_enabled:$('set-ntf-mp-en').checked,notify_serverchan_key:$('set-ntf-sc').value,notify_dingtalk_url:$('set-ntf-dt').value,notify_dingtalk_secret:$('set-ntf-dts').value,notify_feishu_url:$('set-ntf-fs').value,notify_feishu_secret:$('set-ntf-fss').value,notify_wecom_url:$('set-ntf-wc').value,notify_wecom_corp_id:$('set-ntf-wcorp').value,notify_wecom_agent_id:$('set-ntf-wagent').value,notify_wecom_secret:$('set-ntf-wsecret').value,notify_wecom_touser:$('set-ntf-wto').value,notify_mp_app_id:$('set-ntf-mpapp').value,notify_mp_secret:$('set-ntf-mpsecret').value,notify_mp_template_id:$('set-ntf-mptpl').value,notify_mp_openid:$('set-ntf-mpoid').value,notify_email_enabled:$('set-mail-en').checked,notify_email_recipients:$('set-mail-recipients').value,smtp_host:$('set-smtp-host').value,smtp_port:parseInt($('set-smtp-port').value,10)||undefined,smtp_encryption:$('set-smtp-enc').value,smtp_username:$('set-smtp-user').value,smtp_password:$('set-smtp-pass').value,smtp_from:$('set-smtp-from').value})});
    if(j.ok){setOk(t('ntf.test_ok'));setErr('');}
    else{setErr(t('ntf.test_fail')+((j.results||[]).map(r=>r.channel+': '+r.detail).join('; ')||j.error||''));}
  }catch(err){ if(err.message!=='unauth')setErr(t('app.network_err')); }
  btn.disabled=false; btn.textContent=old;
});
document.addEventListener('click',async e=>{
  if(!e.target||e.target.id!=='mail-test')return;
  const btn=e.target; btn.disabled=true; const old=btn.textContent; btn.textContent=t('ntf.testing');
  try{
    const j=await api('/api/admin/email/test',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({notify_email_recipients:$('set-mail-recipients').value,smtp_host:$('set-smtp-host').value,smtp_port:parseInt($('set-smtp-port').value,10)||undefined,smtp_encryption:$('set-smtp-enc').value,smtp_username:$('set-smtp-user').value,smtp_password:$('set-smtp-pass').value,smtp_from:$('set-smtp-from').value})});
    if(j.ok){setOk(t('mail.test_ok'));setErr('');}
    else{setErr(t('mail.test_fail')+((j.results||[]).map(r=>r.detail).join('; ')||j.error||''));}
  }catch(err){ if(err.message!=='unauth')setErr(t('app.network_err')); }
  btn.disabled=false; btn.textContent=old;
});
$('mail-pw-clear').onclick=async()=>{
  if(!(await openConfirm(t('mail.clear_confirm'),t('mail.clear_password'),true)))return;
  window.__smtpPwClear=true;
  $('set-smtp-pass').value=''; $('set-smtp-pass').placeholder='';
  $('mail-pw-clear').style.display='none';
  markSettingsDirty();
};
$('set-smtp-pass').addEventListener('input',()=>{ if($('set-smtp-pass').value)window.__smtpPwClear=false; });
$('set-smtp-enc').addEventListener('change',async()=>{
  const el=$('set-smtp-enc');
  if(el.value!=='none'){ el.dataset.prev=el.value; return; }
  const prev=el.dataset.prev||'ssl';
  el.value=prev;
  if(await openConfirm(t('mail.enc_none_confirm'),t('mail.enc_none'),true)){ el.value='none'; el.dataset.prev='none'; markSettingsDirty(); }
});
async function loadDatabase(){
  let j; try{ j=await api('/api/admin/database'); }catch(e){ return; }
  if(!j.ok)return;
  $('db-current').textContent=j.backend==='postgresql'?(t('db.postgresql')+' · '+(j.url_masked||'')):t('db.sqlite');
  $('db-pending').style.display=j.pending_restart?'':'none';
  $('db-form').style.display=j.backend==='postgresql'?'none':'';
  $('db-rollback-row').style.display=j.can_rollback?'':'none';
  $('db-env').style.display=(j.backend==='postgresql'&&j.source==='env')?'':'none';
}
function dbFormBody(){return {host:$('db-host').value.trim(),port:parseInt($('db-port').value,10)||5432,dbname:$('db-name').value.trim(),username:$('db-user').value.trim(),password:$('db-pass').value,sslmode:$('db-ssl').value};}
async function dbPost(path,body){
  const j=await api(path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body||{})});
  return j;
}
function renderPreflight(pf){
  const box=$('db-preflight'); box.style.display='';
  box.innerHTML=(pf.checks||[]).map(c=>{
    let detail=c.detail||'';
    if(c.id==='source'&&c.ok)detail=t('db.pf_tables').replace('{t}',pf.source_tables).replace('{r}',pf.source_rows);
    return '<div style="display:flex;gap:8px;padding:3px 0;font-size:14px"><span class="'+(c.ok?'ok':'err')+'">'+(c.ok?'✓':'✗')+'</span><span>'+esc(t('db.pf_'+c.id))+'</span>'+(detail?'<span class="mono muted" style="font-size:14px">'+esc(detail)+'</span>':'')+'</div>';
  }).join('');
}
async function runPreflight(){
  $('db-err').textContent=''; $('db-ok').textContent=t('db.pf_checking');
  const j=await dbPost('/api/admin/database/test',dbFormBody());
  if(j.preflight){renderPreflight(j.preflight);
    if(j.ok)$('db-ok').textContent=t('db.pf_pass'); else{$('db-ok').textContent='';$('db-err').textContent=t('db.pf_fail');}
    return j.ok;}
  $('db-ok').textContent=''; $('db-err').textContent=t('db.failed')+(j.error||'');
  return false;
}
$('db-test').onclick=async()=>{
  const btn=$('db-test'); if(btn.disabled)return; btn.disabled=true;
  try{ await runPreflight(); }
  catch(e){ if(e.message!=='unauth'){$('db-ok').textContent='';$('db-err').textContent=t('app.network_err');} }
  btn.disabled=false;
};
$('db-migrate').onclick=async()=>{
  const btn=$('db-migrate'); if(btn.disabled)return;
  btn.disabled=true; $('db-test').disabled=true;
  try{
    if(!(await runPreflight())){btn.disabled=false;$('db-test').disabled=false;return;}
    if(!(await openConfirm(t('db.migrate_confirm'),t('db.migrate'),true))){btn.disabled=false;$('db-test').disabled=false;return;}
    $('db-err').textContent=''; $('db-ok').textContent=t('db.migrating');
    const j=await dbPost('/api/admin/database/migrate',dbFormBody());
    if(j.ok){$('db-ok').textContent=t('db.migrate_ok').replace('{n}',j.total_rows);loadDatabase();}
    else{$('db-ok').textContent='';$('db-err').textContent=t('db.failed')+(j.error||'');}
  }catch(e){ if(e.message!=='unauth'){$('db-ok').textContent='';$('db-err').textContent=t('app.network_err');} }
  btn.disabled=false; $('db-test').disabled=false;
};
$('db-rollback').onclick=async()=>{
  const btn=$('db-rollback'); if(btn.disabled)return;
  if(!(await openConfirm(t('db.rollback_confirm'),t('db.rollback'),true)))return;
  btn.disabled=true; $('db-err').textContent=''; $('db-ok').textContent='';
  try{ const j=await dbPost('/api/admin/database/rollback',{});
    if(j.ok){$('db-ok').textContent=t('db.rollback_ok');loadDatabase();}
    else $('db-err').textContent=t('db.failed')+(j.error||'');
  }catch(e){ if(e.message!=='unauth')$('db-err').textContent=t('app.network_err'); }
  btn.disabled=false;
};
$('lock-view').onclick=()=>{location.hash='#/logs';setTimeout(()=>{const c=$('locks-card');if(c)c.scrollIntoView({behavior:'smooth'});},300);};
document.querySelectorAll('.set-save-btn').forEach(b=>b.onclick=saveSettings);
function clearSettingsDirty(){document.querySelectorAll('.set-savebar').forEach(bar=>bar.classList.remove('dirty'));}
function markSettingsDirty(){document.querySelectorAll('.set-savebar').forEach(bar=>bar.classList.add('dirty'));setOk('');}
document.querySelectorAll('section[id^="s-cfg-"] input, section[id^="s-cfg-"] select, section[id^="s-cfg-"] textarea').forEach(el=>{if(el.id==='tpl-ver'||el.id==='upd-prerelease')return;el.addEventListener('change',markSettingsDirty);el.addEventListener('input',markSettingsDirty);});
// v1.0.9: per-app notification switches. Master off greys every app
// switch and collapses its module; clicking one only toasts and must
// not flip the app state (capture-phase intercept + change rollback).
const NTF_APPS=['serverchan','dingtalk','feishu','wecom-bot','wecom-app','mp'];
function syncNtfApps(){
  const master=$('set-ntf-en').checked;
  document.querySelectorAll('.ntf-app').forEach(card=>{
    const en=card.querySelector('.ntf-app-en');
    card.classList.toggle('master-off',!master);
    card.classList.toggle('off',!master||!(en&&en.checked));
    if(en)en.setAttribute('aria-disabled',master?'false':'true');
  });
}
$('set-ntf-en').addEventListener('change',syncNtfApps);
document.querySelectorAll('.ntf-app-en').forEach(en=>{
  en.addEventListener('change',()=>{if(!$('set-ntf-en').checked){en.checked=!en.checked;syncNtfApps();return;}syncNtfApps();});
});
document.addEventListener('click',e=>{
  const sw=e.target.closest?e.target.closest('.ntf-app-switch'):null;
  if(sw&&!$('set-ntf-en').checked){e.preventDefault();e.stopImmediatePropagation();showToast(t('ntf.not_enabled'),'err');}
},true);

// v1.0.10: switch gates — a module whose enable switch is off has
// its inputs greyed/disabled; safety switches confirm in the
// dangerous direction only (enabling for open-register / remote
// config / proxy headers / auto-create, disabling for must-login /
// MFA / lockouts / SSO+LDAP enable / strict mode).
function gateFields(enId,ids){
  const on=$(enId)&&$(enId).checked;
  ids.forEach(id=>{const el=$(id);if(el)el.disabled=!on;});
}
function syncGates(){
  gateFields('set-mirror-en',['set-mirror']);
  gateFields('set-lock-ip-en',['set-lock-ip-max','set-lock-ip-secs']);
  gateFields('set-lock-acct-en',['set-lock-acct-max','set-lock-acct-secs']);
  const anyLock=($('set-lock-ip-en')&&$('set-lock-ip-en').checked)||($('set-lock-acct-en')&&$('set-lock-acct-en').checked);
  ['set-lock-strategy','set-lock-window','lock-view'].forEach(id=>{const el=$(id);if(el)el.disabled=!anyLock;});
  gateFields('set-oidc-en',['set-oidc-auto','set-oidc-issuer','set-oidc-cid','set-oidc-secret','set-oidc-scopes','set-oidc-uclaim','set-oidc-aclaim','set-oidc-avalue','set-oidc-callback']);
  gateFields('set-ldap-en',['set-ldap-auto','set-ldap-host','set-ldap-port','set-ldap-enc','set-ldap-binddn','set-ldap-bindpw','set-ldap-base','set-ldap-filter','set-ldap-uattr','set-ldap-gattr','set-ldap-adming','set-ldap-gmap']);
  const master=$('set-ntf-en')&&$('set-ntf-en').checked;
  ['set-ntf-login','set-ntf-device','set-ntf-new','ntf-test'].forEach(id=>{const el=$(id);if(el)el.disabled=!master;});
  document.querySelectorAll('.ntf-app').forEach(card=>{
    const en=card.querySelector('.ntf-app-en');
    const on=master&&en&&en.checked;
    card.querySelectorAll('.ntf-app-body input, .ntf-app-body select, .ntf-app-body textarea').forEach(el=>el.disabled=!on);
  });
  // Mail page: the alert switch rides the push master (clicking it
  // while the master is off only toasts), recipients collapse/grey
  // with the alert switch; SMTP transport fields stay editable
  // either way so mail can be configured before alerts go live.
  const mailOn=$('set-mail-en')&&$('set-mail-en').checked;
  const recRow=$('mail-recipients-row');
  if(recRow)recRow.style.display=mailOn?'':'none';
  const rec=$('set-mail-recipients'); if(rec)rec.disabled=!mailOn;
  const mailSw=document.querySelector('.mail-alert-switch');
  if(mailSw)mailSw.style.opacity=master?'':'0.45';
  const mailEn=$('set-mail-en'); if(mailEn)mailEn.setAttribute('aria-disabled',master?'false':'true');
}
['set-mirror-en','set-lock-ip-en','set-lock-acct-en','set-oidc-en','set-ldap-en','set-ntf-en','set-mail-en'].forEach(id=>{const el=$(id);if(el)el.addEventListener('change',syncGates);});
document.addEventListener('click',e=>{
  const sw=e.target.closest?e.target.closest('.mail-alert-switch'):null;
  if(sw&&!$('set-ntf-en').checked){e.preventDefault();e.stopImmediatePropagation();showToast(t('ntf.not_enabled'),'err');}
},true);
document.querySelectorAll('.ntf-app-en').forEach(en=>en.addEventListener('change',syncGates));
function guardSwitch(id,dir){
  const el=$(id); if(!el)return;
  el.addEventListener('change',async()=>{
    const target=el.checked;
    const dangerous=(dir==='on'&&target)||(dir==='off'&&!target);
    if(!dangerous)return;
    el.checked=!target;
    const lab=el.closest('label'); const name=lab?lab.textContent.trim():id;
    const ok=await openConfirm(t(dir==='on'?'set.confirm_on':'set.confirm_off').replace('{n}',name),t(dir==='on'?'set.confirm_enable':'set.confirm_disable'),dir==='off');
    if(ok){el.checked=target;markSettingsDirty();syncGates();}
  });
}
['set-allowreg','set-allowrc','set-trustproxy','set-oidc-auto','set-ldap-auto'].forEach(id=>guardSwitch(id,'on'));
['set-mustlogin','set-mfareq','set-lock-ip-en','set-lock-acct-en','set-oidc-en','set-ldap-en'].forEach(id=>guardSwitch(id,'off'));
let tplTimer=null, tplLastBytes=0, tplLastTime=0, tplSpeed=0;
function fmtMB(n){return (n/1048576).toFixed(2)+' MB';}
function fmtSpeed(bps){return bps>=1048576?(bps/1048576).toFixed(2)+' MB/s':(bps/1024).toFixed(0)+' KB/s';}
async function pollTpl(){
  let j; try{ j=await api('/api/admin/template/status'); }catch(e){ return; }
  if(!j.ok)return;
  const now=Date.now();
  if(tplLastTime>0 && now>tplLastTime && j.downloaded>=tplLastBytes){
    const inst=(j.downloaded-tplLastBytes)/((now-tplLastTime)/1000);
    tplSpeed=tplSpeed>0?tplSpeed*0.6+inst*0.4:inst;
  }
  tplLastBytes=j.downloaded; tplLastTime=now;
  if(j.state==='downloading'||j.running){
    $('tpl-prog').style.display='block'; $('tpl-btn').disabled=true;
    const pct=j.total>0?Math.min(100,j.downloaded/j.total*100):0;
    $('tpl-bar').style.width=pct+'%';
    $('tpl-status').textContent=t('set.tpl_downloading')+(j.version?(' '+j.version):'');
    $('tpl-detail').textContent=(j.total>0?(fmtMB(j.downloaded)+' / '+fmtMB(j.total)+t('app.po')+pct.toFixed(1)+'%'+t('app.pc')):fmtMB(j.downloaded))+
      t('set.tpl_speed')+fmtSpeed(tplSpeed)+(j.source?(t('set.tpl_source')+j.source):'');
    tplTimer=setTimeout(pollTpl,1000);
  }else{
    $('tpl-btn').disabled=false;
    if(j.state==='done'){
      $('tpl-bar').style.width='100%';
      $('tpl-detail').textContent=t('set.tpl_done');
      $('tpl-status').textContent=t('set.tpl_ready')+(j.template_version||j.version||'');
    }else if(j.state==='up-to-date'){
      $('tpl-prog').style.display='none';
      $('tpl-detail').textContent='';
      $('tpl-status').textContent=t('set.tpl_uptodate').replace('{v}',j.version||j.template_version||'');
    }else if(j.state==='error'){
      $('tpl-status').textContent=t('set.tpl_failed')+(j.error||t('app.unknown_err'));
      $('tpl-detail').textContent='';
    }else if(j.template_ready){
      $('tpl-status').textContent=t('set.tpl_ready')+(j.template_version||'');
    }
    if(tplTimer){clearTimeout(tplTimer);tplTimer=null;}
  }
}
$('tpl-btn').onclick=async()=>{
  tplLastBytes=0; tplLastTime=0; tplSpeed=0;
  const j=await api('/api/admin/template/download',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({version:$('tpl-ver').value})});
  if(!j.ok){$('tpl-status').textContent=t('set.tpl_start_failed')+(j.error||'');return;}
  $('tpl-prog').style.display='block'; $('tpl-status').textContent=t('set.tpl_downloading2');
  pollTpl();
};
let UPD={current:'',latest:null};
async function loadUpdate(){
  let j; try{ j=await api('/api/admin/update/status'); }catch(e){ if(e.message!=='unauth')$('upd-current').textContent=t('set.upd_load_fail'); return; }
  if(!j.ok){ $('upd-current').textContent=t('set.upd_load_fail2')+(j.error||t('app.unknown_err')); return; }
  UPD.current=j.current||'';
  $('upd-current').textContent=t('set.upd_current')+j.current+t('set.upd_base')+j.upstream_base+t('set.upd_platform')+j.platform+(j.staged?(t('set.upd_staged')+j.staged_version+t('set.upd_staged2')):'');
  if(j.staged){ showStaged(j.staged_version); }
  if(j.running){ pollUpd(); }
}
$('upd-prerelease').checked=localStorage.getItem('upd-include-prerelease')==='1';
$('upd-prerelease').onchange=()=>{localStorage.setItem('upd-include-prerelease',$('upd-prerelease').checked?'1':'0');};
$('upd-check').onclick=async()=>{
  const btn=$('upd-check'); if(btn.disabled)return; btn.disabled=true;
  $('upd-err').textContent=''; $('upd-result').style.display='none'; $('upd-result').innerHTML='';
  try{
    const j=await api('/api/admin/update/check',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({include_prerelease:$('upd-prerelease').checked})});
    if(!j.ok){ $('upd-err').textContent=j.error||t('set.upd_check_fail'); return; }
    $('upd-result').style.display='block';
    if(!j.has_update){
      $('upd-result').innerHTML='<p class="ok">'+t('set.upd_latest')+esc(j.latest)+t('set.upd_latest2')+'</p>';
      return;
    }
    UPD.latest=j.latest;
    let notesHtml='';
    if(j.notes_unavailable){ notesHtml='<p class="muted">'+t('set.upd_notes_na')+'</p>'; }
    else if(!j.release_notes){ notesHtml='<p class="muted">'+t('set.upd_no_notes')+'</p>'; }
    else { notesHtml='<div class="changelog" id="upd-notes"></div>'; }
    $('upd-result').innerHTML='<p>'+t('set.upd_found')+'<b>'+esc(j.latest)+'</b>'+(j.published_at?(t('set.upd_released')+esc(j.published_at.slice(0,10))+t('app.pc')):'')+'</p>'+notesHtml+'<p><button id="upd-dl">'+t('set.upd_to')+esc(j.latest)+'</button></p>';
    const notesEl=$('upd-notes'); if(notesEl) notesEl.textContent=j.release_notes;
    $('upd-dl').onclick=async()=>{
      if(!(await openConfirm(t('set.upd_confirm').replace('{v}',UPD.latest),t('set.upd_to')+UPD.latest,false)))return;
      startUpdDownload(UPD.latest);
    };
  }catch(e){ if(e.message!=='unauth')$('upd-err').textContent=t('set.upd_check_netfail'); }
  finally{ btn.disabled=false; }
};
async function startUpdDownload(version){
  const j=await api('/api/admin/update/download',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({version})});
  if(!j.ok){$('upd-err').textContent=j.error||t('set.upd_start_failed');return;}
  $('upd-prog').style.display='block';
  updLastBytes=0; updLastTime=0; updSpeed=0;
  pollUpd();
}
let updTimer=null, updLastBytes=0, updLastTime=0, updSpeed=0;
async function pollUpd(){
  let j; try{ j=await api('/api/admin/update/status'); }catch(e){ return; }
  if(!j.ok)return;
  const now=Date.now();
  if(updLastTime>0 && now>updLastTime && j.downloaded>=updLastBytes){
    const inst=(j.downloaded-updLastBytes)/((now-updLastTime)/1000);
    updSpeed=updSpeed>0?updSpeed*0.6+inst*0.4:inst;
  }
  updLastBytes=j.downloaded; updLastTime=now;
  if(j.state==='downloading'||j.state==='extracting'||j.running){
    $('upd-prog').style.display='block';
    const pct=j.total>0?Math.min(100,j.downloaded/j.total*100):0;
    $('upd-bar').style.width=pct+'%';
    $('upd-detail').textContent=j.state==='extracting'?t('set.upd_extracting'):(j.total>0?(fmtMB(j.downloaded)+' / '+fmtMB(j.total)+t('app.po')+pct.toFixed(1)+'%'+t('app.pc')):fmtMB(j.downloaded))+t('set.tpl_speed')+fmtSpeed(updSpeed)+(j.source?(t('set.tpl_source')+j.source):'');
    updTimer=setTimeout(pollUpd,1000);
  }else{
    if(updTimer){clearTimeout(updTimer);updTimer=null;}
    if(j.state==='done'){
      $('upd-bar').style.width='100%';
      $('upd-detail').textContent=t('set.tpl_done');
      showStaged(j.version);
      loadUpdate();
    }else if(j.state==='error'){
      $('upd-err').textContent=t('set.upd_failed')+(j.error||t('app.unknown_err'));
      $('upd-detail').textContent='';
    }
  }
}
function showStaged(version){
  $('upd-result').style.display='block';
  $('upd-result').innerHTML='<p class="ok">'+t('set.upd_staged_msg').replace('{v}',esc(version))+'</p><p><button id="upd-restart">'+t('set.upd_restart')+'</button></p><p class="muted">'+t('set.upd_restart_note')+'</p>';
  $('upd-restart').onclick=async()=>{
    if(!(await openConfirm(t('set.upd_restart_confirm').replace('{v}',version),t('set.upd_restart'),false)))return;
    const j=await api('/api/admin/update/restart',{method:'POST'});
    if(!j.ok){$('upd-err').textContent=j.error||t('set.upd_restart_failed');return;}
    sessionStorage.setItem('upd-just-restarted','1');
    $('upd-result').innerHTML='<p class="muted">'+t('set.upd_restarting')+'</p>';
    setTimeout(()=>waitForServer(0,UPD.current),4000);
  };
}
async function waitForServer(n,oldVer){
  if(n>45){ $('upd-result').innerHTML='<p class="err">'+t('set.upd_timeout')+'</p>'; return; }
  try{
    const r=await fetch('/api/admin/update/status');
    if(r.ok){ const j=await r.json(); if(j.ok&&j.current&&j.current!==oldVer){ location.reload(); return; } }
  }catch(e){}
  setTimeout(()=>waitForServer(n+1,oldVer),2000);
}
if(sessionStorage.getItem('upd-just-restarted')){
  sessionStorage.removeItem('upd-just-restarted');
  location.hash='#/cfg-basic';
}
init();
</script>
"#;
