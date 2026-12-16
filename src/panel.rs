//! 壳本地页（面板 / 安装审批 / 权限详情）。§2「壳 UI 不可被伪装」：一律由壳本地渲染，
//! 绝不加载远程页。页面通过 `window.xshellHost.call(cmd, args)` 与内核通信。
//!
//! 交互设计参考 Windows 开始菜单：贴任务栏弹出、可滚动、可拖动、可拖边改尺寸、
//! 右键菜单、键盘导航；颜色跟随系统浅色 / 深色，尺寸持久化在 config.json。

/// 面板 HTML（内嵌，避免额外资源文件与本地协议注册）。
pub const PANEL_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark light">
<title>XShell</title>
<style>
  :root {
    color-scheme: dark;
    --bg:#1f1f22; --bg-elev:#2a2a2e; --card:#2c2c30; --card-hover:#38383d; --card-active:#434349;
    --fg:#f3f3f5; --fg-2:#c9c9cf; --dim:#9a9aa2;
    --line:#3f3f45; --line-soft:#303035; --line-strong:#55555d;
    --accent:#2f6fed; --accent-hover:#4a82f0; --accent-soft:rgba(47,111,237,.26); --accent-ink:#fff;
    --danger:#ff7b72; --danger-bg:#3a2224; --danger-line:#5b3034;
    --ok:#4cd08a;
    --warn-bg:#3a3222; --warn-line:#5c4a28; --warn-fg:#f0d6a8;
    --info-bg:#22303f; --info-line:#2c4159; --info-fg:#bcd6f5;
    --menu-bg:#29292e;
    --scroll-thumb:rgba(255,255,255,.22); --scroll-thumb-hover:rgba(255,255,255,.38);
    --shadow:0 18px 48px rgba(0,0,0,.55), 0 2px 10px rgba(0,0,0,.35);
    --radius:10px;
  }
  :root[data-theme="light"] {
    color-scheme: light;
    --bg:#f3f3f3; --bg-elev:#ffffff; --card:#ffffff; --card-hover:#ececec; --card-active:#e0e0e4;
    --fg:#1b1b1b; --fg-2:#3a3a3a; --dim:#64646b;
    --line:#d9d9de; --line-soft:#e8e8ec; --line-strong:#b9b9c2;
    --accent:#0067c0; --accent-hover:#00569f; --accent-soft:rgba(0,103,192,.16);
    --danger:#c42b1c; --danger-bg:#fde8e8; --danger-line:#f3c4c0;
    --ok:#0f7b3d;
    --warn-bg:#fff4d6; --warn-line:#e8d39a; --warn-fg:#6b4e00;
    --info-bg:#eaf3fd; --info-line:#bcd7f2; --info-fg:#0b4a7a;
    --menu-bg:#ffffff;
    --scroll-thumb:rgba(0,0,0,.24); --scroll-thumb-hover:rgba(0,0,0,.42);
    --shadow:0 18px 44px rgba(0,0,0,.22), 0 2px 8px rgba(0,0,0,.14);
  }
  * { box-sizing:border-box; }
  html, body { margin:0; height:100%; overflow:hidden; background:var(--bg); }
  body {
    color:var(--fg);
    font:13px/1.5 "Segoe UI Variable Text","Segoe UI","Microsoft YaHei UI","Microsoft YaHei",system-ui,sans-serif;
    -webkit-font-smoothing:antialiased;
    -webkit-user-select:none; user-select:none;
  }
  input, textarea { -webkit-user-select:text; user-select:text; }
  #app { height:100%; display:flex; flex-direction:column; }
  .hidden { display:none !important; }
  .muted { color:var(--dim); }
  .spacer { flex:1; }

  /* ---------- 头部 ---------- */
  header { flex:none; padding:10px 12px 9px; border-bottom:1px solid var(--line-soft); }
  .hdrow { display:flex; align-items:center; gap:8px; min-height:32px; }
  .brand { display:flex; align-items:center; gap:9px; flex:1; min-width:0; }
  .logo { width:22px; height:22px; flex:none; display:block; }
  .logo svg { width:100%; height:100%; display:block; }
  .about-logo { width:44px; height:44px; flex:none; display:block; }
  .about-logo svg { width:100%; height:100%; display:block; }
  .brandname { font-size:14px; font-weight:600; letter-spacing:.2px; }
  .hdactions { display:flex; align-items:center; gap:2px; flex:none; }
  .iconbtn {
    width:30px; height:30px; padding:0; border-radius:8px; border:1px solid transparent;
    background:transparent; color:var(--fg-2); display:inline-flex; align-items:center; justify-content:center;
    cursor:pointer; flex:none;
  }
  .iconbtn:hover { background:var(--card-hover); color:var(--fg); }
  .iconbtn:active { background:var(--card-active); }
  /* 窗口按钮：沿用音匣标题栏的尺寸（30×22）与图标（10×10 / 1.2 描边）。 */
  .winbtn {
    width:30px; height:22px; padding:0; border-radius:6px; border:1px solid transparent;
    background:transparent; color:var(--fg-2); display:inline-flex; align-items:center;
    justify-content:center; cursor:pointer; flex:none;
  }
  .winbtn:hover { background:var(--card-hover); color:var(--fg); }
  .winbtn:active { background:var(--card-active); }
  .winbtn.is-close:hover { background:var(--danger); color:#fff; }
  .iconbtn:focus-visible, button:focus-visible, .switch:focus-visible, .tile:focus-visible {
    outline:2px solid var(--accent); outline-offset:1px;
  }
  /* 有待确认更新时的入口：文字 + 计数，比一个孤立图标好认（图标另有含义）。 */
  .pill {
    display:inline-flex; align-items:center; gap:5px; height:28px; padding:0 9px; margin-right:2px;
    border-radius:14px; border:1px solid var(--line); background:var(--card); color:var(--fg);
    font:inherit; font-size:12px; cursor:pointer; flex:none;
  }
  .pill:hover { background:var(--card-hover); border-color:var(--line-strong); }
  .pill svg { color:var(--accent); }
  .pilln {
    min-width:16px; height:16px; padding:0 4px; border-radius:8px; background:var(--accent);
    color:var(--accent-ink); font-size:10.5px; line-height:16px; text-align:center; font-weight:600;
  }
  .subhead { gap:6px; }
  .backbtn { width:28px; height:28px; }
  .subtitle { font-size:14px; font-weight:600; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }

  /* ---------- 搜索 ---------- */
  .search { position:relative; display:flex; align-items:center; margin-top:8px; }
  .search .sico { position:absolute; left:10px; color:var(--dim); pointer-events:none; display:flex; }
  /* 比下方的通用 input[type=...] 规则更具体，否则 padding 会被 8px 10px 覆盖，
     导致占位文字压住左侧放大镜图标。 */
  .search input[type=search] {
    width:100%; height:34px; padding:0 42px 0 34px; border-radius:8px;
    border:1px solid var(--line); background:var(--card); color:var(--fg);
    font:inherit; outline:none; transition:border-color .12s, box-shadow .12s, background .12s;
  }
  .search input[type=search]::placeholder { color:var(--dim); }
  .search input[type=search]:hover { border-color:var(--line-strong); }
  .search input[type=search]:focus {
    border-color:var(--accent); box-shadow:0 0 0 3px var(--accent-soft); background:var(--bg-elev);
  }
  .search kbd {
    position:absolute; right:8px; padding:2px 5px; border:1px solid var(--line); border-radius:4px;
    font:10px/1.2 "Segoe UI",sans-serif; color:var(--dim); pointer-events:none;
  }

  /* ---------- 主体 ---------- */
  main {
    flex:1; min-height:0; overflow-y:auto; overflow-x:hidden; padding:12px;
    scrollbar-gutter:stable; overscroll-behavior:contain;
  }
  main::-webkit-scrollbar { width:10px; }
  main::-webkit-scrollbar-track { background:transparent; }
  main::-webkit-scrollbar-thumb {
    background:var(--scroll-thumb); border:3px solid transparent; background-clip:padding-box; border-radius:8px;
  }
  main:hover::-webkit-scrollbar-thumb { background:var(--scroll-thumb-hover); background-clip:padding-box; }

  .grid { display:grid; grid-template-columns:repeat(auto-fill, minmax(84px, 1fr)); gap:8px; }
  .tile {
    position:relative; display:flex; flex-direction:column; align-items:center; gap:7px;
    padding:10px 6px 9px; border-radius:10px; border:1px solid transparent;
    background:transparent; color:var(--fg); cursor:pointer; text-align:center; outline:none;
    transition:background .12s, border-color .12s, transform .08s;
  }
  .tile:hover { background:var(--card); border-color:var(--line-soft); }
  .tile:active { background:var(--card-hover); transform:scale(.98); }
  .tile .ico {
    width:48px; height:48px; border-radius:12px; background:var(--card); border:1px solid var(--line-soft);
    display:flex; align-items:center; justify-content:center; overflow:hidden; flex:none;
    font-size:20px; font-weight:600; color:var(--fg-2); position:relative;
  }
  /* 图标一律铺满容器：壳挑的是最大那张（常见 512px），不设尺寸会被裁成中心一块。 */
  .ico img { width:100%; height:100%; object-fit:cover; display:block; }
  .tile .nm { font-size:12px; max-width:100%; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .tile.add .ico { border-style:dashed; background:transparent; color:var(--dim); }
  .tile.add:hover .ico { color:var(--accent); border-color:var(--accent); }
  .dot {
    position:absolute; top:12px; right:calc(50% - 26px); width:8px; height:8px; border-radius:50%;
    background:var(--ok); box-shadow:0 0 0 2px var(--bg); z-index:2;
  }
  .tile:hover .dot { box-shadow:0 0 0 2px var(--card); }
  .dot.warn { top:26px; background:var(--accent); }
  /* 单个应用更新：进度环压在图标上（Apple 主屏同款），不占布局，列表不跳。
     只用 .ico 的伪元素 + 图片透明度，磁贴的尺寸 / 位置 / 文字都不变。 */
  .tile .ico img { transition:opacity .15s; }
  .tile.working .ico img { opacity:.38; }
  .tile.working .ico::after {
    content:''; position:absolute; left:50%; top:50%; width:26px; height:26px;
    margin:-13px 0 0 -13px; border-radius:50%; box-sizing:border-box;
    border:2.5px solid rgba(255,255,255,.28); border-top-color:#fff; border-right-color:#fff;
    animation:spin .8s linear infinite; z-index:2;
  }
  .tile .ico .resmark {
    position:absolute; left:50%; top:50%; width:26px; height:26px; margin:-13px 0 0 -13px;
    border-radius:50%; display:flex; align-items:center; justify-content:center;
    font:700 15px/1 "Segoe UI",sans-serif; color:#fff; z-index:2;
    background:rgba(22,24,28,.86); animation:pop .16s ease-out;
  }
  .tile .ico .resmark.ok { background:var(--ok); }
  .tile .ico .resmark.err { background:var(--danger); }


  .field { display:block; margin:10px 0; }
  .field > span { display:block; font-size:12px; color:var(--dim); margin-bottom:4px; }
  .field > input { width:100%; box-sizing:border-box; }
  .empty { color:var(--dim); text-align:center; padding:34px 12px; line-height:1.8; }
  .empty b { color:var(--fg-2); font-weight:600; }

  /* ---------- 卡片 / 权限 ---------- */
  .section { margin:16px 2px 8px; font-size:12px; color:var(--dim); display:flex; align-items:center; gap:8px; }
  .card { background:var(--card); border:1px solid var(--line-soft); border-radius:var(--radius); padding:12px; }
  .card + .card { margin-top:10px; }
  .hint { color:var(--dim); font-size:12px; margin-bottom:9px; line-height:1.65; }
  input[type=text], input[type=search] {
    width:100%; padding:8px 10px; border-radius:8px; border:1px solid var(--line);
    background:var(--bg-elev); color:var(--fg); font:inherit; outline:none;
    transition:border-color .12s, box-shadow .12s;
  }
  input[type=text]:focus, input[type=search]:focus { border-color:var(--accent); box-shadow:0 0 0 3px var(--accent-soft); }
  button {
    font:inherit; color:var(--fg); background:var(--card); border:1px solid var(--line);
    border-radius:7px; padding:7px 12px; cursor:pointer;
    transition:background .12s, border-color .12s, color .12s;
  }
  button:hover { background:var(--card-hover); }
  button:active { background:var(--card-active); }
  button.primary { background:var(--accent); border-color:var(--accent); color:var(--accent-ink); }
  button.primary:hover { background:var(--accent-hover); border-color:var(--accent-hover); }
  button.ghost { background:transparent; }
  button.danger { color:var(--danger); background:var(--danger-bg); border-color:var(--danger-line); }
  button:disabled { opacity:.5; cursor:default; }
  .btnrow { display:flex; gap:8px; margin-top:12px; }
  .btnrow button { flex:1; }
  .perm { display:flex; gap:10px; align-items:flex-start; padding:9px 0; border-bottom:1px solid var(--line-soft); }
  .perm:last-child { border-bottom:none; }
  .perm .grow { flex:1; min-width:0; }
  .perm .pname { font-weight:600; display:flex; align-items:center; gap:6px; flex-wrap:wrap; }
  .perm .pdesc { color:var(--dim); font-size:12px; margin-top:2px; line-height:1.55; }
  .perm .ops { display:flex; gap:4px; align-items:center; flex:none; }
  .ops { display:flex; gap:4px; align-items:center; flex:none; }
  .ops button { white-space:nowrap; }
  .ops select { min-width:150px; }
  .modal .ops { margin-left:auto; }
  .switch {
    flex:none; width:38px; height:22px; border-radius:11px; background:var(--card-active);
    position:relative; cursor:pointer; transition:background .15s; outline:none;
  }
  .switch.on { background:var(--accent); }
  .switch.lock { cursor:not-allowed; opacity:.6; }
  .switch::after {
    content:''; position:absolute; top:2px; left:2px; width:18px; height:18px; border-radius:50%;
    background:#fff; box-shadow:0 1px 2px rgba(0,0,0,.35); transition:left .15s;
  }
  .switch.on::after { left:18px; }
  .badge {
    font-size:11px; font-weight:500; padding:1px 7px; border-radius:8px;
    border:1px solid var(--line); color:var(--dim); white-space:nowrap;
  }
  .badge.ok { color:var(--ok); border-color:var(--line-soft); background:var(--bg-elev); }
  .kv { display:flex; justify-content:space-between; gap:12px; padding:5px 0; font-size:12px; }
  .kv .k { color:var(--dim); flex:none; }
  .kv .v { min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  /* 关于页的路径要能看全（默认 ellipsis 会把 C:\Users\... 截掉），所以允许折行。 */
  .kv.wrap .v { white-space:normal; word-break:break-all; text-align:right; }
  .banner { border-radius:8px; padding:9px 11px; font-size:12px; margin:10px 0; line-height:1.6; }
  .banner.warn { background:var(--warn-bg); border:1px solid var(--warn-line); color:var(--warn-fg); }
  .banner.err { background:var(--danger-bg); border:1px solid var(--danger-line); color:var(--danger); }
  .banner.info { background:var(--info-bg); border:1px solid var(--info-line); color:var(--info-fg); }
  .spinner {
    width:14px; height:14px; border:2px solid transparent; border-top-color:var(--accent);
    border-right-color:var(--accent); border-radius:50%; animation:spin .7s linear infinite;
    display:inline-block; vertical-align:-3px;
  }
  @keyframes spin { to { transform:rotate(360deg); } }

  /* ---------- 浮层提示（不参与布局：以前插进 main 顶部会把整个网格顶下去） ---------- */
  #toasts {
    position:fixed; left:50%; bottom:42px; transform:translateX(-50%); z-index:340;
    display:flex; flex-direction:column; align-items:center; gap:6px;
    width:calc(100% - 24px); max-width:440px; pointer-events:none;
  }
  .toast {
    pointer-events:auto; max-width:100%; padding:8px 12px; border-radius:9px;
    font-size:12px; line-height:1.55; text-align:left;
    background:var(--menu-bg); color:var(--fg); border:1px solid var(--line);
    box-shadow:var(--shadow); animation:toastIn .16s ease-out;
  }
  .toast.err { background:var(--danger-bg); border-color:var(--danger-line); color:var(--danger); }
  .toast.out { opacity:0; transform:translateY(6px); transition:opacity .16s, transform .16s; }
  @keyframes toastIn { from { opacity:0; transform:translateY(6px); } to { opacity:1; transform:none; } }

  /* ---------- 更新页（批量）：行高固定，按钮槽位固定，跑起来页面不跳 ---------- */
  .updsum { display:flex; align-items:center; gap:12px; }
  .updsum .grow { flex:1; min-width:0; }
  .updsum button { min-width:76px; }   /* 「全部更新 / 停止」换字时按钮不变宽，右侧文案不回流 */
  .updsum .pname { font-weight:600; }
  .updsum .pdesc { white-space:nowrap; overflow:hidden; text-overflow:ellipsis; }
  .updbar { height:3px; border-radius:2px; background:var(--card-active); margin-top:9px; overflow:hidden; }
  .updbar i { display:block; height:100%; width:0; background:var(--accent); transition:width .2s; }
  .updlist { padding:2px 12px; }
  .updrow { display:flex; align-items:center; gap:10px; min-height:58px; padding:8px 0;
            border-bottom:1px solid var(--line-soft); }
  .updrow:last-child { border-bottom:none; }
  .updrow .ico {
    width:38px; height:38px; border-radius:10px; background:var(--bg-elev); border:1px solid var(--line-soft);
    display:flex; align-items:center; justify-content:center; overflow:hidden; flex:none; position:relative;
    font-size:16px; font-weight:600; color:var(--fg-2);
  }
  .updrow .ico img { width:100%; height:100%; object-fit:cover; display:block; }
  .updrow .ico.working img { opacity:.38; }
  .updrow .okmark { color:var(--ok); font-weight:700; font-size:14px; }
  .updrow .grow { flex:1; min-width:0; }
  .updrow .pname { font-weight:600; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .updrow .pdesc { font-size:12px; color:var(--dim); overflow:hidden; text-overflow:ellipsis;
                   white-space:nowrap; margin-top:1px; }
  .updrow .ctl { width:84px; flex:none; display:flex; justify-content:flex-end; align-items:center; }
  .updrow .ctl button { padding:4px 12px; font-size:12px; }

  /* ---------- 底栏 ---------- */
  footer {
    flex:none; display:flex; align-items:center; gap:8px; padding:7px 14px;
    border-top:1px solid var(--line-soft); font-size:11.5px; color:var(--dim);
  }
  footer .ver { margin-left:auto; opacity:.8; }
  /* 壳菜单入口：页头让给窗口按钮后挪到底部，保持一眼可见（右键仍可打开）。 */
  footer .footbtn {
    background:transparent; border:1px solid transparent; padding:2px 7px; border-radius:6px;
    color:var(--dim); font:inherit; cursor:pointer;
  }
  footer .footbtn:hover { background:var(--card-hover); color:var(--fg); }

  /* ---------- 菜单 ---------- */
  .menu {
    position:fixed; z-index:200; min-width:196px; max-width:min(320px, calc(100vw - 16px));
    max-height:calc(100vh - 16px); overflow-y:auto; overscroll-behavior:contain;
    padding:5px; border-radius:10px; background:var(--menu-bg); border:1px solid var(--line);
    box-shadow:var(--shadow); animation:pop .09s ease-out; transform-origin:top left;
  }
  .menu::-webkit-scrollbar { width:8px; }
  .menu::-webkit-scrollbar-thumb { background:var(--scroll-thumb); border-radius:4px; }
  @keyframes pop { from { opacity:0; transform:scale(.97); } to { opacity:1; transform:scale(1); } }
  .menu .mi {
    display:flex; align-items:center; gap:8px; padding:7px 10px; border-radius:6px;
    cursor:pointer; white-space:nowrap; font-size:12.5px; color:var(--fg);
  }
  .menu .mi:hover { background:var(--card-hover); }
  .menu .mi.danger { color:var(--danger); }
  .menu .mi .check { width:14px; flex:none; text-align:center; color:var(--accent); font-size:12px; }
  .menu .mi .mico { width:16px; flex:none; display:flex; justify-content:center; color:var(--dim); }
  .menu .mi.header { color:var(--dim); font-size:11px; padding:5px 10px 2px; cursor:default; }
  .menu .mi.header:hover { background:transparent; }
  .menu .sep { height:1px; margin:5px 6px; background:var(--line-soft); }
  .menu .mi .chev { margin-left:auto; padding-left:12px; color:var(--dim); font-size:11px; }
  .menu .mi.has-sub { position:relative; }
  .menu .mi.open { background:var(--card-hover); }
  .menu.sub { z-index:1001; }

  /* ---------- 对话框（卸载选项等） ---------- */
  .modal-mask {
    position:fixed; inset:0; z-index:400; background:rgba(0,0,0,.45);
    display:flex; align-items:center; justify-content:center; padding:16px;
  }
  .modal {
    width:min(380px, 100%); max-height:calc(100vh - 32px); overflow-y:auto;
    background:var(--bg-elev); border:1px solid var(--line); border-radius:12px;
    box-shadow:var(--shadow); padding:16px;
  }
  .modal h3 { margin:0 0 6px; font-size:13.5px; color:var(--fg); }
  .modal .modal-desc { margin:0 0 4px; color:var(--dim); font-size:12px; line-height:1.65; }
  .modal .opt {
    display:flex; gap:9px; align-items:flex-start; padding:10px 2px;
    border-top:1px solid var(--line-soft); cursor:pointer;
  }
  .modal .opt input { margin:2px 0 0; flex:none; }
  .modal .opt b { display:block; font-weight:600; font-size:12.5px; color:var(--fg); }
  .modal .opt em { display:block; color:var(--dim); font-size:11.5px; line-height:1.55; font-style:normal; margin-top:2px; }
  .modal .row { display:flex; justify-content:flex-end; gap:8px; margin-top:14px; }
  .modal .btn {
    padding:6px 14px; border-radius:7px; border:1px solid var(--line);
    background:var(--card); color:var(--fg); cursor:pointer; font-size:12px;
  }
  .modal .btn:hover { background:var(--card-hover); }
  .modal .btn.danger { background:var(--danger); border-color:var(--danger); color:#fff; }
  .modal .btn.danger:hover { filter:brightness(1.06); }

  /* ---------- 拖拽改尺寸热区 ---------- */
  #grips { position:fixed; inset:0; z-index:300; pointer-events:none; }
  .grip { position:fixed; pointer-events:auto; z-index:300; }
  .g-n { top:0; left:10px; right:10px; height:5px; cursor:n-resize; }
  .g-s { bottom:0; left:10px; right:10px; height:5px; cursor:s-resize; }
  .g-e { right:0; top:10px; bottom:10px; width:5px; cursor:e-resize; }
  .g-w { left:0; top:10px; bottom:10px; width:5px; cursor:w-resize; }
  .g-ne { top:0; right:0; width:14px; height:14px; cursor:ne-resize; }
  .g-nw { top:0; left:0; width:14px; height:14px; cursor:nw-resize; }
  .g-se { bottom:0; right:0; width:14px; height:14px; cursor:se-resize; }
  .g-sw { bottom:0; left:0; width:14px; height:14px; cursor:sw-resize; }
  /* 最大化时窗口贴满工作区，不再提供自绘边缘 resize。 */
  html.win-maximized #grips { display:none; }

  @media (max-width: 380px) {
    .search kbd { display:none; }
    .search input[type=search] { padding-right:10px; }
  }

  @media (prefers-reduced-motion: reduce) {
    *, *::before, *::after { animation:none !important; transition:none !important; }
  }
</style>
</head>
<body>
<div id="app">
  <header id="hd">
    <div class="hdrow" id="listHead">
      <div class="brand">
        <span class="logo"><!--brand-logo--></span>
        <span class="brandname">XShell</span>
      </div>
      <div class="hdactions">
        <button class="pill hidden" id="btnUpdates" title="应用更新" aria-label="应用更新">
          <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
            <path d="M8 2.5v7.4M4.9 7.3 8 10.4l3.1-3.1M3 13h10" fill="none" stroke="currentColor"
                  stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
          </svg>
          <span>更新</span><span class="pilln" id="updCount">0</span>
        </button>
        <!-- 与音匣 / Windows 标题栏一致：最小化 / 最大化·还原 / 关闭。
             最小化与关闭都只把面板收进托盘，托盘图标保留；真正退出在托盘右键菜单。 -->
        <button class="winbtn" id="winMin" type="button" title="最小化（隐藏到托盘）" aria-label="最小化">
          <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><line x1="1" y1="5" x2="9" y2="5" stroke="currentColor" stroke-width="1.2"/></svg>
        </button>
        <button class="winbtn" id="winMax" type="button" title="最大化 / 还原" aria-label="最大化或还原">
          <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>
        </button>
        <button class="winbtn is-close" id="winClose" type="button" title="关闭（保留托盘图标）" aria-label="关闭">
          <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true"><line x1="1.5" y1="1.5" x2="8.5" y2="8.5" stroke="currentColor" stroke-width="1.2"/><line x1="8.5" y1="1.5" x2="1.5" y2="8.5" stroke="currentColor" stroke-width="1.2"/></svg>
        </button>
      </div>
    </div>
    <div class="hdrow subhead hidden" id="subHead">
      <button class="iconbtn backbtn" id="hdBack" title="返回" aria-label="返回">
        <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M10.5 3.5 L6 8 L10.5 12.5" fill="none" stroke="currentColor" stroke-width="1.7"
                stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
      </button>
      <div class="subtitle" id="hdTitle">XShell</div>
    </div>
    <div class="search hidden" id="searchWrap">
      <span class="sico" aria-hidden="true">
        <svg width="15" height="15" viewBox="0 0 16 16">
          <circle cx="7" cy="7" r="4.4" fill="none" stroke="currentColor" stroke-width="1.5"/>
          <path d="M10.4 10.4 L14 14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>
        </svg>
      </span>
      <input type="search" id="search" placeholder="搜索应用…" autocomplete="off" spellcheck="false" aria-label="搜索应用">
      <kbd>Ctrl F</kbd>
    </div>
  </header>
  <main id="main"></main>
  <footer>
    <span id="stats">—</span>
    <span class="spacer"></span>
    <button class="footbtn" id="btnMore" type="button" title="更多（右键也可打开菜单）">更多</button>
    <span class="ver" id="ver"></span>
  </footer>
</div>
<div id="toasts" aria-live="polite"></div>
<div id="grips"></div>

<script>
(function () {
  var state = {
    view: 'list', apps: [], current: null, manifest: null, q: '',
    reqDirs: [], update: null, side: 'bottom', theme: 'auto', size: 'standard', version: '',
    autostart: false, about: null, dlShowDone: false, showUndecl: {}, maximized: false,
    // 安装页在飞的这次 manifest 拉取；回包靠它认领，避免重叠请求串台。
    fetchReq: '',
    // 更新：单个应用（磁贴上的进度环）与批量（「更新」页）共用同一份状态。
    checking: {},        // appId -> true：这次检查还没回包
    manual: {},          // appId -> true：用户主动发起，回包后允许直接进审批页
    flash: {},           // appId -> 'ok' | 'err'：磁贴上的短暂结果
    review: {},          // appId -> { manifest, grants }：批量里待审阅的那一份
    updateFrom: '',      // '' | 'updates'：审批页是从哪个页面进来的
    batch: null          // { ids, cursor, results, running, paused }
  };
  // 磁贴结果徽标（✓ / !）的定时器按 appId 存，重渲染不会叠出多个定时器。
  var flashTimers = {};
  var $ = function (id) { return document.getElementById(id); };
  var esc = function (s) { return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
    return ({ '&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;' })[c]; }); };
  function host(cmd, args) {
    if (!window.xshellHost) { return Promise.reject({ code: 'EIO', message: '壳通道未就绪' }); }
    return window.xshellHost.call(cmd, args || {});
  }
  // 一些「尽力而为」的 UI 命令（拖动 / 改尺寸 / 收起自身）失败时不应打断交互，
  // 但也不能静默吞掉，留一条 console 记录便于现场排查。
  function softFail(e) {
    if (window.console && console.warn) {
      console.warn('[xshell]', (e && (e.message || e.code)) || e);
    }
  }

  // 版本号只由壳给（编译期从 Cargo.toml 抄来），页面不再自带字面量。
  function setVersion(v) {
    if (v) { state.version = v; }
    $('ver').textContent = state.version ? 'XShell v' + state.version : '';
  }

  // ---------- 主题 ----------
  // 不依赖 WebView2 的 set_theme 是否生效：壳把偏好推给页面，页面自己决定 data-theme。
  var mq = window.matchMedia ? window.matchMedia('(prefers-color-scheme: light)') : null;
  function applyColorScheme() {
    var effective = state.theme === 'auto'
      ? ((mq && mq.matches) ? 'light' : 'dark')
      : state.theme;
    document.documentElement.setAttribute('data-theme', effective);
  }
  if (mq) {
    if (mq.addEventListener) { mq.addEventListener('change', applyColorScheme); }
    else if (mq.addListener) { mq.addListener(applyColorScheme); }
  }
  applyColorScheme();

  // ---------- 视图切换 ----------
  function setView(v) {
    state.view = v;
    var isList = v === 'list';
    $('listHead').classList.toggle('hidden', !isList);
    $('searchWrap').classList.toggle('hidden', !isList);
    $('subHead').classList.toggle('hidden', isList);
    closeMenu();
  }

  // ---------- 列表 ----------
  // 没有 icon 的应用用「窗口」占位，而不是首字母——避免 XShell 之类的名字被误读成叉号。
  var FALLBACK_ICON =
    '<svg width="22" height="22" viewBox="0 0 24 24" aria-hidden="true">' +
    '<rect x="3" y="4" width="18" height="16" rx="3" fill="none" stroke="currentColor" stroke-width="1.6"/>' +
    '<path d="M3 9h18" fill="none" stroke="currentColor" stroke-width="1.6"/>' +
    '</svg>';
  function tileHtml(a) {
    var ico = a.icon ? '<img src="' + esc(a.icon) + '" alt="">' : FALLBACK_ICON;
    var dot = a.running ? '<span class="dot" title="运行中"></span>' : '';
    // 定时检查发现「需要重新审批」时，这里多一个强调色点（菜单 → 检查更新 打开审批页）
    var upd = a.pending_update
      ? '<span class="dot warn" title="有新版本待确认：右键 → 检查更新"></span>'
      : '';
    // 正在检查 / 刚出结果时只动图标本身：磁贴尺寸、位置、文字都不变（不推列表）。
    var working = state.checking[a.app_id] ? ' working' : '';
    var mark = state.flash[a.app_id] === 'ok'
      ? '<span class="resmark ok" aria-hidden="true">✓</span>'
      : state.flash[a.app_id] === 'err'
        ? '<span class="resmark err" aria-hidden="true">!</span>'
        : '';
    // 磁贴显示 manifest 的 short_name（没有就用全名）；全名留在 title 里。
    var label = a.label || a.name;
    return '<button class="tile' + working + '" type="button" data-id="' + esc(a.app_id) + '" title="' +
             esc(a.name) + '\n' + esc(a.origin) + '">' +
             dot + upd + '<span class="ico">' + ico + mark + '</span>' +
             '<span class="nm">' + esc(label) + '</span>' +
           '</button>';
  }
  // 待确认更新的应用数：页头入口与「更新」页共用同一个口径。
  function pendingUpdateCount() {
    var n = 0;
    for (var i = 0; i < state.apps.length; i++) { if (state.apps[i].pending_update) { n++; } }
    return n;
  }
  function paintUpdateEntry() {
    var b = $('btnUpdates');
    if (!b) { return; }
    var n = pendingUpdateCount();
    b.classList.toggle('hidden', !n);
    var c = $('updCount');
    if (c) { c.textContent = String(n); }
  }
  function visibleApps() {
    var q = state.q.trim().toLowerCase();
    if (!q) { return state.apps; }
    return state.apps.filter(function (a) {
      return (a.name || '').toLowerCase().indexOf(q) >= 0
          || (a.label || '').toLowerCase().indexOf(q) >= 0
          || (a.origin || '').toLowerCase().indexOf(q) >= 0;
    });
  }
  function renderList() {
    setView('list');
    var apps = visibleApps();
    var running = 0;
    state.apps.forEach(function (a) { if (a.running) { running++; } });
    $('stats').textContent = state.apps.length
      ? state.apps.length + ' 个应用' + (running ? ' · ' + running + ' 个运行中' : '')
      : '还没有安装应用';
    var html = '<div class="grid">';
    html += '<button class="tile add" type="button" id="addTile" title="安装应用">' +
              '<span class="ico">+</span><span class="nm">安装应用</span></button>';
    for (var i = 0; i < apps.length; i++) { html += tileHtml(apps[i]); }
    html += '</div>';
    if (!state.apps.length) {
      html += '<div class="empty"><b>欢迎使用 XShell</b><br>点击「安装应用」，用 URL 添加一个 PWA。<br>' +
              '应用只是远程页面，权限逐项审批、卸载零残留。</div>';
    } else if (!apps.length) {
      html += '<div class="empty">没有匹配「' + esc(state.q) + '」的应用</div>';
    }
    // 后台检查回包会重渲染网格：保住滚动位置与键盘焦点，避免「页面自己跳一下」。
    var keepTop = $('main').scrollTop;
    var active = document.activeElement;
    var focusId = (active && active.classList && active.classList.contains('tile'))
      ? active.getAttribute('data-id') : '';
    $('main').innerHTML = html;
    if (keepTop) { $('main').scrollTop = keepTop; }
    if (focusId) {
      var again = $('main').querySelector('.tile[data-id="' + focusId + '"]');
      if (again) { again.focus(); }
    }
    $('addTile').onclick = function () { renderInstall(); };
    paintUpdateEntry();
    var tiles = $('main').querySelectorAll('.tile[data-id]');
    for (var j = 0; j < tiles.length; j++) {
      (function (el) {
        el.onclick = function () { openApp(el.getAttribute('data-id')); };
      })(tiles[j]);
    }
  }
  function refresh() {
    return host('apps.list', {}).then(function (r) {
      state.apps = r.apps || [];
      if (state.view === 'list') { renderList(); }
      else if (state.view === 'updates') { renderUpdates(); }
      else { paintUpdateEntry(); }
    }).catch(function (e) { toastErr(e); });
  }
  function openApp(appId) {
    return host('apps.open', { app_id: appId }).then(function () {
      state.apps.forEach(function (a) { if (a.app_id === appId) { a.running = true; } });
      renderList();
    }).catch(function (e) { toastErr(e); });
  }

  // ---------- 关于 ----------
  // 品牌标与页头 logo、托盘 / exe 图标同一份设计稿（`src/icon.rs` 单源，见 `panel_html()`）。
  var BRAND_SVG = '<!--about-logo-->';

  function aboutRow(k, v) {
    var text = (v === undefined || v === null || v === '') ? '—' : String(v);
    return '<div class="kv wrap"><span class="k">' + esc(k) + '</span>' +
           '<span class="v">' + esc(text) + '</span></div>';
  }

  // 关于页的数据全部来自壳（shell.info / showAbout 推送），页面只负责排版：
  // 版本、构建、路径这些字段的口径只在一个地方（Rust）维护，JS 不参与拼装。
  function renderAbout(info) {
    info = info || {};
    state.about = info;
    var b = info.build || {};
    var name = info.name || 'XShell';
    setView('about');
    $('hdTitle').textContent = '关于 ' + name;

    var subtitle = [];
    if (info.version) { subtitle.push('v' + info.version); }
    if (b.commit) { subtitle.push(b.commit); }
    if (b.profile) { subtitle.push(b.profile); }

    var commitText = '';
    if (b.commit) {
      commitText = b.commit + '（' + (b.dirty_text || (b.dirty ? '有未提交改动' : '干净')) + '）';
    }

    $('main').innerHTML =
      '<div class="card">' +
        '<div style="display:flex;align-items:center;gap:12px">' + BRAND_SVG +
          '<div style="min-width:0">' +
            '<div style="font-size:16px;font-weight:600">' + esc(name) + '</div>' +
            '<div class="muted" style="font-size:12px">' + esc(subtitle.join(' · ')) + '</div>' +
          '</div>' +
        '</div>' +
      '</div>' +
      '<div class="section">构建信息</div>' +
      '<div class="card">' +
        aboutRow('版本', info.version) +
        aboutRow('提交', commitText) +
        aboutRow('提交日期', b.commit_date) +
        aboutRow('构建时间', b.time) +
        aboutRow('构建配置', b.profile) +
        aboutRow('目标平台', b.target) +
      '</div>' +
      '<div class="section">运行位置</div>' +
      '<div class="card">' +
        aboutRow('Data Root', info.data_root) +
        aboutRow('壳配置', info.config_path) +
        aboutRow('审计日志', info.audit_dir) +
        aboutRow('开机自启', info.autostart ? '已开启' : '未开启') +
        aboutRow('许可证', info.license) +
        aboutRow('仓库', info.repo) +
      '</div>' +
      '<div class="hint" style="margin-top:10px">报障时点「复制诊断信息」，把整段贴进 issue：' +
        '里面的 commit 能直接对上 GitHub 上的 tag 与 CI 构建记录。</div>' +
      '<div class="btnrow">' +
        '<button class="primary" id="btnCopyDiag" type="button">复制诊断信息</button>' +
        '<button id="btnOpenData" type="button">打开数据目录</button>' +
        '<button id="btnOpenRepo" type="button">打开仓库</button>' +
      '</div>';

    $('btnCopyDiag').onclick = function () { copyDiagnostics(info); };
    $('btnOpenData').onclick = function () {
      host('shell.open_data_root', {}).catch(function (e) { toastErr(e); });
    };
    $('btnOpenRepo').onclick = function () {
      host('shell.open_repo', {}).catch(function (e) { toastErr(e); });
    };
  }

  function copyDiagnostics(info) {
    var text = (info && info.diagnostics) || '';
    if (!text) { toastErr({ message: '没有可复制的诊断信息' }); return; }
    copyText(text);
  }

  // 复制：优先 clipboard API（壳已给面板打开剪贴板访问），失败退到 execCommand，
  // 都不行就把文本摊在页面上让用户手动 Ctrl+C —— 不能静默失败。
  function copyText(text) {
    var done = function () { toastInfo('诊断信息已复制'); };
    var legacy = function () {
      if (legacyCopy(text)) { done(); } else { manualCopy(text); }
    };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done).catch(legacy);
      return;
    }
    legacy();
  }
  function legacyCopy(text) {
    var ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.cssText = 'position:fixed;left:-9999px;top:0;';
    document.body.appendChild(ta);
    ta.select();
    var ok = false;
    try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
    ta.remove();
    return ok;
  }
  function manualCopy(text) {
    var box = document.createElement('textarea');
    box.value = text;
    box.setAttribute('readonly', '');
    box.style.cssText = 'width:100%;height:140px;margin:8px 0;padding:8px;' +
      'font:11px/1.5 Consolas,monospace;color:var(--fg);background:var(--bg-elev);' +
      'border:1px solid var(--line);border-radius:8px;';
    $('main').insertBefore(box, $('main').firstChild);
    box.focus();
    box.select();
    toastErr({ message: '剪贴板不可用，已展开文本，请按 Ctrl+C 复制' });
  }

  // ---------- 右键菜单 ----------
  var menuEl = null;
  var submenuEl = null;
  function closeMenu() {
    if (submenuEl) { submenuEl.remove(); submenuEl = null; }
    if (menuEl) { menuEl.remove(); menuEl = null; }
  }
  /* 菜单项支持 children：点击父项在右侧展开子菜单（不用 hover——按钮会因失焦而关掉，
   * 点击更稳，也方便自动化）。 */
  function buildMenu(items, onPick) {
    var m = document.createElement('div');
    m.className = 'menu';
    m.setAttribute('role', 'menu');
    items.forEach(function (it) {
      if (it.sep) {
        var s = document.createElement('div'); s.className = 'sep'; m.appendChild(s); return;
      }
      if (it.header) {
        var h = document.createElement('div'); h.className = 'mi header'; h.textContent = it.label;
        m.appendChild(h); return;
      }
      var d = document.createElement('div');
      var hasSub = !!(it.children && it.children.length);
      d.className = 'mi' + (it.danger ? ' danger' : '') + (hasSub ? ' has-sub' : '');
      d.setAttribute('role', 'menuitem');
      var check = it.checked ? '<span class="check">✓</span>' : '<span class="check"></span>';
      d.innerHTML = check + (it.icon ? '<span class="mico">' + it.icon + '</span>' : '') +
                    '<span>' + esc(it.label) + '</span>' +
                    (hasSub ? '<span class="chev">›</span>' : '');
      if (hasSub) {
        d.classList.add('open');
        d.onmouseenter = function () {
          var all = document.querySelectorAll('.menu .mi.open');
          for (var q = 0; q < all.length; q++) { all[q].classList.remove('open'); }
          d.classList.add('open');
          openSubmenu(it.children, d);
        };
      }
      d.onclick = function (ev) {
        ev.stopPropagation();
        if (hasSub) {
          // 再点一次父项 = 收起子菜单（不再引用 openMenu 的 x/y，避免越界作用域）
          if (submenuEl && d.classList.contains('open')) {
            submenuEl.remove(); submenuEl = null; d.classList.remove('open');
            return;
          }
          openSubmenu(it.children, d);
          return;
        }
        closeMenu();
        if (it.action) { it.action(); }
      };
      m.appendChild(d);
    });
    return m;
  }
  function openSubmenu(items, anchor) {
    if (submenuEl) { submenuEl.remove(); submenuEl = null; }
    var sub = buildMenu(items);
    sub.classList.add('sub');
    document.body.appendChild(sub);
    var ar = anchor.getBoundingClientRect();
    var sr = sub.getBoundingClientRect();
    var left = ar.right + 2;
    if (left + sr.width > window.innerWidth - 8) { left = ar.left - sr.width - 2; }
    if (left < 8) { left = 8; }
    var top = Math.max(8, Math.min(ar.top, window.innerHeight - sr.height - 8));
    sub.style.left = left + 'px';
    sub.style.top = top + 'px';
    submenuEl = sub;
  }
  function openMenu(items, x, y) {
    closeMenu();
    var m = buildMenu(items);
    document.body.appendChild(m);
    var r = m.getBoundingClientRect();
    var px = Math.max(8, Math.min(x, window.innerWidth - r.width - 8));
    var py = Math.max(8, Math.min(y, window.innerHeight - r.height - 8));
    m.style.left = px + 'px';
    m.style.top = py + 'px';
    menuEl = m;
  }
  // 卸载：只删"应用本身"（安装记录 / 权限 / 窗口位置 / 图标）。配置信息与应用数据
  // 默认保留，重装同一个应用后可以接着用；要删必须在这里显式勾选（§4.3）。
  function openUninstallDialog(appId) {
    closeMenu();
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    var mask = document.createElement('div');
    mask.className = 'modal-mask';
    mask.innerHTML =
      '<div class="modal" role="dialog" aria-modal="true" aria-labelledby="uninstall-title">' +
        '<h3 id="uninstall-title">卸载「' + esc(a.name || appId) + '」</h3>' +
        '<p class="modal-desc">只删掉应用本身（安装记录、权限、窗口位置、图标）。' +
          '配置信息与应用数据默认<b>保留</b>，以后重装同一个应用可以直接接着用。</p>' +
        '<label class="opt"><input type="checkbox" data-opt="config">' +
          '<span><b>同时删除配置信息</b>' +
          '<em>应用在本机存储里的偏好（主题、上次打开的页面、登录状态等）。删掉后重装回到默认设置。</em></span></label>' +
        '<label class="opt"><input type="checkbox" data-opt="data">' +
          '<span><b>同时删除应用数据</b>' +
          '<em>应用写进数据目录的文件（曲库、文档、缓存、已装插件）。删除后不可恢复。</em></span></label>' +
        '<div class="row">' +
          '<button type="button" class="btn" data-act="cancel">取消</button>' +
          '<button type="button" class="btn danger" data-act="go">卸载</button>' +
        '</div>' +
      '</div>';
    function close() { mask.remove(); document.removeEventListener('keydown', onKey); }
    function onKey(ev) { if (ev.key === 'Escape') { close(); } }
    mask.addEventListener('click', function (ev) {
      if (ev.target === mask) { close(); return; }
      var act = ev.target.closest && ev.target.closest('[data-act]');
      if (!act) return;
      if (act.dataset.act === 'cancel') { close(); return; }
      var purgeConfig = !!mask.querySelector('[data-opt="config"]').checked;
      var purgeData = !!mask.querySelector('[data-opt="data"]').checked;
      close();
      host('apps.uninstall', {
        app_id: appId, purge_config: purgeConfig, purge_data: purgeData
      }).then(function (r) {
        var kept = [];
        if (r && r.kept_config) kept.push('配置');
        if (r && r.kept_data) kept.push('数据');
        toastInfo(kept.length ? ('已卸载，' + kept.join('与') + '已保留') : '已卸载（配置与数据已删除）');
        refresh();
      }).catch(function (e) { toastErr(e); });
    });
    document.addEventListener('keydown', onKey);
    document.body.appendChild(mask);
    var first = mask.querySelector('[data-opt="config"]');
    if (first) first.focus();
  }
  function showAppMenu(x, y, appId) {
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    // 右键只留三项：其余动作都在「应用详情…」页里（长菜单/子菜单都不舒服，2026-12-06 反馈）。
    var items = [
      { label: '打开', action: function () { openApp(appId); } },
      (a.svc_count || 0) > 0
        ? { label: '插件…', action: function () { openServicesDialog(appId); } }
        : null,
      { label: '应用详情…', action: function () { renderApp(appId); } }
    ].filter(Boolean);
    openMenu(items, x, y);
  }
  // 壳菜单「插件…」的子项：只列声明了本机插件的应用，点开就是那个应用的插件弹窗。
  function pluginMenuItems() {
    var withSvc = (state.apps || []).filter(function (a) { return (a.svc_count || 0) > 0; });
    if (!withSvc.length) {
      return [{ label: '（没有应用声明本机插件）', action: null }];
    }
    return withSvc.map(function (a) {
      return {
        label: (a.name || a.app_id) + (a.running ? '' : '（未运行）'),
        action: function () { openServicesDialog(a.app_id); }
      };
    });
  }
  function showShellMenu(x, y) {
    var size = function (preset) {
      return function () { host('panel.set_size', { preset: preset }).catch(function (e) { toastErr(e); }); };
    };
    var theme = function (t) {
      return function () {
        host('panel.set_theme', { theme: t }).then(function () {
          state.theme = t;
          toastInfo('主题已切换：' + ({ auto:'跟随系统', dark:'深色', light:'浅色' })[t]);
        }).catch(function (e) { toastErr(e); });
      };
    };
    openMenu([
      { label: '刷新', action: refresh },
      { label: '全部更新…', action: function () { renderUpdates(); } },
      { label: '其他数据…', action: function () { renderOrphans(); } },
      { label: '安装应用…', action: renderInstall },
      { sep: true },
      { label: '插件…', action: renderPlugins },
      { label: '凭据档案…', action: renderSecrets },
      { label: '设置…', action: renderSettings }
    ], x, y);
  }
  // ---------- v0.8：插件（本机扩展）管理面 ----------
  var AUTH_LABEL = { shell: '壳会话（免密）', none: '无（旧协议）' };
  function svcBadge(s) {
    if (!s.installed) return '<span class="badge">未安装</span>';
    if (s.running) return '<span class="badge ok">运行中</span>';
    if (s.last_error) return '<span class="badge" style="color:#d9534f">启动失败</span>';
    return '<span class="badge">未运行</span>';
  }
  // 面板「插件…」：状态 + 启停/重启 + 失败原因 + 数据目录 + 凭据绑定。
  // 页面坏了也能从这里止损——这是 A 阶段的核心价值。
  function openServicesDialog(appId) {
    closeMenu();
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    Promise.all([host('apps.svc_state', { app_id: appId }), host('secrets.list', {})])
      .then(function (rr) {
        var r = rr[0] || {};
        var profiles = (rr[1] && rr[1].profiles) || [];
        var svcs = r.services || [];
        var body = '';
        if (!svcs.length) {
          body = '<p class="modal-desc">这个应用没有声明本机插件。</p>';
        }
        for (var i = 0; i < svcs.length; i++) {
          var s = svcs[i];
          body += '<div class="card"><div class="perm"><div class="grow">' +
            '<div class="pname">' + esc(s.name || s.id) + ' <span class="muted">(' + esc(s.id) + ')</span>' +
              svcBadge(s) + '</div>' +
            '<div class="pdesc">鉴权：' + esc(AUTH_LABEL[s.auth] || s.auth) +
              ' · ' + (s.approved ? '已确认参数' : '未确认参数') + '</div>' +
            (s.last_error ? '<div class="pdesc" style="color:var(--danger)">最近失败：' + esc(s.last_error.message) + '</div>' : '') +
          '</div><div class="ops">' +
            '<button class="ghost" data-svc="' + esc(s.id) + '" data-act="start">启动</button>' +
            '<button class="ghost" data-svc="' + esc(s.id) + '" data-act="restart">重启</button>' +
            '<button class="ghost" data-svc="' + esc(s.id) + '" data-act="stop">停止</button>' +
            '<button class="ghost" data-svc="' + esc(s.id) + '" data-act="forget">清除确认</button>' +
          '</div></div>';
          var purposes = s.purposes || [];
          for (var q = 0; q < purposes.length; q++) {
            var pur = purposes[q];
            if (pur.gateway) {
              body += '<div class="perm" style="border-bottom:none"><div class="grow">' +
                '<div class="pdesc">凭据用途 <b>' + esc(pur.purpose) + '</b> → 壳 COS 网关</div>' +
                '<div class="pdesc">使用壳的默认 COS 连接；密钥只在壳里，不再交给这个插件。</div>' +
              '</div></div>';
              continue;
            }
            var opts = '<option value="">（未选择）</option>';
            for (var k = 0; k < profiles.length; k++) {
              var pf = profiles[k];
              var allowed = (pf.allowed_apps || []).indexOf(appId) >= 0;
              if (!allowed && pur.profile !== pf.id) { continue; }
              opts += '<option value="' + esc(pf.id) + '"' + (pur.profile === pf.id ? ' selected' : '') + '>' +
                esc(pf.id) + (allowed ? '' : '（未授权）') + '</option>';
            }
            body += '<div class="perm" style="border-bottom:none"><div class="grow">' +
              '<div class="pdesc">凭据用途 <b>' + esc(pur.purpose) + '</b> → 注入 ' +
                esc((pur.env || []).map(function (e) { return e[1]; }).join(', ')) + '</div>' +
            '</div><div class="ops">' +
              '<select data-bind="' + esc(pur.purpose) + '">' + opts + '</select>' +
              '<button class="ghost" data-svc="' + esc(s.id) + '" data-act="bind" data-purpose="' + esc(pur.purpose) + '">保存</button>' +
            '</div></div>';
          }
          body += '</div>';
        }
        body += '<p class="modal-desc">凭据档案只在壳里登记一次，应用只引用 id；密钥永不显示、不落盘。' +
          '<a href="#" data-act="secrets">管理凭据档案…</a></p>';
        var mask = document.createElement('div');
        mask.className = 'modal-mask';
        mask.innerHTML = '<div class="modal" role="dialog" aria-modal="true" style="width:600px;max-width:calc(100vw - 40px)">' +
          '<h3>插件 · ' + esc(a.name || appId) + '</h3>' + body +
          '<div class="row"><button type="button" class="btn" data-act="cancel">关闭</button></div></div>';
        function close() { mask.remove(); document.removeEventListener('keydown', onKey); }
        function onKey(ev) { if (ev.key === 'Escape') { close(); } }
        mask.addEventListener('click', function (ev) {
          if (ev.target === mask) { close(); return; }
          var el = ev.target.closest && ev.target.closest('[data-act]');
          if (!el) { return; }
          var act = el.getAttribute('data-act');
          if (act === 'cancel') { close(); return; }
          if (act === 'secrets') { close(); renderSecrets(); return; }
          var sid = el.getAttribute('data-svc');
          if (act === 'bind') {
            var purpose = el.getAttribute('data-purpose');
            var sel = mask.querySelector('select[data-bind="' + purpose + '"]');
            var prof = sel ? sel.value : '';
            var call = prof
              ? host('secrets.bind', { app_id: appId, purpose: purpose, profile: prof })
              : host('secrets.unbind', { app_id: appId, purpose: purpose });
            call.then(function () { toastInfo('已保存凭据绑定'); }).catch(function (e) { toastErr(e); });
            return;
          }
          var cmd = {
            start: 'apps.svc_start', restart: 'apps.svc_restart',
            stop: 'apps.svc_stop', forget: 'apps.svc_forget'
          }[act];
          if (!cmd) { return; }
          host(cmd, { app_id: appId, id: sid }).then(function () {
            var label = { start: '启动', restart: '重启', stop: '停止', forget: '清除确认' }[act];
            toastInfo('已请求：' + label);
            setTimeout(function () {
              host('apps.svc_state', { app_id: appId }).then(function () {
                close();
                openServicesDialog(appId);
              }).catch(function () {});
            }, 1600);
          }).catch(function (e) { toastErr(e); });
        });
        document.addEventListener('keydown', onKey);
        document.body.appendChild(mask);
      })
      .catch(function (e) { toastErr(e); });
  }

  // App 详情「存储…」：默认继承壳默认连接；需要时只覆盖连接 id。
  function openStorageDialog(appId) {
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    host('storage.override.get', { app_id: appId }).then(function (r) {
      r = r || {};
      var connections = r.connections || [];
      var defaultId = r.defaultConnection || '';
      var current = (r.override && r.override.connection_id) || '';
      var opts = '<option value="">继承默认连接' +
        (defaultId ? '（' + esc(defaultId) + '）' : '（未设置）') + '</option>';
      for (var i = 0; i < connections.length; i++) {
        var c = connections[i];
        if (c.id === defaultId) { continue; }
        opts += '<option value="' + esc(c.id) + '"' +
          (c.id === current ? ' selected' : '') + '>' +
          esc(c.id) + ' · ' + esc(c.bucket || '') + ' · ' + esc(c.region || '') + '</option>';
      }
      var legacy = r.legacy;
      var body = '<p class="modal-desc">默认继承壳的 COS 默认连接；只有这个 App 需要不同桶时，' +
        '才在这里指定另一个连接。权限仍由 storage 权限与壳统一控制。</p>';
      if (legacy) {
        body += '<p class="modal-desc">当前有一条旧版绑定（' + esc(legacy.profile_id || '') +
          ' · ' + esc(legacy.bucket || '') + ' · ' + esc(legacy.region || '') +
          '）。保存后会改为连接覆盖或继承默认连接。</p>';
      }
      if (!connections.length) {
        body += '<p class="modal-desc">还没有可用的壳 COS 连接；先到「COS 插件」页登记连接。</p>';
      }
      body += '<label class="field"><span>存储连接</span><select id="storageOverrideSel">' +
        opts + '</select></label>';
      var mask = document.createElement('div');
      mask.className = 'modal-mask';
      mask.innerHTML = '<div class="modal" role="dialog" aria-modal="true" style="width:560px;max-width:calc(100vw - 40px)">' +
        '<h3>存储 · ' + esc(a.name || appId) + '</h3>' + body +
        '<div class="row"><button type="button" class="btn" data-act="cancel">取消</button>' +
        '<button type="button" class="btn primary" data-act="save">保存</button></div></div>';
      function close() { mask.remove(); document.removeEventListener('keydown', onKey); }
      function onKey(ev) { if (ev.key === 'Escape') { close(); } }
      mask.addEventListener('click', function (ev) {
        if (ev.target === mask) { close(); return; }
        var el = ev.target.closest && ev.target.closest('[data-act]');
        if (!el) { return; }
        var act = el.getAttribute('data-act');
        if (act === 'cancel') { close(); return; }
        if (act !== 'save') { return; }
        var sel = mask.querySelector('#storageOverrideSel');
        host('storage.override.save', {
          app_id: appId,
          connection_id: sel ? sel.value : ''
        }).then(function () {
          close();
          toastInfo('已保存应用存储设置');
        }).catch(function (e) { toastErr(e); });
      });
      document.addEventListener('keydown', onKey);
      document.body.appendChild(mask);
    }).catch(function (e) { toastErr(e); });
  }

  // ---------- 应用详情页（替代长右键菜单） ----------
  function renderApp(appId) {
    setView('app');
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    $('hdTitle').textContent = a.label || a.name || '应用';
    var hasSvc = (a.svc_count || 0) > 0;
    var html = '<div class="card updsum"><div class="grow">' +
      '<div class="pname">' + esc(a.name || appId) + '</div>' +
      '<div class="pdesc">' + esc(a.origin || '') + '</div>' +
      '<div class="pdesc">' + (a.running ? '运行中' : '未运行') +
        ' · 权限 ' + (a.granted_count || 0) + '/' + (a.declared_count || 0) +
        ' · 专有插件 ' + (a.svc_count || 0) + '</div>' +
      '</div><div class="ops">' +
        '<button data-app-act="open">打开</button>' +
      '</div></div>' +
      '<div class="card"><div class="perm"><div class="grow"><div class="pname">操作</div>' +
        '<div class="pdesc">插件的启停与凭据绑定在「插件…」里；COS 连接覆盖在「存储…」里。</div></div>' +
        '<div class="ops">' +
          (hasSvc ? '<button class="ghost" data-app-act="plugins">插件…</button>' : '') +
          '<button class="ghost" data-app-act="storage">存储…</button>' +
          '<button class="ghost" data-app-act="perms">权限与目录</button>' +
          '<button class="ghost" data-app-act="update">检查更新</button>' +
          (a.running ? '<button class="ghost" data-app-act="stop">结束运行</button>' : '') +
          '<button class="danger" data-app-act="uninstall">卸载…</button>' +
        '</div></div></div>';
    $('main').innerHTML = html;
    var btns = $('main').querySelectorAll('button[data-app-act]');
    for (var i = 0; i < btns.length; i++) {
      (function (el) {
        el.onclick = function () {
          var act = el.getAttribute('data-app-act');
          if (act === 'open') { openApp(appId); return; }
          if (act === 'plugins') { openServicesDialog(appId); return; }
          if (act === 'storage') { openStorageDialog(appId); return; }
          if (act === 'perms') { renderPerms(appId); return; }
          if (act === 'uninstall') { openUninstallDialog(appId); return; }
          if (act === 'update') { checkApp(appId, {}); return; }
          if (act === 'stop') {
            host('apps.stop', { app_id: appId }).then(function () {
              toastInfo('已结束运行');
              refresh();
              renderApp(appId);
            }).catch(function (e) { toastErr(e); });
          }
        };
      })(btns[i]);
    }
  }

  // ---------- 设置页（主题 / 尺寸 / 自启 / 数据目录 / 关于 / 退出） ----------
  function renderSettings() {
    setView('settings');
    $('hdTitle').textContent = '设置';
    var themes = [['auto', '跟随系统'], ['dark', '深色'], ['light', '浅色']];
    var sizes = [['compact', '紧凑'], ['standard', '标准'], ['wide', '宽敞']];
    function picker(kind, list, current, attr) {
      var out = '<div class="ops">';
      for (var i = 0; i < list.length; i++) {
        var on = list[i][0] === current;
        out += '<button class="' + (on ? '' : 'ghost') + '" data-' + attr + '="' + list[i][0] + '">' +
          esc(list[i][1]) + '</button>';
      }
      return out + '</div>';
    }
    var html = '<div class="card"><div class="perm"><div class="grow">' +
        '<div class="pname">主题</div><div class="pdesc">面板配色，跟随系统时随 Windows 明暗切换。</div></div>' +
        picker('theme', themes, state.theme, 'theme') + '</div>' +
      '<div class="perm"><div class="grow">' +
        '<div class="pname">面板尺寸</div><div class="pdesc">每次打开托盘面板的大小。</div></div>' +
        picker('size', sizes, state.size, 'size') + '</div>' +
      '<div class="perm"><div class="grow">' +
        '<div class="pname">开机自动启动</div><div class="pdesc">登录后自动常驻托盘。</div></div>' +
        '<div class="ops"><button class="' + (state.autostart ? '' : 'ghost') + '" data-set="autostart">' +
          (state.autostart ? '已开启' : '已关闭') + '</button></div></div>' +
      '</div>' +
      '<div class="card"><div class="perm"><div class="grow">' +
        '<div class="pname">其他</div><div class="pdesc">数据目录里是应用数据、插件程序与审计日志。</div></div>' +
        '<div class="ops">' +
          '<button class="ghost" data-set="data">打开数据目录</button>' +
          '<button class="ghost" data-set="about">关于 XShell</button>' +
          '<button class="danger" data-set="quit">退出 XShell</button>' +
        '</div></div></div>';
    $('main').innerHTML = html;
    var btns = $('main').querySelectorAll('button[data-theme],button[data-size],button[data-set]');
    for (var i = 0; i < btns.length; i++) {
      (function (el) {
        el.onclick = function () {
          var t = el.getAttribute('data-theme');
          var s = el.getAttribute('data-size');
          var d = el.getAttribute('data-set');
          if (t) {
            host('panel.set_theme', { theme: t }).then(function () {
              state.theme = t; renderSettings();
            }).catch(function (e) { toastErr(e); });
            return;
          }
          if (s) {
            host('panel.set_size', { preset: s }).then(function () {
              state.size = s; renderSettings();
            }).catch(function (e) { toastErr(e); });
            return;
          }
          if (d === 'autostart') { setAutostart(!state.autostart).then(renderSettings); return; }
          if (d === 'data') { host('shell.open_data_root', {}).catch(function (e) { toastErr(e); }); return; }
          if (d === 'about') { host('shell.about', {}).catch(function (e) { toastErr(e); }); return; }
          if (d === 'quit') { host('shell.quit', {}).catch(function (e) { toastErr(e); }); }
        };
      })(btns[i]);
    }
  }
  // ---------- v0.8.4：插件设置页（一级入口，面板菜单「插件…」直达） ----------
  // 一页看全：每个应用的本机插件、状态、最近失败原因、启停/重启、凭据绑定、数据目录。
  function renderPlugins() {
    setView('plugins');
    $('hdTitle').textContent = '插件';
    Promise.all([host('apps.svc_all', {}), host('secrets.list', {}), host('builtins.list', {})])
      .then(function (rr) {
        var plugins = (rr[0] && rr[0].plugins) || [];
        var profiles = (rr[1] && rr[1].profiles) || [];
        var builtins = (rr[2] && rr[2].builtins) || [];
        var html = '<div class="section">壳内置插件</div>';
        for (var b0 = 0; b0 < builtins.length; b0++) {
          var b = builtins[b0];
          var bExtra = '';
          if (b.id === 'credentials') {
            bExtra = '<button class="ghost" id="plSecrets">凭据档案…</button>';
          } else if (b.id === 'cos') {
            bExtra = '<button class="ghost" data-builtin="cos">配置…</button>';
          }
          html += '<div class="card"><div class="perm"><div class="grow">' +
            '<div class="pname">' + esc(b.name || b.id) + ' <span class="muted">(' + esc(b.id) + ')</span>' +
              '<span class="badge' + (b.enabled ? ' ok' : '') + '">' +
              (b.enabled ? '已启用' : '未启用') + '</span></div>' +
            '<div class="pdesc">' + esc(b.detail || '') + '</div>' +
            '</div><div class="ops">' + bExtra + '</div></div></div>';
        }
        var shared = (rr[0] && rr[0].shared_plugins) || [];
        html += '<div class="section">共享插件（装一次，所有应用可用）</div>';
        if (!shared.length) {
          html += '<div class="empty">没有共享插件</div>';
        } else {
          for (var sh = 0; sh < shared.length; sh++) {
            var sp = shared[sh];
            html += '<div class="card"><div class="perm"><div class="grow">' +
              '<div class="pname">' + esc(sp.name || sp.id) + ' <span class="muted">(' + esc(sp.id) + ')</span>' +
              '<span class="badge' + (sp.unofficial ? '' : ' ok') + '">' +
              (sp.unofficial ? '自用·未授权' : '共享') + '</span></div>' +
              '<div class="pdesc">版本 ' + esc(sp.version || '?') +
                (sp.service_id ? ' · 本机进程：' + esc(sp.service_id) : '') +
                ' · 配置仍按应用隔离；不属于任何单个应用。</div>' +
              '</div></div></div>';
          }
        }
        html += '<div class="section">专有插件（带本机进程）</div>' +
          '<div class="pdesc" style="margin:0 2px 8px">应用自带的本机进程由壳托管：' +
          '密钥由壳按「凭据档案」注入，页面看不到值。</div>';
        if (!plugins.length) {
          html += '<div class="empty"><b>还没有应用声明本机插件</b><br>' +
            '应用在 manifest 里声明 x_shell.svc 之后会出现在这里。</div>';
        }
        for (var i = 0; i < plugins.length; i++) {
          var s = plugins[i];
          var refs = (s.purposes || []);
          html += '<div class="card"><div class="perm"><div class="grow">' +
            '<div class="pname">' + esc(s.name || s.id) + ' <span class="muted">(' + esc(s.id) + ')</span>' +
              svcBadge(s) + '</div>' +
            '<div class="pdesc">来自应用 ' + esc(s.app_name || s.app_id) +
              ' · 鉴权：' + esc(AUTH_LABEL[s.auth] || s.auth) +
              ' · ' + (s.approved ? '已确认参数' : '未确认参数') + '</div>' +
            (s.last_error ? '<div class="pdesc" style="color:var(--danger)">最近失败：' +
              esc(s.last_error.message) + '</div>' : '') +
          '</div><div class="ops">' +
            '<button class="ghost" data-pl="' + esc(s.app_id) + '|' + esc(s.id) + '" data-act="start">启动</button>' +
            '<button class="ghost" data-pl="' + esc(s.app_id) + '|' + esc(s.id) + '" data-act="restart">重启</button>' +
            '<button class="ghost" data-pl="' + esc(s.app_id) + '|' + esc(s.id) + '" data-act="stop">停止</button>' +
            '<button class="ghost" data-pl="' + esc(s.app_id) + '|' + esc(s.id) + '" data-act="data">数据目录</button>' +
          '</div></div>';
          for (var q = 0; q < refs.length; q++) {
            var pur = refs[q];
            if (pur.gateway) {
              html += '<div class="perm" style="border-bottom:none"><div class="grow">' +
                '<div class="pdesc">凭据用途 <b>' + esc(pur.purpose) + '</b> → 壳 COS 网关</div>' +
                '<div class="pdesc">使用壳的默认 COS 连接；密钥只在壳里。</div>' +
              '</div></div>';
              continue;
            }
            var opts = '<option value="">（未选择）</option>';
            for (var k = 0; k < profiles.length; k++) {
              var pf = profiles[k];
              var allowed = (pf.allowed_apps || []).indexOf(s.app_id) >= 0;
              if (!allowed && pur.profile !== pf.id) { continue; }
              opts += '<option value="' + esc(pf.id) + '"' +
                (pur.profile === pf.id ? ' selected' : '') + '>' + esc(pf.id) +
                (allowed ? '' : '（未授权）') + '</option>';
            }
            html += '<div class="perm" style="border-bottom:none"><div class="grow">' +
              '<div class="pdesc">凭据用途 <b>' + esc(pur.purpose) + '</b> → 注入 ' +
                esc((pur.env || []).map(function (e) { return e[1]; }).join(', ')) + '</div>' +
            '</div><div class="ops">' +
              '<select data-pl-bind="' + esc(s.app_id) + '|' + esc(s.id) + '|' + esc(pur.purpose) + '">' +
                opts + '</select>' +
              '<button class="ghost" data-pl-bind-save="' + esc(s.app_id) + '|' + esc(s.id) + '|' +
                esc(pur.purpose) + '">保存</button>' +
            '</div></div>';
          }
          html += '</div>';
        }
        $('main').innerHTML = html;
        if ($('plSecrets')) { $('plSecrets').onclick = renderSecrets; }
        var bbtns = $('main').querySelectorAll('button[data-builtin]');
        for (var b2 = 0; b2 < bbtns.length; b2++) {
          (function (el) {
            el.onclick = function () {
              if (el.getAttribute('data-builtin') === 'cos') { renderCos(); }
            };
          })(bbtns[b2]);
        }
        var btns = $('main').querySelectorAll('button[data-pl]');
        for (var b = 0; b < btns.length; b++) {
          (function (el) {
            el.onclick = function () {
              var parts = el.getAttribute('data-pl').split('|');
              var act = el.getAttribute('data-act');
              if (act === 'data') {
                host('apps.svc_open_data', { app_id: parts[0] })
                  .catch(function (e) { toastErr(e); });
                return;
              }
              var cmd = { start: 'apps.svc_start', restart: 'apps.svc_restart', stop: 'apps.svc_stop' }[act];
              host(cmd, { app_id: parts[0], id: parts[1] }).then(function () {
                setTimeout(renderPlugins, 1800);
              }).catch(function (e) { toastErr(e); });
            };
          })(btns[b]);
        }
        var saves = $('main').querySelectorAll('button[data-pl-bind-save]');
        for (var s2 = 0; s2 < saves.length; s2++) {
          (function (el) {
            el.onclick = function () {
              var parts = el.getAttribute('data-pl-bind-save').split('|');
              var sel = $('main').querySelector('select[data-pl-bind="' + parts.join('|') + '"]');
              var prof = sel ? sel.value : '';
              var call = prof
                ? host('secrets.bind', { app_id: parts[0], purpose: parts[2], profile: prof })
                : host('secrets.unbind', { app_id: parts[0], purpose: parts[2] });
              call.then(function () {
                toastInfo('已保存凭据绑定');
                setTimeout(renderPlugins, 600);
              }).catch(function (e) { toastErr(e); });
            };
          })(saves[s2]);
        }
      })
      .catch(function (e) { toastErr(e); });
  }
  // ---------- v0.9：壳内置 COS（壳自身备份 + 每 App 绑定） ----------
  function backupPreviewText(id, p) {
    function flat(v) {
      return String(v == null ? '' : v).replace(/[\u0000-\u001f\u007f]/g, ' ');
    }
    function status(x) {
      if (!x || x.willRestore !== false) return '';
      return '（跳过：' + flat(x.reason || '需重新确认') + '）';
    }
    var lines = [
      '备份 ' + flat(id),
      '类型：' + (p.kind === 'auto' ? '自动' : (p.kind === 'safety' ? '恢复前' : '手动')),
      '来源签名：' + (p.signed ? '有效' : (p.signatureLegacy ? '缺失（旧快照）' : '缺失（新格式快照，拒绝恢复）')),
      '壳版本：' + flat(p.shellVersion || '?') + ' · 设备：' + flat(p.device || '?'),
      'App：' + (p.apps || 0) + ' · 配置文件：' + ((p.configFiles || []).length),
      '内置插件配置：' + flat((((p.builtinConfigs || []).map(function (b) { return b.id; }).join('、')) || '无')) + '（仅记录，不自动恢复）',
      '权限：' + (p.permGrants || 0) + ' · 服务审批：' + (p.svcApprovals || 0) + '（不自动恢复）',
      '缺失 App：' + ((p.missingApps || []).length || 0),
      '缺失凭据档案：' + ((p.missingProfiles || []).length || 0),
      '正在运行、恢复前需要先退出的 App：' + (((p.runningApps || p.runningConfigApps || []).length) || 0)
    ];
    function addList(title, items, fmt) {
      if (!items || !items.length) return;
      lines.push(title + '：');
      for (var i = 0; i < items.length; i++) {
        lines.push('  ' + flat(fmt(items[i])) + status(items[i]));
      }
    }
    addList('权限项', p.permGrantItems, function (x) { return x.app_id + ' / ' + x.perm; });
    addList('网络主机', p.netHostItems, function (x) {
      return x.app_id + ' / ' + x.scheme + '://' + x.host + ':' + x.port;
    });
    addList('下载类型', p.netTypeItems, function (x) { return x.app_id + ' / ' + x.kind; });
    addList('凭据引用', p.svcSecretItems, function (x) {
      return x.app_id + ' / ' + x.purpose + ' → ' + x.profile_id;
    });
    addList('存储绑定', p.storageBindingItems, function (x) {
      return x.app_id + ' / ' + x.bucket + ' · ' + x.region + '（档案 ' + x.profile_id + (x.enabled ? '' : '，停用') + '）';
    });
    addList('存储连接覆盖', p.storageOverrideItems, function (x) {
      return x.app_id + ' → ' + x.connection_id + (x.enabled ? '' : '（停用）');
    });
    addList('缺失 App（其权限/网络/窗口等元数据不会恢复）', p.missingApps, function (x) {
      return x.app_id + ' / ' + x.name;
    });
    addList('缺失插件（不会自动安装）', p.missingPlugins, function (x) {
      return (x.scope === 'shared' ? '共享插件' :
        (x.scope === 'builtin' ? '壳内置插件' :
          (x.scope === 'l1' ? 'L1 内置插件' : '应用私有插件'))) +
        ' / ' + x.id + (x.app_id ? ' / ' + x.app_id : '') +
        (x.backupVersion ? ' / ' + x.backupVersion : '');
    });
    addList('插件版本与本机不一致（不会自动切换）', p.pluginVersionDiffs, function (x) {
      return x.id + ' / 备份 ' + (x.backupVersion || '?') + ' / 本机 ' + (x.localVersion || '?');
    });
    addList('窗口偏好', p.windowPrefItems, function (x) {
      return x.app_id + ' / ' + x.width + '×' + x.height +
        (x.topmost ? ' / 置顶' : '') + (x.frameless ? ' / 无边框' : '');
    });
    addList('浮层偏好', p.overlayPrefItems, function (x) {
      return x.app_id + ' / ' + x.name + ' / ' + x.width + '×' + x.height +
        (x.topmost ? ' / 置顶' : '') + (x.visible ? ' / 显示' : ' / 隐藏');
    });
    addList('快捷键', p.hotkeyItems, function (x) {
      return x.app_id + ' / ' + x.accelerator + ' → ' + x.action + (x.enabled ? '' : '（停用）');
    });
    if (p.shellConfig) {
      var sc = p.shellConfig;
      var sp = sc.panel || {};
      lines.push('壳设置：面板 ' + (sp.width || '?') + '×' + (sp.height || '?') +
        ' · 主题 ' + flat(sp.theme || '?') + ' · 开机自启 ' + (sc.autostart ? '开' : '关'));
    }
    addList('凭据档案元数据（新增档案不恢复 allowed_apps）', p.profileItems, function (x) {
      var after = x.allowed_apps_after_restore || [];
      return x.id + '（access=' + (x.access_target || '-') +
        (x.secret_target ? '，secret=' + x.secret_target : '') +
        '；备份允许: ' + ((x.allowed_apps || []).join('、') || '无') +
        '；恢复后允许: ' + (after.join('、') || '无') + '）' +
        (x.readable ? '' : '（本机值不可读或需重新登记）');
    });
    addList('本机已有且与备份不同的档案（保留本机）', p.profileConflicts, function (x) { return x.id; });
    addList('未恢复的凭据档案', p.profileInvalid, function (x) {
      return x.id + ' / ' + (x.reason || '');
    });
    addList('服务批准（仅显示，不会自动恢复）', p.svcApprovalItems, function (x) {
      return x.app_id + ' / ' + x.service_id;
    });
    addList('插件数据（仅包含声明 backup.data 的插件）', p.pluginDataItems, function (x) {
      return x.app_id + ' / ' + x.plugin_id + ' / ' + x.mode +
        ' / ' + (x.files || 0) + ' 个文件 / ' + (x.bytes || 0) + ' 字节' +
        (x.appInstalled ? '' : '（App 未安装，会预置到数据目录）');
    });
    if ((p.configWarnings || []).length) { lines.push('备份警告：' + p.configWarnings.length + ' 条'); }
    var cf = p.configFiles || [];
    if (cf.length) {
      lines.push('将恢复的配置：');
      for (var ci = 0; ci < cf.length && ci < 12; ci++) {
        lines.push('  ' + flat(cf[ci].app_id) + ' / ' + flat(cf[ci].rel));
      }
      if (cf.length > 12) { lines.push('  … 共 ' + cf.length + ' 个'); }
    }
    lines.push('');
    lines.push(flat(p.note || ''));
    return lines.join('\n');
  }

  function renderCos() {
    setView('cos');
    $('hdTitle').textContent = '腾讯云 COS';
    host('cos.state', {}).then(function (r) {
      var cfg = (r && r.config) || {};
      var cosConnections = cfg.connections || [];
      var profiles = (r && r.profiles) || [];
      var backupPrefs = (r && r.backup) || {};
      var backupLastError = (r && r.backupLastError) || '';
      var backupSyncError = (r && r.backupSyncError) || '';
      var html = '<div class="section">壳自身使用</div>' +
        '<div class="card"><div class="perm"><div class="grow">' +
        '<div class="pname">备份用的桶</div>' +
        '<div class="pdesc">壳把元数据与 App 配置备份到 xshell/backups/。可直接复用已有 COS 档案和桶；' +
        '这会让授权给 App 的档案/服务也能访问备份，隔离性低于专用档案，请确认信任该 App。</div>' +
        '</div></div>' +
        '<label class="field"><span>启用壳内置 COS</span>' +
        '<input type="checkbox" id="cosEnabled"' + (cfg.enabled ? ' checked' : '') + ' style="width:auto"></label>' +
        '<label class="field"><span>连接</span><select id="cosConnectionSelect">' +
          (cosConnections.length ? cosConnections.map(function (c) {
            return '<option value="' + esc(c.id) + '"' +
              (c.id === cfg.default_connection ? ' selected' : '') + '>' +
              esc(c.id) + (c.id === cfg.default_connection ? '（默认）' : '') + '</option>';
          }).join('') : '') +
          '<option value="__new__">（新建连接）</option></select></label>' +
        '<label class="field"><span>连接 id</span><input type="text" id="cosConnectionId" value="' +
          esc(cfg.profile_id || '') + '" placeholder="cos-base" autocomplete="off"></label>' +
        '<label class="field"><span>SecretId（留空 = 保持已保存）</span><input type="password" id="cosSecretId" autocomplete="off"></label>' +
        '<label class="field"><span>SecretKey（留空 = 保持已保存）</span><input type="password" id="cosSecretKey" autocomplete="off"></label>' +
        '<label class="field"><span>设为默认连接</span><input type="checkbox" id="cosMakeDefault"' +
          (cfg.profile_id && cfg.default_connection === cfg.profile_id ? ' checked' : '') +
          ' style="width:auto"></label>' +
        '<label class="field"><span>桶</span><input type="text" id="cosBucket" list="cosBucketList" value="' +
          esc(cfg.bucket || '') + '" placeholder="xiaochengxu-xshell-<APPID>"></label>' +
        '<datalist id="cosBucketList"></datalist>' +
        '<label class="field"><span>地域</span><input type="text" id="cosRegion" value="' +
          esc(cfg.region || '') + '" placeholder="ap-guangzhou"></label>' +
        '<div class="pdesc">App 默认继承此 COS 连接，不需要每个 App 单独配置 COS。</div>' +
        '<div class="ops"><button class="ghost" id="cosList">列出我的桶</button>' +
        '<button class="ghost" id="cosCreateBucket">新建桶</button>' +
        '<button class="primary" id="cosSave">保存</button></div></div>';

      html += '<div class="section">壳状态备份（元数据 + App 配置）</div>' +
        '<div class="card"><div class="perm"><div class="grow">' +
        '<div class="pname">备份 / 恢复</div>' +
        '<div class="pdesc">App 的固定配置 config.json 由壳备份，密码 / 密钥字段会先剔除；' +
        '备份不含凭据值、目录授权和未声明的插件数据；插件数据仅在插件声明 backup.data 时进入。' +
        '恢复前先预览将被写入的配置与元数据。</div>' +
        '</div><div class="ops"><button class="ghost" id="backupCreate">立即备份</button>' +
        '<button class="ghost" id="backupListBtn">刷新列表</button></div></div>' +
        '<div id="backupBox" class="pdesc">点「刷新列表」查看 COS 里的快照。</div></div>' +
        '<div class="card"><div class="perm"><div class="grow">' +
        '<div class="pname">自动快照</div>' +
        '<div class="pdesc">默认关闭；开启后按间隔自动生成快照。内容未变化时跳过；' +
        '只清理超出保留份数的自动快照，手动 / 安全快照不会自动删除。此设置不随恢复写回。' +
        '自动同步检查只发现其他设备的新快照并提示，不会自动覆盖本机。</div>' +
        (backupLastError ? '<div class="pdesc">上次自动快照错误：' + esc(backupLastError) + '</div>' : '') +
        (backupSyncError ? '<div class="pdesc">上次同步检查错误：' + esc(backupSyncError) + '</div>' : '') +
        '</div></div>' +
        '<label class="field"><span>开启自动快照</span><input type="checkbox" id="backupAuto"' +
          (backupPrefs.auto ? ' checked' : '') + ' style="width:auto"></label>' +
        '<label class="field"><span>间隔（小时，1–168）</span><input type="number" id="backupInterval" min="1" max="168" value="' +
          esc(backupPrefs.interval_hours || 24) + '"></label>' +
        '<label class="field"><span>仅保留最近 N 份自动快照（1–100）</span><input type="number" id="backupKeep" min="1" max="100" value="' +
          esc(backupPrefs.keep || 10) + '"></label>' +
        '<label class="field"><span>定时检查其他设备的新快照（只提示，不自动覆盖）</span>' +
          '<input type="checkbox" id="backupSyncAuto"' + (backupPrefs.sync_auto ? ' checked' : '') +
          ' style="width:auto"></label>' +
        '<div class="ops"><button class="ghost" id="backupSettingsSave">保存自动快照设置</button></div></div>';

      $('main').innerHTML = html;

      function reloadList() {
        var box = $('backupBox');
        if (!box) { return; }
        host('backup.list', {}).then(function (rr) {
          var list = (rr && rr.backups) || [];
          var pending = (rr && rr.pendingSync) || null;
          var out = '';
          if (pending && pending.id) {
            out += '<div class="card"><div class="perm"><div class="grow">' +
              '<div class="pname">发现其他设备的较新快照 <span class="badge">待确认</span></div>' +
              '<div class="pdesc">' + esc(pending.device || '其他设备') + ' · ' +
              esc(pending.id) + (pending.kind ? ' · ' + esc(pending.kind) : '') +
              '。请在下方列表查看内容后确认恢复。</div></div>' +
              '<div class="ops"><button class="ghost" id="backupSyncAck">忽略</button></div></div></div>';
          }
          function bindSyncAck() {
            var a = box.querySelector('#backupSyncAck');
            if (!a) { return; }
            a.onclick = function () {
              host('backup.sync.ack', { id: pending.id }).then(function () {
                toastInfo('已忽略该快照提示');
                reloadList();
              }).catch(function (e) { toastErr(e); });
            };
          }
          if (!list.length) {
            box.innerHTML = out + 'COS 里还没有快照。';
            bindSyncAck();
            return;
          }
          for (var i = 0; i < list.length; i++) {
            var x = list[i];
            var kindName = x.kind === 'auto' ? '自动' : (x.kind === 'safety' ? '恢复前' : '手动');
            out += '<div class="perm"><div class="grow"><div class="pname">' + esc(x.id) +
              ' <span class="badge">' + esc(kindName) + '</span></div>' +
              '<div class="pdesc">' + esc(x.lastModified || '') + ' · ' + (x.size || 0) + ' 字节</div></div>' +
              '<div class="ops"><button class="ghost" data-bk-preview="' + esc(x.id) + '">查看内容</button>' +
              '<button class="danger" data-bk-restore="' + esc(x.id) + '">恢复</button>' +
              '<button class="ghost" data-bk-delete="' + esc(x.id) + '">删除</button></div></div>';
          }
          box.innerHTML = out;
          bindSyncAck();
          var pbtns = box.querySelectorAll('button[data-bk-preview]');
          for (var j = 0; j < pbtns.length; j++) {
            (function (el) {
              el.onclick = function () {
                var id = el.getAttribute('data-bk-preview');
                host('backup.preview', { id: id }).then(function (p) {
                  window.alert(backupPreviewText(id, p));
                }).catch(function (e) { toastErr(e); });
              };
            })(pbtns[j]);
          }
          var rbtns = box.querySelectorAll('button[data-bk-restore]');
          for (var k = 0; k < rbtns.length; k++) {
            (function (el) {
              el.onclick = function () {
                var id = el.getAttribute('data-bk-restore');
                host('backup.preview', { id: id }).then(function (p) {
                  if (p.signed === false && !p.signatureLegacy) {
                    toastErr('该快照缺少来源签名且不是旧格式，拒绝恢复'); return;
                  }
                  if (!window.confirm(backupPreviewText(id, p) +
                    '\n\n确认从该快照恢复？标为跳过的项不会恢复；权限/网络/窗口/凭据引用等确认后恢复；' +
                    '服务批准不会自动恢复；新增凭据档案的 allowed_apps 不恢复。建议先退出相关 App。')) { return; }
                  if (p.signatureLegacy &&
                    !window.confirm('该快照没有来源签名（旧快照）。只有确认来源可信才继续；确定恢复？')) { return; }
                  host('backup.restore', {
                    id: id,
                    acknowledgePrivileges: !!p.requiresPrivilegeAck,
                    stateHash: p.stateHash,
                    allowUnsigned: p.signatureLegacy === true
                  }).then(function (res) {
                  var warn = (res && res.warnings) || [];
                  window.alert('恢复完成。\n配置文件：' + (res.configFiles || 0) +
                    ' · 权限：' + (res.permissions || 0) +
                    ' · 预置到缺失 App：' + ((res.preseededApps || []).length) +
                    ' · 缺失插件：' + ((res.missingPlugins || []).length) +
                    ' · 插件数据文件：' + (res.pluginDataFiles || 0) +
                    ' · 内置插件配置未自动恢复：' + ((res.builtinConfigsNotRestored || []).length) +
                    ' · 服务批准未自动恢复：' + (res.svcApprovalsSkipped || 0) +
                    (res.safetySnapshotId ? '\n恢复前快照：' + res.safetySnapshotId : '') +
                    (warn.length ? '\n\n警告：\n' + warn.join('\n') : ''));
                  renderCos();
                  }).catch(function (e) { toastErr(e); });
                }).catch(function (e) { toastErr(e); });
              };
            })(rbtns[k]);
          }
          var dbtns = box.querySelectorAll('button[data-bk-delete]');
          for (var m = 0; m < dbtns.length; m++) {
            (function (el) {
              el.onclick = function () {
                var id = el.getAttribute('data-bk-delete');
                if (!window.confirm('确定删除快照 ' + id + '？删除后不可恢复。')) { return; }
                host('backup.delete', { id: id }).then(function () {
                  toastInfo('已删除快照');
                  reloadList();
                }).catch(function (e) { toastErr(e); });
              };
            })(dbtns[m]);
          }
        }).catch(function (e) { box.innerHTML = '读取快照失败：' + esc((e && e.message) || e); });
      }

      $('cosSave').onclick = function () {
        host('cos.save', {
          enabled: $('cosEnabled').checked,
          connection_id: $('cosConnectionId').value.trim(),
          secret_id: $('cosSecretId').value.trim(),
          secret_key: $('cosSecretKey').value.trim(),
          bucket: $('cosBucket').value.trim(),
          region: $('cosRegion').value.trim(),
          make_default: $('cosMakeDefault').checked
        }).then(function (res) {
          $('cosSecretId').value = '';
          $('cosSecretKey').value = '';
          toastInfo('已保存 COS 连接' + (res && res.credentialsSaved ? '（凭据已写入 Windows 凭据管理器）' : ''));
          renderCos();
        }).catch(function (e) { toastErr(e); });
      };
      $('backupSettingsSave').onclick = function () {
        var auto = $('backupAuto').checked;
        var syncAuto = $('backupSyncAuto').checked;
        var interval = parseInt($('backupInterval').value, 10);
        var keep = parseInt($('backupKeep').value, 10);
        host('backup.settings.save', {
          auto: auto,
          sync_auto: syncAuto,
          interval_hours: isFinite(interval) ? interval : 24,
          keep: isFinite(keep) ? keep : 10
        }).then(function (res) {
          var b = (res && res.backup) || {};
          toastInfo('已保存自动快照设置：' + (b.auto ? '开启' : '关闭') +
            '，每 ' + (b.interval_hours || 24) + ' 小时，保留 ' + (b.keep || 10) +
            ' 份自动快照，自动同步检查' + (b.sync_auto ? '开启' : '关闭'));
          renderCos();
        }).catch(function (e) { toastErr(e); });
      };
      function fillConnectionFields(id) {
        if (!id || id === '__new__') {
          $('cosConnectionId').value = '';
          $('cosBucket').value = '';
          $('cosRegion').value = '';
          $('cosMakeDefault').checked = false;
          return;
        }
        var c = null;
        for (var i = 0; i < cosConnections.length; i++) {
          if (cosConnections[i].id === id) { c = cosConnections[i]; break; }
        }
        $('cosConnectionId').value = id;
        $('cosBucket').value = c ? (c.bucket || '') : '';
        $('cosRegion').value = c ? (c.region || '') : '';
        $('cosMakeDefault').checked = id === cfg.default_connection;
      }
      $('cosConnectionSelect').onchange = function () { fillConnectionFields(this.value); };
      $('cosList').onclick = function () {
        var profileId = $('cosConnectionId').value.trim();
        var region = $('cosRegion').value.trim();
        if (!profileId || !region) { toastErr('先保存连接并填写地域'); return; }
        host('cos.list_buckets', { profile_id: profileId, region: region }).then(function (res) {
          var list = (res && res.buckets) || [];
          var dl = $('cosBucketList');
          if (dl) {
            dl.innerHTML = list.map(function (b) {
              return '<option value="' + esc(b.name) + '">' + esc(b.name + ' · ' + b.location) + '</option>';
            }).join('');
          }
          if (list.length && !$('cosBucket').value.trim()) {
            $('cosBucket').value = list[0].name;
            if (list[0].location) { $('cosRegion').value = list[0].location; }
          }
          if (!list.length) {
            toastInfo('账号下没有桶');
            if (window.confirm('账号下没有桶，是否现在新建？')) {
              promptCreateBucket(profileId, region);
            }
            return;
          }
          toastInfo('找到 ' + list.length + ' 个桶（已填入下拉候选）');
        }).catch(function (e) { toastErr(e); });
      };
      function promptCreateBucket(profileId, region) {
        var appid = '';
        for (var i = 0; i < profiles.length; i++) {
          if (profiles[i].id === profileId && profiles[i].app_id) { appid = String(profiles[i].app_id); break; }
        }
        var suggested = appid ? 'xshell-' + appid : '';
        var name = window.prompt('输入新桶名（必须全局唯一并带 APPID）', suggested);
        if (!name) { return; }
        name = name.trim();
        if (!name) { return; }
        if (!window.confirm('新建桶 ' + name + '？')) { return; }
        host('cos.create_bucket', { profile_id: profileId, bucket: name, region: region }).then(function () {
          $('cosBucket').value = name;
          toastInfo('已新建桶 ' + name);
        }).catch(function (e) { toastErr(e); });
      }
      $('cosCreateBucket').onclick = function () {
        var profileId = $('cosConnectionId').value.trim();
        var region = $('cosRegion').value.trim();
        if (!profileId || !region) { toastErr('先保存连接并填写地域'); return; }
        promptCreateBucket(profileId, region);
      };
      $('backupCreate').onclick = function () {
        host('backup.create', {}).then(function (res) {
          var warn = (res && res.warnings) || [];
          if (warn.length) {
            window.alert('已备份 ' + ((res && res.id) || '') + '\n\n提示：\n' + warn.join('\n'));
          } else {
            toastInfo('已备份 ' + ((res && res.id) || ''));
          }
          reloadList();
        }).catch(function (e) { toastErr(e); });
      };
      $('backupListBtn').onclick = reloadList;

    }).catch(function (e) { toastErr(e); });
  }
  // ---------- v0.8：凭据档案（机器级，一次登记，多应用复用） ----------
  function renderSecrets() {
    setView('secrets');
    $('hdTitle').textContent = '凭据档案';
    host('secrets.list', {}).then(function (r) {
      var list = (r && r.profiles) || [];
      var html = '<div class="card updsum"><div class="grow">' +
        '<div class="pname">机器级凭据档案</div>' +
        '<div class="pdesc">只存 Windows 凭据管理器的目标名，不存密钥。应用只引用档案 id；' +
        '插件启动时由壳读出值、经 stdin 注入（不进命令行/环境变量/日志）。</div></div>' +
        '<button id="secAdd">新增档案…</button></div>';
      if (!list.length) {
        html += '<div class="empty"><b>还没有凭据档案</b><br>先登记一次，之后所有应用都能引用它。</div>';
      }
      for (var i = 0; i < list.length; i++) {
        var p = list[i];
        var refs = (p.refs || []).map(function (x) { return x.app_id + ' / ' + x.purpose; }).join('、');
        html += '<div class="card"><div class="perm"><div class="grow">' +
          '<div class="pname">' + esc(p.id) + (p.note ? ' <span class="muted">' + esc(p.note) + '</span>' : '') + '</div>' +
          '<div class="pdesc">目标：' + esc(p.access_target) +
            (p.secret_target ? ' + ' + esc(p.secret_target) : '') +
            (p.app_id ? ' · APPID ' + esc(p.app_id) : '') + '</div>' +
          '<div class="pdesc">允许应用：' + ((p.allowed_apps || []).length ? esc(p.allowed_apps.join('、')) : '（无）') +
            ' · 被引用：' + (refs ? esc(refs) : '无') + '</div>' +
        '</div><div class="ops">' +
          '<button class="ghost" data-sec-act="test" data-sec="' + esc(p.id) + '">测试可读</button>' +
          '<button class="ghost" data-sec-act="edit" data-sec="' + esc(p.id) + '">编辑</button>' +
          '<button class="danger" data-sec-act="del" data-sec="' + esc(p.id) + '">删除</button>' +
        '</div></div>';
      }
      $('main').innerHTML = html;
      var add = $('secAdd');
      if (add) { add.onclick = function () { openSecretEditor(null); }; }
      var btns = $('main').querySelectorAll('button[data-sec-act]');
      for (var b = 0; b < btns.length; b++) {
        (function (el) {
          el.onclick = function () {
            var id = el.getAttribute('data-sec');
            var act = el.getAttribute('data-sec-act');
            var prof = null;
            for (var t = 0; t < list.length; t++) { if (list[t].id === id) { prof = list[t]; } }
            if (act === 'edit') { openSecretEditor(prof); return; }
            if (act === 'test') {
              host('secrets.test', { id: id }).then(function (res) {
                if (res && res.ok) { toastInfo('可读：' + id); }
                else { toastErr('不可读：' + ((res && res.error) || '未知原因')); }
              }).catch(function (e) { toastErr(e); });
              return;
            }
            var force = !!(prof && (prof.refs || []).length);
            var msg = force
              ? '「' + id + '」还有 ' + prof.refs.length + ' 处引用；删除后那些插件会启动失败。继续？'
              : '删除凭据档案「' + id + '」？只删名字，不会删 Windows 凭据条目。';
            if (!window.confirm(msg)) { return; }
            host('secrets.remove', { id: id, force: force }).then(function () {
              toastInfo('已删除档案 ' + id);
              renderSecrets();
            }).catch(function (e) { toastErr(e); });
          };
        })(btns[b]);
      }
    }).catch(function (e) { toastErr(e); });
  }

  // 档案编辑器（新增/编辑）。值永远不在这里填——只填 Windows 凭据管理器里的目标名。
  function openSecretEditor(prof) {
    var p = prof || { id: '', kind: 'cos', access_target: '', secret_target: '', app_id: '', note: '', allowed_apps: [] };
    var apps = [];
    for (var i = 0; i < state.apps.length; i++) { apps.push(state.apps[i]); }
    var allowed = (p.allowed_apps || []);
    var checks = '';
    for (var j = 0; j < apps.length; j++) {
      var aid = apps[j].app_id;
      checks += '<label class="opt"><input type="checkbox" data-app="' + esc(aid) + '"' +
        (allowed.indexOf(aid) >= 0 ? ' checked' : '') + '><span><b>' + esc(apps[j].name || aid) + '</b>' +
        '<em style="font-family:Consolas,monospace">' + esc(aid) + '</em></span></label>';
    }
    var mask = document.createElement('div');
    mask.className = 'modal-mask';
    mask.innerHTML = '<div class="modal" role="dialog" aria-modal="true" style="width:520px;max-width:calc(100vw - 40px)">' +
      '<h3>' + (prof ? '编辑凭据档案' : '新增凭据档案') + '</h3>' +
      '<p class="modal-desc">值请先在 Windows 凭据管理器里建好（或用自己的脚本），这里只填<b>目标名</b>。</p>' +
      '<label class="field"><span>档案 id</span><input type="text" id="secId" value="' + esc(p.id) + '"' +
        (prof ? ' disabled' : '') + ' placeholder="cos-main"></label>' +
      '<label class="field"><span>AccessKey 凭据目标名</span><input type="text" id="secAk" value="' + esc(p.access_target) +
        '" placeholder="autional/tencent/cos-secret-id"></label>' +
      '<label class="field"><span>SecretKey 目标名（分开存才填）</span><input type="text" id="secSk" value="' + esc(p.secret_target) +
        '" placeholder="留空 = 用户名/密码成对存"></label>' +
      '<label class="field"><span>APPID（建桶建议名用，可留空）</span><input type="text" id="secApp" value="' + esc(p.app_id) +
        '" placeholder="1251407851"></label>' +
      '<label class="field"><span>备注</span><input type="text" id="secNote" value="' + esc(p.note) + '"></label>' +
      '<div class="section">允许哪些应用使用</div>' + (checks || '<div class="pdesc">还没有安装任何应用。</div>') +
      '<div class="row"><button type="button" class="btn" data-act="cancel">取消</button>' +
      '<button type="button" class="btn" data-act="save">保存</button></div></div>';
    function close() { mask.remove(); document.removeEventListener('keydown', onKey); }
    function onKey(ev) { if (ev.key === 'Escape') { close(); } }
    mask.addEventListener('click', function (ev) {
      if (ev.target === mask) { close(); return; }
      var el = ev.target.closest && ev.target.closest('[data-act]');
      if (!el) { return; }
      if (el.getAttribute('data-act') === 'cancel') { close(); return; }
      var allowedApps = [];
      var boxes = mask.querySelectorAll('input[data-app]');
      for (var k = 0; k < boxes.length; k++) {
        if (boxes[k].checked) { allowedApps.push(boxes[k].getAttribute('data-app')); }
      }
      host('secrets.upsert', { profile: {
        id: mask.querySelector('#secId').value.trim(),
        kind: 'cos',
        access_target: mask.querySelector('#secAk').value.trim(),
        secret_target: mask.querySelector('#secSk').value.trim(),
        app_id: mask.querySelector('#secApp').value.trim(),
        note: mask.querySelector('#secNote').value.trim(),
        allowed_apps: allowedApps
      } }).then(function () {
        close();
        toastInfo('凭据档案已保存');
        renderSecrets();
      }).catch(function (e) { toastErr(e); });
    });
    document.addEventListener('keydown', onKey);
    document.body.appendChild(mask);
  }
  // 开机自启：只写当前用户的 Run 项，勾选状态以壳的注册表复核结果为准。
  function setAutostart(want) {
    return host('shell.set_autostart', { enabled: !!want }).then(function (r) {
      state.autostart = !!(r && r.enabled);
      toastInfo(state.autostart ? '已开启开机自动启动' : '已关闭开机自动启动');
    }).catch(function (e) { toastErr(e); });
  }
  document.addEventListener('mousedown', function (e) {
    // 子菜单挂在 body 上，必须一起算"内部"——否则鼠标一碰到子菜单就把菜单关了
    // （2026-12-06 踩过：点「更多 ›」看起来什么都没发生）。
    var inside = (menuEl && menuEl.contains(e.target)) ||
                 (submenuEl && submenuEl.contains(e.target));
    if (!inside) { closeMenu(); }
  }, true);
  document.addEventListener('contextmenu', function (e) {
    if (e.target.closest('input, textarea')) { return; } // 文本框保留系统粘贴菜单
    e.preventDefault();
    if (e.target.closest('.menu')) { return; }
    var tile = e.target.closest('.tile[data-id]');
    if (tile) { showAppMenu(e.clientX, e.clientY, tile.getAttribute('data-id')); }
    else { showShellMenu(e.clientX, e.clientY); }
  });
  $('main').addEventListener('scroll', closeMenu, { passive: true });

  // ---------- 安装 ----------
  function renderInstall() {
    setView('install');
    $('hdTitle').textContent = '安装应用';
    state.manifest = null;
    state.reqDirs = [];
    state.fetchReq = '';
    $('main').innerHTML =
      '<div class="card">' +
        '<div class="hint">输入 PWA 的 URL（含 Web App Manifest）。壳只解析 manifest，' +
        '不会执行应用代码，也不会把应用打包到本地。</div>' +
        '<input type="text" id="url" placeholder="https://example.com/app" autofocus>' +
        '<div class="btnrow"><button class="primary" id="fetch">获取信息</button>' +
        '<button id="cancel">取消</button></div>' +
        '<div id="instMsg"></div>' +
      '</div>' +
      '<div id="instDetail"></div>';
    $('url').focus();
    $('cancel').onclick = function () { host('install.cancel', {}).catch(softFail); renderList(); };
    $('fetch').onclick = doFetch;
    $('url').onkeydown = function (e) { if (e.key === 'Enter') { doFetch(); } };
  }
  // 拉取是「发起即返回 + 事件回包」，两次重叠时只能靠请求号认领，否则卡片会和 URL 框对不上。
  function newFetchReq() {
    return 'f' + Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
  }
  // 加载态只有这一个出口：成功、失败、取消都从这里复位，别各写各的。
  function installBusy(on, html) {
    var f = $('fetch');
    if (f) { f.disabled = !!on; }
    var m = $('instMsg');
    if (m) { m.innerHTML = html || ''; }
  }
  function doFetch() {
    var url = $('url').value.trim();
    if (!url) { return; }
    state.fetchReq = newFetchReq();
    installBusy(true, '<span class="spinner"></span> <span class="muted">正在拉取 manifest…</span>');
    // 旧卡片先收起：这次拉取失败时，不该还留着上一个应用的「安装」按钮。
    var detail = $('instDetail');
    if (detail) { detail.innerHTML = ''; }
    host('install.fetch', { url: url, req: state.fetchReq }).catch(function (e) {
      state.fetchReq = '';
      installBusy(false, '<div class="banner err">' + esc(e.message || e.code) + '</div>');
    });
  }
  function renderManifest(m) {
    state.manifest = m;
    var container = document.getElementById('instDetail');
    if (!container) { return; }
    var ico = m.icon ? '<img src="' + esc(m.icon) + '" alt="">' : FALLBACK_ICON;
    var html = '<div class="card">' +
      '<div class="row" style="display:flex;align-items:center;gap:10px">' +
        '<span class="ico" style="width:42px;height:42px;border-radius:11px;background:var(--bg-elev);' +
        'border:1px solid var(--line-soft);display:flex;align-items:center;justify-content:center;overflow:hidden;flex:none;font-size:18px;font-weight:600">' +
        ico + '</span>' +
        '<span style="flex:1;min-width:0"><span style="font-weight:600;display:block;overflow:hidden;' +
        'text-overflow:ellipsis;white-space:nowrap">' + esc(m.name) + '</span>' +
        '<span class="muted" style="font-size:12px;display:block;overflow:hidden;text-overflow:ellipsis;' +
        'white-space:nowrap">' + esc(m.origin) + '</span></span>' +
      '</div>' +
      '<div style="margin-top:8px">' +
        '<div class="kv"><span class="k">Manifest</span><span class="v">' + esc(m.manifest_url || '') + '</span></div>' +
        (m.min_shell_version ? '<div class="kv"><span class="k">最低壳版本</span><span class="v">' +
          esc(m.min_shell_version) + '</span></div>' : '') +
      '</div></div>';
    if (m.unknown_perms && m.unknown_perms.length) {
      html += '<div class="banner warn">以下权限本版壳不识别，已忽略：' + esc(m.unknown_perms.join('、')) + '</div>';
    }
    html += '<div class="section">申请权限（可逐项批准）</div>';
    if (!m.declared_perms || !m.declared_perms.length) {
      html += '<div class="card muted" style="font-size:12px">该应用未声明任何期望权限，将以基线权限运行。</div>';
    } else {
      html += '<div class="card">';
      for (var i = 0; i < m.declared_perms.length; i++) {
        var p = m.declared_perms[i];
        html += '<div class="perm"><div class="grow"><div class="pname">' + esc(p) + '</div>' +
                '<div class="pdesc">' + esc(m.descs[p] || '') + '</div></div>' +
                '<div class="switch on" tabindex="0" role="switch" aria-checked="true" data-perm="' + esc(p) + '"></div></div>';
      }
      html += '</div>';
    }
    var needsDirs = m.declared_perms && m.declared_perms.indexOf('fs.dir.request') >= 0;
    if (m.net_hosts && m.net_hosts.length) {
      html += '<div class="section">出网白名单（manifest 声明）</div>' +
              '<div class="card"><div class="pdesc">' + esc(m.net_hosts.join('、')) + '</div></div>';
    }
    if (needsDirs) {
      html += '<div class="section">申请共享目录（可选，目录由壳在 Data Root 下创建）</div>' +
              '<div class="card"><div class="row" style="display:flex;gap:8px">' +
              '<input type="text" id="reqSlug" placeholder="目录名，如 music" style="flex:1">' +
              '<button id="reqAdd">添加</button></div>' +
              '<div id="reqDirs"></div></div>';
    }
    html += '<div class="card" style="margin-top:10px"><div class="muted" style="font-size:12px">' +
            '基线权限（免审批）：渲染自己的受控窗口、读写应用私有目录、私域快存。</div></div>';
    html += '<div class="btnrow"><button class="primary" id="doInstall">安装</button>' +
            '<button id="cancel2">取消</button></div>';
    container.innerHTML = html;

    var sws = container.querySelectorAll('.switch[data-perm]');
    for (var k = 0; k < sws.length; k++) {
      (function (el) {
        var toggle = function () {
          var on = !el.classList.contains('on');
          el.classList.toggle('on', on);
          el.setAttribute('aria-checked', on ? 'true' : 'false');
        };
        el.onclick = toggle;
        el.onkeydown = function (e) { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); toggle(); } };
      })(sws[k]);
    }
    if (needsDirs) {
      paintReqDirs();
      var addBtn = document.getElementById('reqAdd');
      var slugEl = document.getElementById('reqSlug');
      var addReq = function () {
        var slug = slugEl.value.trim();
        if (!slug) { return; }
        if (!/^[A-Za-z0-9_-]{1,48}$/.test(slug)) {
          toastErr({ message: '目录名仅允许字母、数字、- 和 _（1-48 位）' });
          return;
        }
        for (var i = 0; i < state.reqDirs.length; i++) {
          if (state.reqDirs[i].slug === slug) { return; }
        }
        if (state.reqDirs.length >= 8) {
          toastErr({ message: '一次最多申请 8 个目录' });
          return;
        }
        state.reqDirs.push({ slug: slug, mode: 'rw' });
        slugEl.value = '';
        paintReqDirs();
      };
      addBtn.onclick = addReq;
      slugEl.onkeydown = function (e) { if (e.key === 'Enter') { addReq(); } };
    }
    $('doInstall').onclick = function () {
      var approved = [];
      var on = container.querySelectorAll('.switch[data-perm].on');
      for (var t = 0; t < on.length; t++) { approved.push(on[t].getAttribute('data-perm')); }
      var dirs = approved.indexOf('fs.dir.request') >= 0 ? state.reqDirs.slice() : [];
      $('doInstall').disabled = true;
      host('install.commit', { approved: approved, dirs: dirs }).catch(function (e) {
        // 提交期间视图可能已被切走（节点不存在），别让 catch 自己抛错把原因吞掉。
        var b = document.getElementById('doInstall');
        if (b) { b.disabled = false; }
        toastErr(e);
      });
    };
    $('cancel2').onclick = function () { host('install.cancel', {}).catch(softFail); renderList(); };
  }

  function paintReqDirs() {
    var box = document.getElementById('reqDirs');
    if (!box) { return; }
    if (!state.reqDirs.length) {
      box.innerHTML = '<div class="muted" style="font-size:12px;margin-top:8px">尚未申请额外目录。</div>';
      return;
    }
    var html = '';
    for (var i = 0; i < state.reqDirs.length; i++) {
      var d = state.reqDirs[i];
      html += '<div class="perm"><div class="grow"><div class="pname">shared/' + esc(d.slug) +
              ' <span class="badge">' + esc(d.mode) + '</span></div></div>' +
              '<div class="ops"><button class="ghost" data-mode="' + i + '">' +
              (d.mode === 'rw' ? '改只读' : '改读写') + '</button>' +
              '<button class="ghost" data-rm="' + i + '">移除</button></div></div>';
    }
    box.innerHTML = html;
    var btns = box.querySelectorAll('button[data-mode]');
    for (var k = 0; k < btns.length; k++) {
      (function (el) {
        el.onclick = function () {
          var i = parseInt(el.getAttribute('data-mode'), 10);
          state.reqDirs[i].mode = state.reqDirs[i].mode === 'rw' ? 'ro' : 'rw';
          paintReqDirs();
        };
      })(btns[k]);
    }
    var rms = box.querySelectorAll('button[data-rm]');
    for (var r = 0; r < rms.length; r++) {
      (function (el) {
        el.onclick = function () {
          state.reqDirs.splice(parseInt(el.getAttribute('data-rm'), 10), 1);
          paintReqDirs();
        };
      })(rms[r]);
    }
  }

  // ---------- 更新：单个应用（磁贴进度环） / 批量（「更新」页） ----------
  // 原则：反馈只落在「被选中的那个应用」上。单个检查不插横幅、不切视图，
  // 批量检查进「更新」页（苹果 App Store 更新页：每行独立进度 + 顶部全部更新）。
  function appLabel(appId) {
    for (var i = 0; i < state.apps.length; i++) {
      if (state.apps[i].app_id === appId) { return state.apps[i].label || state.apps[i].name || ''; }
    }
    return '';
  }
  function repaint() {
    if (state.view === 'list') { renderList(); }
    else if (state.view === 'updates') { renderUpdates(); }
    else { paintUpdateEntry(); }
  }
  function flashTile(appId, kind) {
    if (!appId) { return; }
    state.flash[appId] = kind;
    if (flashTimers[appId]) { clearTimeout(flashTimers[appId]); }
    flashTimers[appId] = setTimeout(function () {
      delete flashTimers[appId];
      if (state.flash[appId] === kind) { delete state.flash[appId]; repaint(); }
    }, 1400);
    repaint();
  }
  // 发起检查：只挂出「这次检查」，回包走 onUpdateNone / onUpdateAvailable / onUpdated / onUpdateError。
  function checkApp(appId, opts) {
    opts = opts || {};
    if (!appId || state.checking[appId]) { return false; }
    state.checking[appId] = true;
    if (!opts.batch) { state.manual[appId] = true; }
    delete state.flash[appId];
    repaint();
    host('apps.check_update', { app_id: appId }).catch(function (e) {
      delete state.checking[appId];
      delete state.manual[appId];
      finishCheck(appId, 'err');
      toastErr(e);
    });
    return true;
  }
  // 回包落地：清在飞标记；返回 true 表示这次属于批量（调用方据此决定继续下一行）。
  function finishCheck(appId, phase) {
    delete state.checking[appId];
    delete state.manual[appId];
    var b = state.batch;
    if (b && b.results[appId] === 'checking') {
      b.results[appId] = phase;
      if (phase === 'review' || phase === 'queued') { b.paused = true; }
      return true;
    }
    return false;
  }
  function updRowHtml(a, b) {
    var id = a.app_id;
    var phase = state.checking[id] ? 'checking' : ((b && b.results[id]) || '');
    var subs = {
      checking: '正在检查…', latest: '已是最新', updated: '已更新',
      review: '有新的权限需要确认', queued: '等待确认（先处理上一项）',
      skipped: '暂未更新', err: '检查失败'
    };
    var sub = subs[phase] || a.origin;
    var ctl = '';
    if (phase === 'checking') { ctl = '<span class="spinner"></span>'; }
    else if (phase === 'review') { ctl = '<button class="primary" data-review="' + esc(id) + '">审阅</button>'; }
    else if (phase === 'latest' || phase === 'updated') {
      ctl = '<span class="okmark" title="' + (phase === 'latest' ? '已是最新' : '已更新') + '">✓</span>';
    } else if (phase === 'queued') { ctl = '<span class="badge">排队中</span>'; }
    else {
      ctl = '<button class="ghost" data-check="' + esc(id) + '">' +
            (phase === 'err' || phase === 'skipped' ? '重试' : '检查') + '</button>';
    }
    var ico = a.icon ? '<img src="' + esc(a.icon) + '" alt="">' : FALLBACK_ICON;
    return '<div class="updrow" data-id="' + esc(id) + '">' +
      '<span class="ico' + (phase === 'checking' ? ' working' : '') + '">' + ico + '</span>' +
      '<div class="grow"><div class="pname">' + esc(a.label || a.name) + '</div>' +
      '<div class="pdesc">' + esc(sub) + '</div></div>' +
      '<div class="ctl">' + ctl + '</div></div>';
  }
  // 批量更新页：顶栏是「全部更新 / 停止」+ 进度条，下面是逐行状态。
  // 行高与右侧控件槽位固定，所以检查过程中页面不会上下跳。
  function renderUpdates() {
    setView('updates');
    $('hdTitle').textContent = '更新';
    var b = state.batch;
    var total = state.apps.length;
    var done = 0, review = 0;
    var ids = [];
    for (var i = 0; i < total; i++) { ids.push(state.apps[i].app_id); }
    if (b) {
      for (var k = 0; k < total; k++) {
        var st = b.results[ids[k]];
        if (st && st !== 'checking') { done++; }
        if (st === 'review' || st === 'queued') { review++; }
      }
    }
    var running = !!(b && b.running);
    var title = review ? (review + ' 个应用待确认') : (running ? '正在检查…' : '全部应用');
    var desc = running
      ? ('已检查 ' + done + ' / ' + total + ' 个应用')
      : '权限没变的自动更新，新增权限需确认。';
    var html = '<div class="card updsum"><div class="grow">' +
      '<div class="pname">' + esc(title) + '</div>' +
      '<div class="pdesc">' + esc(desc) + '</div>' +
      '<div class="updbar"><i style="width:' + (total ? Math.round(done * 100 / total) : 0) + '%"></i></div>' +
      '</div><button class="' + (running ? '' : 'primary') + '" id="updAll">' +
      (running ? ((b && b.paused) ? '结束' : '停止') : '全部更新') + '</button></div>';
    if (!total) {
      html += '<div class="empty"><b>还没有安装应用</b><br>先安装一个 PWA，再检查更新。</div>';
    } else {
      html += '<div class="card updlist">';
      for (var j = 0; j < total; j++) { html += updRowHtml(state.apps[j], b); }
      html += '</div>';
    }
    var keepTop = $('main').scrollTop;
    $('main').innerHTML = html;
    if (keepTop) { $('main').scrollTop = keepTop; }
    $('updAll').onclick = function () {
      if (state.batch && state.batch.running) { stopBatch(); } else { startBatch(); }
    };
    var cs = $('main').querySelectorAll('button[data-check]');
    for (var c = 0; c < cs.length; c++) {
      (function (el) {
        el.onclick = function () {
          if (state.batch && state.batch.running) { return; }
          checkApp(el.getAttribute('data-check'), {});
        };
      })(cs[c]);
    }
    var rs = $('main').querySelectorAll('button[data-review]');
    for (var r = 0; r < rs.length; r++) {
      (function (el) {
        el.onclick = function () { openReview(el.getAttribute('data-review')); };
      })(rs[r]);
    }
  }
  // ---------- 其他数据（卸载时保留、但没重装的残留目录） ----------
  // 只列 DataRoot 里注册表之外的目录；删除走 data.orphans.remove，壳会拒绝已安装的应用与路径。
  function fmtTime(ms) {
    if (!ms) { return '—'; }
    try { return new Date(ms).toLocaleString(); } catch (e) { return '—'; }
  }
  function renderOrphans() {
    setView('orphans');
    $('hdTitle').textContent = '其他数据';
    host('data.orphans', {}).then(function (r) {
      var list = (r && r.orphans) || [];
      var total = 0;
      for (var i = 0; i < list.length; i++) {
        total += (list[i].data_bytes || 0) + (list[i].config_bytes || 0);
      }
      var html = '<div class="card updsum"><div class="grow">' +
        '<div class="pname">残留配置与数据</div>' +
        '<div class="pdesc">' + (list.length
          ? (list.length + ' 个应用卸载时保留了数据，共 ' + fmtBytes(total) + '。删掉不影响任何已安装的应用。')
          : '没有残留。卸载时选择「保留配置 / 保留数据」的应用会出现在这里。') + '</div>' +
        '</div>' +
        (list.length ? '<button class="danger" id="orphanAll">全部清理</button>' : '') +
        '</div>';
      if (!list.length) {
        html += '<div class="empty"><b>很干净</b><br>这里只会出现注册表里已经没有的目录。</div>';
      } else {
        html += '<div class="card">';
        for (var j = 0; j < list.length; j++) {
          var o = list[j];
          var parts = [];
          if (o.data_bytes != null) { parts.push('数据 ' + fmtBytes(o.data_bytes)); }
          if (o.config_bytes != null) { parts.push('配置 ' + fmtBytes(o.config_bytes)); }
          html += '<div class="perm"><div class="grow">' +
            '<div class="pname" style="font-family:Consolas,monospace;font-size:12px">' + esc(o.app_id) + '</div>' +
            '<div class="pdesc">' + esc(parts.join(' · ')) + ' · 最后改动 ' + esc(fmtTime(o.modified_ms)) + '</div>' +
            '</div><button class="ghost" data-orphan="' + esc(o.app_id) + '">清理</button></div>';
        }
        html += '</div>';
      }
      $('main').innerHTML = html;

      function removeOne(id) {
        host('data.orphans.remove', { app_id: id }).then(function (res) {
          toastInfo('已清理，释放 ' + fmtBytes((res && res.freed) || 0));
          renderOrphans();
        }).catch(function (e) { toastErr(e); });
      }
      var btns = $('main').querySelectorAll('button[data-orphan]');
      for (var b = 0; b < btns.length; b++) {
        (function (el) {
          el.onclick = function () {
            var id = el.getAttribute('data-orphan');
            if (window.confirm('删除「' + id + '」的残留数据？\n会同时删除应用数据与配置（本地存储），不可恢复。')) {
              removeOne(id);
            }
          };
        })(btns[b]);
      }
      var all = $('orphanAll');
      if (all) {
        all.onclick = function () {
          if (!list.length) { return; }
          if (!window.confirm('清理全部 ' + list.length + ' 个残留目录（共 ' + fmtBytes(total) + '）？不可恢复。')) { return; }
          var ids = [];
          for (var k = 0; k < list.length; k++) { ids.push(list[k].app_id); }
          var at = 0;
          function next() {
            if (at >= ids.length) { renderOrphans(); return; }
            host('data.orphans.remove', { app_id: ids[at++] }).then(next).catch(function (e) {
              toastErr(e);
              next();
            });
          }
          next();
        };
      }
    }).catch(function (e) { toastErr(e); });
  }
  function startBatch() {
    var ids = [];
    for (var i = 0; i < state.apps.length; i++) { ids.push(state.apps[i].app_id); }
    if (!ids.length) { toastInfo('还没有可更新的应用。'); return; }
    state.batch = { ids: ids, cursor: 0, results: {}, running: true, paused: false };
    renderUpdates();
    nextBatch();
  }
  function stopBatch() {
    if (state.batch) { state.batch.running = false; state.batch.paused = false; }
    renderUpdates();
  }
  function nextBatch() {
    var b = state.batch;
    if (!b || !b.running || b.paused) { return; }
    while (b.cursor < b.ids.length) {
      var id = b.ids[b.cursor];
      b.cursor++;
      if (b.results[id]) { continue; }
      b.results[id] = 'checking';
      // 已经在检查（用户刚手点过这一行）：等它的回包，别重复发。
      checkApp(id, { batch: true });
      return;
    }
    b.running = false;
    renderUpdates();
    var review = 0, errs = 0, skipped = 0, updated = 0;
    for (var id2 in b.results) {
      if (b.results[id2] === 'review' || b.results[id2] === 'queued') { review++; }
      if (b.results[id2] === 'skipped') { skipped++; }
      if (b.results[id2] === 'err') { errs++; }
      if (b.results[id2] === 'updated') { updated++; }
    }
    if (review) { toastInfo('有 ' + review + ' 个应用申请了新的权限，逐个确认后更新。'); }
    else if (skipped) { toastInfo('有 ' + skipped + ' 个应用暂未更新。'); }
    else if (errs) { toastErr({ message: '有 ' + errs + ' 个应用检查失败，可逐行重试。' }); }
    else if (updated) { toastInfo('全部更新完成。'); }
    else { toastInfo('全部应用已是最新。'); }
  }
  function resumeBatch() {
    var b = state.batch;
    if (!b) { return; }
    b.paused = false;
    // 排队行要重新检查：把游标退回到最早的那一行。
    var rewind = b.cursor;
    for (var i = 0; i < b.ids.length; i++) {
      if (b.results[b.ids[i]] === 'queued') {
        delete b.results[b.ids[i]];
        if (i < rewind) { rewind = i; }
      }
    }
    b.cursor = rewind;
    nextBatch();
  }
  function openReview(appId) {
    var rv = state.review[appId];
    if (!rv) { checkApp(appId, {}); return; }
    state.updateFrom = 'updates';
    renderUpdate(rv.manifest, appId, rv.grants);
  }
  // 离开更新审批页：批量里回「更新」页并继续；单应用回列表。
  function leaveUpdate() {
    host('install.cancel', {}).catch(softFail);
    var appId = state.update ? state.update.appId : '';
    var back = state.updateFrom === 'updates';
    state.updateFrom = '';
    state.update = null;
    if (appId) { delete state.review[appId]; }
    if (back) {
      if (appId && state.batch && state.batch.results[appId] === 'review') {
        state.batch.results[appId] = 'skipped';
      }
      renderUpdates();
      resumeBatch();
      return;
    }
    renderList();
  }

  // ---------- 更新 / 权限变更再审批（§15-3） ----------
  function renderUpdate(m, appId, currentGrants) {
    setView('update');
    state.update = { appId: appId, current: currentGrants || [], manifest: m };
    $('hdTitle').textContent = '更新应用';
    var html = '<div class="banner info">该应用的 manifest 声明了新的权限，需要你重新确认。</div>';
    html += '<div class="card">' +
      '<div class="kv"><span class="k">应用</span><span class="v">' + esc(m.name) + '</span></div>' +
      '<div class="kv"><span class="k">来源</span><span class="v">' + esc(m.origin) + '</span></div>' +
      '<div class="kv"><span class="k">Manifest</span><span class="v">' + esc(m.manifest_url || '') + '</span></div>';
    if (m.added_perms && m.added_perms.length) {
      html += '<div class="kv"><span class="k">新增权限</span><span class="v">' + esc(m.added_perms.join('、')) + '</span></div>';
    }
    if (m.removed_perms && m.removed_perms.length) {
      html += '<div class="kv"><span class="k">移除权限</span><span class="v">' + esc(m.removed_perms.join('、')) + '</span></div>';
    }
    if (m.added_hosts && m.added_hosts.length) {
      html += '<div class="kv"><span class="k">新增出网主机</span><span class="v">' + esc(m.added_hosts.join('、')) + '</span></div>';
    }
    if (m.removed_hosts && m.removed_hosts.length) {
      html += '<div class="kv"><span class="k">移除出网主机</span><span class="v">' + esc(m.removed_hosts.join('、')) + '</span></div>';
    }
    html += '</div>';
    if (m.net_hosts && m.net_hosts.length) {
      html += '<div class="section">出网白名单（manifest 声明）</div>' +
              '<div class="card"><div class="pdesc">' + esc(m.net_hosts.join('、')) + '</div></div>';
    }
    html += '<div class="section">批准权限（仅可批准 manifest 已声明的）</div>';
    if (!m.declared_perms || !m.declared_perms.length) {
      html += '<div class="card muted" style="font-size:12px">该应用未声明任何期望权限。</div>';
    } else {
      html += '<div class="card">';
      for (var i = 0; i < m.declared_perms.length; i++) {
        var p = m.declared_perms[i];
        var on = (currentGrants || []).indexOf(p) >= 0;
        // 更新页只做一件事：把「这次新增的」标出来，其余保持平铺（这里通常只有 2–6 项）。
        var isNew = (m.added_perms || []).indexOf(p) >= 0 ? ' <span class="badge ok">新增</span>' : '';
        html += '<div class="perm"><div class="grow"><div class="pname">' + esc(p) + isNew + '</div>' +
                '<div class="pdesc">' + esc(m.descs[p] || '') + '</div></div>' +
                '<div class="switch' + (on ? ' on' : '') + '" tabindex="0" role="switch" aria-checked="' +
                (on ? 'true' : 'false') + '" data-perm="' + esc(p) + '"></div></div>';
      }
      html += '</div>';
    }
    html += '<div class="btnrow"><button class="primary" id="doUpdate">应用更新</button>' +
            '<button id="cancelUpd">暂不更新</button></div>';
    $('main').innerHTML = html;

    var sws = $('main').querySelectorAll('.switch[data-perm]');
    for (var k = 0; k < sws.length; k++) {
      (function (el) {
        var toggle = function () {
          var on = !el.classList.contains('on');
          el.classList.toggle('on', on);
          el.setAttribute('aria-checked', on ? 'true' : 'false');
        };
        el.onclick = toggle;
        el.onkeydown = function (e) { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); toggle(); } };
      })(sws[k]);
    }
    $('doUpdate').onclick = function () {
      var approved = [];
      var on = $('main').querySelectorAll('.switch[data-perm].on');
      for (var t = 0; t < on.length; t++) { approved.push(on[t].getAttribute('data-perm')); }
      $('doUpdate').disabled = true;
      var args = { approved: approved };
      if (state.update) { args.app_id = state.update.appId; }
      host('install.commit', args).catch(function (e) {
          var b = document.getElementById('doUpdate');
          if (b) { b.disabled = false; }
          toastErr(e);
        });
    };
    $('cancelUpd').onclick = leaveUpdate;
  }

  // ---------- 权限详情 ----------
  // 一行权限：基线锁定 / 已声明可切 / 未声明灰色（点不动）。
  function permRow(p) {
    var sw = p.baseline ? 'switch lock on'
             : (p.declared ? ('switch' + (p.granted ? ' on' : '')) : 'switch lock');
    var tag = p.baseline ? '<span class="badge ok">基线</span>'
            : (p.declared ? '<span class="badge">已声明</span>' : '<span class="badge">未声明</span>');
    return '<div class="perm"><div class="grow"><div class="pname">' + esc(p.perm) + ' ' + tag + '</div>' +
           '<div class="pdesc">' + esc(p.desc) + '</div></div>' +
           '<div class="' + sw + '" tabindex="0" role="switch" data-perm="' + esc(p.perm) + '" data-declared="' +
           (p.declared ? 1 : 0) + '" data-baseline="' + (p.baseline ? 1 : 0) + '"></div></div>';
  }
  // 族顺序以壳给的 perm_families 为准；壳没给的族按出现顺序追加到末尾（旧壳/兜底前向兼容）。
  function orderFamilies(fams, ids) {
    var out = [], seen = {};
    for (var i = 0; i < fams.length; i++) {
      if (ids.indexOf(fams[i].id) >= 0) { out.push(fams[i]); seen[fams[i].id] = 1; }
    }
    for (var k = 0; k < ids.length; k++) {
      if (!seen[ids[k]]) { out.push({ id: ids[k], label: '其他' }); }
    }
    return out;
  }
  // 检查更新是「发起即返回 + 事件回包」：按钮在回包前保持不可点，避免连点叠出多次检查。
  function setCheckBusy(on) {
    var b = document.getElementById('btnManifestUpdate');
    if (!b) { return; }
    b.disabled = !!on;
    b.textContent = on ? '检查中…' : '检查更新';
  }
  function renderPerms(appId) {
    host('apps.perms', { app_id: appId }).then(function (r) {
      setView('perms');
      state.current = r;
      $('hdTitle').textContent = r.app.name || '权限详情';
      var html = '<div class="card">';
      html += '<div class="kv"><span class="k">来源</span><span class="v">' + esc(r.app.origin) + '</span></div>';
      html += '<div class="kv"><span class="k">启动地址</span><span class="v">' + esc(r.app.start_url) + '</span></div>';
      html += '<div class="kv"><span class="k">状态</span><span class="v">' + (r.running ? '运行中' : '未运行') + '</span></div>';
      html += '</div>';
      // 权限按族分组展示：分组只影响展示，授权仍是 perm_grants 里的逐条记录。
      var fams = r.perm_families || [];
      var byFam = {}, ids = [];
      for (var i = 0; i < r.perms.length; i++) {
        var p = r.perms[i];
        var fid = p.family || 'other';
        if (!byFam[fid]) { byFam[fid] = []; ids.push(fid); }
        byFam[fid].push(p);
      }
      var ordered = orderFamilies(fams, ids);
      var undeclared = 0;
      for (var g = 0; g < ordered.length; g++) {
        var fam = ordered[g];
        var list = byFam[fam.id];
        var active = 0, shown = '', hidden = '', nHidden = 0;
        for (var k = 0; k < list.length; k++) {
          var q = list[k];
          var canOpen = q.baseline || q.declared;
          if (q.granted) { active++; }
          // 未声明项默认折叠：灰开关点不动、只会把页面撑长；但计数必须露出来（不能显得没这项）。
          // 展开状态按 (应用, 族) 记，切到另一个应用不会连带展开。
          var unfoldKey = appId + ':' + fam.id;
          if (!canOpen && fam.id !== 'svc' && !state.showUndecl[unfoldKey]) { hidden += permRow(q); nHidden++; }
          else { shown += permRow(q); }
        }
        // 分母 = 本组全部权限（含未声明的），所以「已生效 2/4」= 这组 4 项里 2 项生效。
        html += '<div class="section">' + esc(fam.label) +
                ' <span class="badge">已生效 ' + active + '/' + list.length + '</span></div><div class="card">';
        if (fam.id === 'svc') {
          html += '<div class="pdesc" style="margin-bottom:6px">这一族会在你机器上运行应用自带的程序：' +
                  '壳只负责启动与转发，可执行文件由你在系统文件框里选定，壳记住确认过的启动参数。</div>';
        }
        html += shown;
        if (nHidden) {
          undeclared += nHidden;
          html += '<div class="perm"><div class="grow"><div class="pdesc">还有 ' + nHidden +
                  ' 项未在 manifest 声明（不能开启）</div></div>' +
                  '<button class="ghost" data-undecl="' + esc(fam.id) + '">显示</button></div>';
        }
        html += '</div>';
      }
      if (undeclared) {
        html += '<div class="banner info">有 ' + undeclared + ' 项权限还没在应用的 manifest 里声明（灰色、不能开）。' +
                '先让应用更新：<button id="btnManifestUpdate" style="margin-left:8px">检查更新</button></div>';
      }
      html += '<div class="section">目录授权（Data Root 内 + 用户选择的外部目录）</div><div class="card" id="dirsBox"></div>';
      html += '<div class="section">浮层窗口（桌面歌词等）</div><div class="card" id="winBox"></div>';
      html += '<div class="section">全局快捷键（关闭应用即失效）</div><div class="card" id="hotkeyBox"></div>';
      html += '<div class="section">网络主机与下载类型</div><div class="card" id="netBox"></div>';
      html += '<div class="section">插件（本机进程，端口由壳分配）</div><div class="card" id="svcBox"></div>';
      html += '<div class="section">下载（进行中 / 失败；已完成可展开）</div><div class="card" id="dlBox"></div>';
      html += '<div class="section">缓存</div><div class="card" id="cacheBox"></div>';
      html += '<div class="btnrow"><button class="danger" id="revokeAll">一键全部撤销</button></div>';
      $('main').innerHTML = html;

      renderDirs(r.dirs);
      renderOverlays(r.windows);
      renderHotkeys(r.hotkeys);
      renderNetHosts(r);
      renderServices(r);
      renderDownloads(r);
      renderCache(r);
      var mu = $('btnManifestUpdate');
      if (mu) {
        mu.onclick = function () {
          setCheckBusy(true);
          checkApp(appId, {});
        };
      }
      var un = $('main').querySelectorAll('button[data-undecl]');
      for (var u = 0; u < un.length; u++) {
        (function (el) {
          el.onclick = function () {
            state.showUndecl[appId + ':' + el.getAttribute('data-undecl')] = true;
            renderPerms(appId);
          };
        })(un[u]);
      }
      var sws = $('main').querySelectorAll('.switch[data-perm]');
      for (var k = 0; k < sws.length; k++) {
        (function (el) {
          if (el.getAttribute('data-baseline') === '1') { return; }
          if (el.getAttribute('data-declared') !== '1') { return; }
          var toggle = function () {
            var perm = el.getAttribute('data-perm');
            var on = !el.classList.contains('on');
            host('apps.set_perm', { app_id: appId, perm: perm, granted: on }).then(function () {
              el.classList.toggle('on', on);
              if (perm === 'fs.dir.request' || perm === 'fs.dir.external' ||
                  perm === 'win.overlay' || perm === 'hotkey.global' ||
                  perm === 'net.fetch' || perm === 'net.download') {
                reloadPerms(appId);
              }
            }).catch(function (e) { toastErr(e); });
          };
          el.onclick = toggle;
          el.onkeydown = function (e) { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); toggle(); } };
        })(sws[k]);
      }
      $('revokeAll').onclick = function () {
        if (!window.confirm('撤销该应用全部期望权限、外部/申请目录与浮层窗口？')) { return; }
        host('apps.revoke_all', { app_id: appId }).then(function () { reloadPerms(appId); })
          .catch(function (e) { toastErr(e); });
      };
    }).catch(function (e) { toastErr(e); });
  }
  function reloadPerms(appId) {
    host('apps.perms', { app_id: appId }).then(function (r) {
      state.current = r;
      var box = document.getElementById('dirsBox');
      if (box) { renderDirs(r.dirs); }
      renderOverlays(r.windows);
      renderHotkeys(r.hotkeys);
      renderNetHosts(r);
      renderServices(r);
      renderDownloads(r);
      renderCache(r);
      var sws = $('main').querySelectorAll('.switch[data-perm]');
      for (var i = 0; i < sws.length; i++) {
        var el = sws[i];
        if (el.getAttribute('data-baseline') === '1') { continue; }
        var perm = el.getAttribute('data-perm');
        var g = null;
        for (var j = 0; j < r.perms.length; j++) { if (r.perms[j].perm === perm) { g = r.perms[j].granted; } }
        el.classList.toggle('on', !!g);
      }
    }).catch(function (e) { toastErr(e); });
  }
  function renderDirs(dirs) {
    var box = document.getElementById('dirsBox');
    if (!box) { return; }
    var html = '';
    for (var i = 0; i < dirs.length; i++) {
      var d = dirs[i];
      var kind = d.root_kind === 'external'
        ? '<span class="badge">外部</span>'
        : (d.source === 'own' ? '<span class="badge ok">自有</span>' : '<span class="badge">申请</span>');
      var stale = d.stale ? ' <span class="badge">目录已失效</span>' : '';
      var rm = d.source === 'own' ? '' : '<button class="ghost" data-grant="' + esc(d.grant_id) + '">撤销</button>';
      var check = d.root_kind === 'external'
        ? '<button class="ghost" data-check="' + esc(d.grant_id) + '">重新检查</button>' : '';
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(d.label) + ' ' + kind +
              ' <span class="badge">' + esc(d.mode) + '</span>' + stale + '</div>' +
              '<div class="pdesc">' + esc(d.display_path || d.rel_path) + '</div></div>' + check + rm + '</div>';
    }
    if (!dirs.length) { html += '<div class="pdesc">还没有目录授权</div>'; }
    html += '<div class="row" style="display:flex;gap:8px;margin-top:10px">' +
            '<input type="text" id="slugInput" placeholder="新共享目录名，如 music" style="flex:1">' +
            '<button id="addDir">添加</button></div>' +
            '<div class="pdesc" style="margin-top:6px">外部目录（如 D:\\Music）只能由应用运行时发起选择，壳弹系统目录框，绝不自动授权。</div>';
    box.innerHTML = html;
    var rms = box.querySelectorAll('button[data-grant]');
    for (var k = 0; k < rms.length; k++) {
      (function (el) {
        el.onclick = function () {
          host('apps.remove_dir', { grant_id: el.getAttribute('data-grant') }).then(function () {
            reloadPerms(state.current.app.app_id);
          }).catch(function (e) { toastErr(e); });
        };
      })(rms[k]);
    }
    var checks = box.querySelectorAll('button[data-check]');
    for (var c = 0; c < checks.length; c++) {
      (function (el) {
        el.onclick = function () {
          host('apps.check_dir', { grant_id: el.getAttribute('data-check') }).then(function (r) {
            toastInfo(r.ok ? '目录可访问' : '目录已失效，请让应用重新选择');
            reloadPerms(state.current.app.app_id);
          }).catch(function (e) { toastErr(e); });
        };
      })(checks[c]);
    }
    var addBtn = document.getElementById('addDir');
    if (addBtn) {
      addBtn.onclick = function () {
        var slug = document.getElementById('slugInput').value.trim();
        if (!slug) { return; }
        host('apps.add_dir', { app_id: state.current.app.app_id, slug: slug, mode: 'rw' })
          .then(function () { reloadPerms(state.current.app.app_id); })
          .catch(function (e) { toastErr(e); });
      };
    }
  }

  // ---------- 网络主机 / 下载 / 缓存（v0.3） ----------

  function fmtBytes(n) {
    if (n == null) { return '—'; }
    if (n >= 1073741824) { return (n / 1073741824).toFixed(1) + ' GB'; }
    if (n >= 1048576) { return (n / 1048576).toFixed(1) + ' MB'; }
    if (n >= 1024) { return Math.round(n / 1024) + ' KB'; }
    return n + ' B';
  }
  function renderNetHosts(r) {
    var box = document.getElementById('netBox');
    if (!box) { return; }
    var appId = r.app.app_id;
    var declared = r.app.declared_hosts || [];
    var approved = r.net_hosts || [];
    var html = '<div class="pdesc">manifest 声明（只读）：' +
               (declared.length ? esc(declared.join('、')) : '无') + '</div>';
    if (!approved.length) {
      html += '<div class="pdesc" style="margin-top:6px">还没有运行时批准的主机。' +
              '应用访问私有地址时会请求你确认；你也可以在应用设置里重新发起。</div>';
    }
    for (var i = 0; i < approved.length; i++) {
      var h = approved[i];
      html += '<div class="perm"><div class="grow"><div class="pname">' +
              esc(h.scheme + '://' + h.host + ':' + h.port) +
              ' <span class="badge">已批准</span></div></div>' +
              '<button class="ghost" data-net="' + esc(h.host) + '" data-port="' + h.port +
              '" data-scheme="' + esc(h.scheme) + '">撤销</button></div>';
    }
    var types = r.net_types || [];
    html += '<div class="pdesc" style="margin-top:10px">下载类型：音频 / 视频 / 图片 / PDF / 文本默认允许；' +
            '压缩包与其它文件需要应用申请、你确认后才可下载。</div>';
    if (!types.length) {
      html += '<div class="pdesc" style="margin-top:6px">还没有额外类型批准。</div>';
    }
    for (var t = 0; t < types.length; t++) {
      var k = types[t].kind;
      var label = k === '*' ? '任意非可执行文件'
                : (k === 'archive' ? '压缩包（zip/rar/7z/tar/gz…）' : '其它非可执行文件');
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(label) +
              ' <span class="badge">已批准</span></div></div>' +
              '<button class="ghost" data-type="' + esc(k) + '">撤销</button></div>';
    }
    box.innerHTML = html;
    var btns = box.querySelectorAll('button[data-net]');
    for (var k = 0; k < btns.length; k++) {
      (function (el) {
        el.onclick = function () {
          host('apps.net_revoke', {
            app_id: appId,
            host: el.getAttribute('data-net'),
            port: parseInt(el.getAttribute('data-port'), 10),
            scheme: el.getAttribute('data-scheme')
          }).then(function () { reloadPerms(appId); }).catch(function (e) { toastErr(e); });
        };
      })(btns[k]);
    }
    var tbtns = box.querySelectorAll('button[data-type]');
    for (var q = 0; q < tbtns.length; q++) {
      (function (el) {
        el.onclick = function () {
          host('apps.net_type_revoke', { app_id: appId, kind: el.getAttribute('data-type') })
            .then(function () { reloadPerms(appId); }).catch(function (e) { toastErr(e); });
        };
      })(tbtns[q]);
    }
  }
  /* 插件（带本机进程，v0.4 svc.*）：面板只负责「看状态 / 停止 / 忘记」。
   * 启动权仍只在应用手里——只有它带回来的参数 hash 能跟用户确认过的一致。 */
  function renderServices(r) {
    var box = document.getElementById('svcBox');
    if (!box) { return; }
    var appId = r.app.app_id;
    var list = r.services || [];
    if (!list.length) {
      box.innerHTML = '<div class="pdesc">这个应用没有专有插件。' +
        '应用声明了插件时（例如存储后端/本机缓存），会在这里显示状态。</div>';
      return;
    }
    var html = '';
    for (var i = 0; i < list.length; i++) {
      var s = list[i];
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(s.id) +
        ' <span class="badge">' + (s.running ? '运行中' : '已确认，未启动') + '</span></div>' +
        '<div class="pdesc">由应用自己安装与启动；壳按你确认过的参数拉起它，端口不写进任何配置。' +
        '忘记后会删除确认记录（不会删除程序本身）。</div></div>' +
        '<button class="ghost" data-svc-stop="' + esc(s.id) + '"' + (s.running ? '' : ' disabled') + '>停止</button>' +
        '<button class="danger" data-svc-forget="' + esc(s.id) + '">忘记</button></div>';
    }
    box.innerHTML = html;
    var stops = box.querySelectorAll('button[data-svc-stop]');
    for (var a = 0; a < stops.length; a++) {
      (function (el) {
        el.onclick = function () {
          host('svc.panel_stop', { app_id: appId, id: el.getAttribute('data-svc-stop') })
            .then(function () { toastInfo('已停止；应用下次使用会自动重新拉起'); reloadPerms(appId); })
            .catch(function (e) { toastErr(e); });
        };
      })(stops[a]);
    }
    var forgets = box.querySelectorAll('button[data-svc-forget]');
    for (var b = 0; b < forgets.length; b++) {
      (function (el) {
        el.onclick = function () {
          var id = el.getAttribute('data-svc-forget');
          if (!window.confirm('忘记扩展「' + id + '」？\n会停止进程并删除壳里的确认记录（不会删除程序本身）；应用下次使用需要你重新确认。')) {
            return;
          }
          host('svc.panel_forget', { app_id: appId, id: id })
            .then(function () { toastInfo('已忘记扩展：' + id); reloadPerms(appId); })
            .catch(function (e) { toastErr(e); });
        };
      })(forgets[b]);
    }
  }
  function downloadName(rel) {    var parts = String(rel || '').split('/');
    return parts[parts.length - 1] || rel || '';
  }
  function renderDownloads(r) {
    var box = document.getElementById('dlBox');
    if (!box) { return; }
    var appId = r.app.app_id;
    var all = r.downloads || [];
    var doneCount = 0;
    for (var c = 0; c < all.length; c++) { if (all[c].status === 'done') { doneCount++; } }
    var list = state.dlShowDone ? all : all.filter(function (d) { return d.status !== 'done'; });
    if (!list.length && !doneCount) {
      box.innerHTML = '<div class="pdesc">还没有下载记录。</div>';
      return;
    }
    var html = '';
    for (var i = 0; i < list.length; i++) {
      var d = list[i];
      var badge = d.status === 'done' ? '<span class="badge ok">完成</span>'
                : d.status === 'running' ? '<span class="badge">下载中</span>'
                : d.status === 'paused' ? '<span class="badge">已暂停（可续传）</span>'
                : d.status === 'cancelled' ? '<span class="badge">已取消</span>'
                : d.status === 'interrupted' ? '<span class="badge">已中断（可续传）</span>'
                : '<span class="badge">失败</span>';
      var progress = (d.status === 'running' || d.status === 'paused')
        ? fmtBytes(d.received) + ' / ' + fmtBytes(d.total) : fmtBytes(d.size);
      var meta = [d.host, progress, d.kind, d.resumable ? '可续传' : '',
                  d.sha8 ? ('#' + d.sha8) : '']
        .filter(function (x) { return !!x; }).join(' · ');
      html += '<div class="perm"><div class="grow"><div class="pname">' +
              esc(downloadName(d.rel_path)) + ' ' + badge + '</div>' +
              '<div class="pdesc">' + esc(meta) + (d.error ? (' · ' + esc(d.error)) : '') +
              '</div></div>' +
              (d.status === 'done'
                ? '<button class="ghost" data-reveal="' + esc(d.download_id) + '">定位</button>'
                : '') +
              '<button class="ghost" data-dl="' + esc(d.download_id) + '">删除</button></div>';
    }
    if (doneCount) {
      html += '<div class="perm"><div class="grow"><div class="pdesc">已完成 ' + doneCount +
              ' 条（记录只保留 24 小时；文件按目录授权管理，可在应用里查看）</div></div>' +
              '<button class="ghost" id="dlToggleDone">' + (state.dlShowDone ? '收起' : '展开') + '</button></div>';
    }
    box.innerHTML = html;
    var reveals = box.querySelectorAll('button[data-reveal]');
    for (var a = 0; a < reveals.length; a++) {
      (function (el) {
        el.onclick = function () {
          host('dl.reveal', { app_id: appId, download_id: el.getAttribute('data-reveal') })
            .catch(function (e) { toastErr(e); });
        };
      })(reveals[a]);
    }
    var dels = box.querySelectorAll('button[data-dl]');
    for (var b = 0; b < dels.length; b++) {
      (function (el) {
        el.onclick = function () {
          if (!window.confirm('删除这条下载记录及其文件？')) { return; }
          host('dl.delete', { app_id: appId, download_id: el.getAttribute('data-dl') })
            .then(function () { reloadPerms(appId); })
            .catch(function (e) { toastErr(e); });
        };
      })(dels[b]);
    }
    var tg = document.getElementById('dlToggleDone');
    if (tg) {
      tg.onclick = function () {
        state.dlShowDone = !state.dlShowDone;
        renderDownloads(r);
      };
    }
  }
  function renderCache(r) {
    var box = document.getElementById('cacheBox');
    if (!box) { return; }
    var appId = r.app.app_id;
    var bytes = r.cache_bytes || 0;
    box.innerHTML = '<div class="perm"><div class="grow"><div class="pname">缓存占用</div>' +
      '<div class="pdesc">' + esc(fmtBytes(bytes)) +
      '（只统计 apps/&lt;app_id&gt;/data/cache）</div></div>' +
      '<button class="ghost" id="clearCache">清理</button></div>';
    $('clearCache').onclick = function () {
      host('apps.cache_clear', { app_id: appId }).then(function (res) {
        if (res && res.deferred) { toastInfo('应用正在运行，已请求它自己清理缓存。'); }
        else { toastInfo('缓存已清理。'); }
        reloadPerms(appId);
      }).catch(function (e) { toastErr(e); });
    };
  }

  // ---------- 浮层窗口（R4） ----------
  function renderOverlays(windows) {
    var box = document.getElementById('winBox');
    if (!box) { return; }
    var appId = state.current.app.app_id;
    var list = (windows || []).filter(function (w) { return w.window_id !== 'main'; });
    if (!list.length) {
      box.innerHTML = '<div class="pdesc">没有浮层窗口。应用申请桌面歌词窗后会出现在这里，可从这里关闭或收回穿透态。</div>';
      return;
    }
    var html = '';
    for (var i = 0; i < list.length; i++) {
      var w = list[i];
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(w.name) +
              ' <span class="badge">' + (w.click_through ? '已穿透（不可点击）' : '可点击') + '</span>' +
              ' <span class="badge">' + (w.topmost ? '置顶' : '普通') + '</span></div>' +
              '<div class="pdesc">' + esc(w.window_id) + '</div></div>' +
              '<button class="ghost" data-win="' + esc(w.window_id) + '" data-act="toggle_click_through">切换穿透</button>' +
              '<button class="ghost" data-win="' + esc(w.window_id) + '" data-act="close">关闭</button></div>';
    }
    box.innerHTML = html;
    var btns = box.querySelectorAll('button[data-win]');
    for (var k = 0; k < btns.length; k++) {
      (function (el) {
        el.onclick = function () {
          host('win.control', { app_id: appId, window_id: el.getAttribute('data-win'), action: el.getAttribute('data-act') })
            .then(function () { reloadPerms(appId); })
            .catch(function (e) { toastErr(e); });
        };
      })(btns[k]);
    }
  }

  // ---------- 全局快捷键（R10） ----------
  var HOTKEY_ACTIONS = [
    ['play_pause', '播放 / 暂停'], ['next', '下一首'], ['prev', '上一首'],
    ['vol_up', '音量 +'], ['vol_down', '音量 -'], ['mute', '静音'],
    ['lyric_toggle', '桌面歌词'], ['window_show', '唤出窗口']
  ];
  function hotkeyActionLabel(action) {
    for (var i = 0; i < HOTKEY_ACTIONS.length; i++) {
      if (HOTKEY_ACTIONS[i][0] === action) { return HOTKEY_ACTIONS[i][1]; }
    }
    return action;
  }
  function renderHotkeys(bindings) {
    var box = document.getElementById('hotkeyBox');
    if (!box) { return; }
    var appId = state.current.app.app_id;
    var html = '';
    for (var i = 0; i < (bindings || []).length; i++) {
      var b = bindings[i];
      var stateBadge = b.registered ? '<span class="badge ok">已注册</span>' : '<span class="badge">未注册</span>';
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(b.accelerator) + ' ' + stateBadge +
              '</div><div class="pdesc">' + esc(hotkeyActionLabel(b.action)) +
              (b.title ? ' · ' + esc(b.title) : '') + '</div></div>' +
              '<button class="ghost" data-binding="' + esc(b.binding_id) + '">移除</button></div>';
    }
    if (!(bindings || []).length) { html += '<div class="pdesc">还没有全局快捷键</div>'; }
    var opts = '';
    for (var j = 0; j < HOTKEY_ACTIONS.length; j++) {
      opts += '<option value="' + HOTKEY_ACTIONS[j][0] + '">' + HOTKEY_ACTIONS[j][1] + '</option>';
    }
    html += '<div class="row" style="display:flex;gap:8px;margin-top:10px">' +
            '<input type="text" id="hotkeyInput" placeholder="如 Ctrl+Alt+Space" style="flex:1">' +
            '<select id="hotkeyAction">' + opts + '</select>' +
            '<button id="addHotkey">添加</button></div>' +
            '<div class="pdesc" style="margin-top:6px">系统级快捷键只在应用窗口打开时占用；' +
            '被其它程序占用会提示冲突，换一个组合即可。壳保留 Ctrl+Alt+L 用于收回歌词窗穿透态。</div>';
    box.innerHTML = html;
    var rms = box.querySelectorAll('button[data-binding]');
    for (var k = 0; k < rms.length; k++) {
      (function (el) {
        el.onclick = function () {
          host('apps.unbind_hotkey', { app_id: appId, binding_id: el.getAttribute('data-binding') })
            .then(function () { reloadPerms(appId); })
            .catch(function (e) { toastErr(e); });
        };
      })(rms[k]);
    }
    var addBtn = document.getElementById('addHotkey');
    if (addBtn) {
      addBtn.onclick = function () {
        var acc = document.getElementById('hotkeyInput').value.trim();
        var act = document.getElementById('hotkeyAction').value;
        if (!acc) { return; }
        host('apps.bind_hotkey', { app_id: appId, accelerator: acc, action: act })
          .then(function () { reloadPerms(appId); })
          .catch(function (e) { toastErr(e); });
      };
    }
  }

  // ---------- 提示 ----------
  function toastErr(e) {
    toastBanner('err', (e && (e.message || e.code)) || '操作失败');
  }
  function toastInfo(msg) { toastBanner('info', msg); }
  function toastBanner(kind, msg) {
    var wrap = $('toasts');
    if (!wrap) { return; }
    var el = document.createElement('div');
    el.className = 'toast ' + kind;
    el.setAttribute('role', 'status');
    el.textContent = msg;
    wrap.appendChild(el);
    while (wrap.children.length > 3) { wrap.removeChild(wrap.firstChild); }
    setTimeout(function () {
      el.classList.add('out');
      setTimeout(function () { el.remove(); }, 180);
    }, 3800);
  }
  function showAlert(msg) {
    var old = document.getElementById('alertBar');
    if (old) { old.remove(); }
    var bar = document.createElement('div');
    bar.id = 'alertBar';
    bar.className = 'banner warn';
    bar.style.cssText = 'position:fixed;left:10px;right:10px;top:10px;z-index:400;' +
                        'box-shadow:var(--shadow);margin:0;';
    bar.textContent = msg;
    bar.onclick = function () { bar.remove(); };
    document.body.appendChild(bar);
    setTimeout(function () { bar.remove(); }, 8000);
  }

  // ---------- 拖动窗口 / 改尺寸 ----------
  function setSide(side, grips) {
    state.side = side || 'bottom';
    var allowed = grips || {
      bottom: ['n','w','e','nw','ne'],
      top:    ['s','w','e','sw','se'],
      left:   ['e','n','s','ne','se'],
      right:  ['w','n','s','nw','sw']
    }[state.side] || ['n','s','e','w','ne','nw','se','sw'];
    var box = $('grips');
    box.innerHTML = '';
    allowed.forEach(function (d) {
      var g = document.createElement('div');
      g.className = 'grip g-' + d;
      g.setAttribute('data-dir', d);
      box.appendChild(g);
    });
  }
  var rz = null;
  function onRzMove(e) {
    if (!rz) { return; }
    rz.dx = e.screenX - rz.sx;
    rz.dy = e.screenY - rz.sy;
    if (rz.raf) { return; }
    rz.raf = requestAnimationFrame(function () {
      rz.raf = 0;
      if (!rz) { return; }
      host('panel.resize_move', { dx: rz.dx, dy: rz.dy }).catch(softFail);
    });
  }
  function onRzEnd() {
    if (!rz) { return; }
    if (rz.raf) { cancelAnimationFrame(rz.raf); }
    rz = null;
    window.removeEventListener('pointermove', onRzMove);
    window.removeEventListener('pointerup', onRzEnd);
    window.removeEventListener('pointercancel', onRzEnd);
    host('panel.resize_end', {}).catch(softFail);
  }
  $('grips').addEventListener('pointerdown', function (e) {
    var grip = e.target.closest('.grip');
    if (!grip || e.button !== 0 || state.maximized) { return; }
    e.preventDefault();
    rz = { dir: grip.getAttribute('data-dir'), sx: e.screenX, sy: e.screenY, dx: 0, dy: 0, raf: 0 };
    try { grip.setPointerCapture(e.pointerId); } catch (err) { softFail(err); }
    window.addEventListener('pointermove', onRzMove);
    window.addEventListener('pointerup', onRzEnd);
    window.addEventListener('pointercancel', onRzEnd);
    host('panel.resize_start', { dir: rz.dir }).catch(softFail);
  });

  // 头部空白处按住可拖动窗口（按钮 / 输入框除外）。
  $('hd').addEventListener('pointerdown', function (e) {
    if (e.button !== 0) { return; }
    if (e.target.closest('button, input, kbd, .tile, .menu, .search')) { return; }
    host('panel.drag_start', {}).catch(softFail);
  });
  // 双击标题区 = 最大化 / 还原（与音匣 / Windows 标题栏手感一致）。
  $('hd').addEventListener('dblclick', function (e) {
    if (e.target.closest('button, input, kbd, .tile, .menu, .search')) { return; }
    toggleMax();
  });

  // ---------- 键盘 ----------
  function focusableTiles() {
    return Array.prototype.slice.call(document.querySelectorAll('.tile'));
  }
  function moveTileFocus(dir) {
    var tiles = focusableTiles();
    if (!tiles.length) { return; }
    var cur = document.activeElement;
    if (!cur || !cur.classList || !cur.classList.contains('tile')) { tiles[0].focus(); return; }
    var cr = cur.getBoundingClientRect();
    var cx = cr.left + cr.width / 2, cy = cr.top + cr.height / 2;
    var best = null, bestScore = Infinity;
    for (var i = 0; i < tiles.length; i++) {
      var t = tiles[i];
      if (t === cur) { continue; }
      var r = t.getBoundingClientRect();
      var dx = (r.left + r.width / 2) - cx;
      var dy = (r.top + r.height / 2) - cy;
      var ok = dir === 'left' ? dx < -4 : dir === 'right' ? dx > 4
             : dir === 'up' ? dy < -4 : dy > 4;
      if (!ok) { continue; }
      var score = (dir === 'left' || dir === 'right')
        ? Math.abs(dx) + Math.abs(dy) * 2.4
        : Math.abs(dy) + Math.abs(dx) * 2.4;
      if (score < bestScore) { bestScore = score; best = t; }
    }
    if (best) { best.focus(); }
  }
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Escape') {
      if (menuEl) { closeMenu(); return; }
      if (state.view === 'update') { leaveUpdate(); return; }
      if (state.view === 'updates') { renderList(); return; }
      if (state.view !== 'list') {
        // 安装页有后台拉取要顺手取消；关于页没有后台动作，直接回列表。
        if (state.view !== 'about') { host('install.cancel', {}).catch(softFail); }
        renderList();
        return;
      }
      var s = $('search');
      if (document.activeElement === s && s.value) {
        s.value = ''; state.q = ''; renderList(); return;
      }
      host('panel.hide', {}).catch(softFail);
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      if (state.view !== 'list') { return; }
      e.preventDefault(); $('search').focus(); $('search').select(); return;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'n') {
      e.preventDefault(); renderInstall(); return;
    }
    if (e.target && e.target.id === 'search' && e.key === 'Enter') {
      var apps = visibleApps();
      if (apps.length) { openApp(apps[0].app_id); }
      return;
    }
    if (e.target && e.target.id === 'search' && e.key === 'ArrowDown') {
      e.preventDefault();
      var tiles = focusableTiles();
      if (tiles.length) { tiles[0].focus(); }
      return;
    }
    var cur = document.activeElement;
    if (cur && cur.classList && cur.classList.contains('tile')) {
      if (e.key === 'ArrowLeft') { e.preventDefault(); moveTileFocus('left'); }
      else if (e.key === 'ArrowRight') { e.preventDefault(); moveTileFocus('right'); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); moveTileFocus('up'); }
      else if (e.key === 'ArrowDown') { e.preventDefault(); moveTileFocus('down'); }
      else if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); cur.click(); }
      else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
        e.preventDefault();
        var r = cur.getBoundingClientRect();
        if (cur.getAttribute('data-id')) {
          showAppMenu(r.left + 8, r.top + 8, cur.getAttribute('data-id'));
        }
      }
    }
  });
  window.addEventListener('blur', closeMenu);

  // ---------- 静态按钮 ----------
  // 右上角窗控（与音匣标题栏一致）：最小化 / 最大化·还原 / 关闭。
  // 最小化与关闭都只是收起面板，托盘图标保留；真正退出在托盘右键菜单。
  var WIN_ICON_MAX =
    '<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">' +
    '<rect x="1.5" y="1.5" width="7" height="7" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>';
  var WIN_ICON_RESTORE =
    '<svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">' +
    '<rect x="1.5" y="3.5" width="5" height="5" fill="none" stroke="currentColor" stroke-width="1.2"/>' +
    '<path d="M3.5 3.5V1.5h5v5h-2" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>';
  function setMaximized(on) {
    state.maximized = !!on;
    var b = $('winMax');
    if (b) { b.innerHTML = state.maximized ? WIN_ICON_RESTORE : WIN_ICON_MAX; }
    document.documentElement.classList.toggle('win-maximized', state.maximized);
  }
  function toggleMax() {
    host('panel.toggle_maximize', {}).then(function (r) {
      if (r && 'maximized' in r) { setMaximized(!!r.maximized); }
    }).catch(function (e) { toastErr(e); });
  }
  // 最小化 / 关闭同样的动作：收起面板（隐藏到托盘），与 Esc / 失焦收起一致。
  $('winMin').onclick = function () { host('panel.hide', {}).catch(softFail); };
  $('winMax').onclick = function () { toggleMax(); };
  $('winClose').onclick = function () { host('panel.hide', {}).catch(softFail); };
  $('btnMore').onclick = function (e) {
    var r = e.currentTarget.getBoundingClientRect();
    showShellMenu(r.right - 200, r.top - 4);
  };
  $('btnUpdates').onclick = function () { renderUpdates(); };
  $('hdBack').onclick = function () {
    if (state.view === 'list') { return; }
    if (state.view === 'update') { leaveUpdate(); return; }
    if (state.view !== 'about') { host('install.cancel', {}).catch(softFail); }
    renderList();
  };
  $('search').oninput = function () {
    state.q = $('search').value;
    if (state.view === 'list') { renderList(); }
  };
  $('searchWrap').addEventListener('click', function (e) {
    if (e.target.closest('.sico')) { $('search').focus(); }
  });

  // 内核 → 面板 的推送入口
  window.xshellPanel = {
    onShow: function (o) {
      o = o || {};
      setSide(o.side || state.side, o.grips);
      if (o.theme) { state.theme = o.theme; }
      setVersion(o.version);
      // 自启状态可能被托盘菜单或其他入口改过：每次打开都按壳给的实际状态回填。
      state.autostart = !!o.autostart;
      setMaximized(!!o.maximized);
      applyColorScheme();
      // 每次重新打开都回到主页，不保留上次的搜索词与权限 / 安装子页。
      $('search').value = '';
      state.q = '';
      renderList();
      refresh();
    },
    refresh: function () { if (state.view === 'list') { refresh(); } },
    // 壳发现最大化状态变了（最大化按钮 / 双击标题区 / 拖动还原）就推过来，换「还原」图标。
    onWindowState: function (o) {
      if (o && 'maximized' in o) { setMaximized(!!o.maximized); }
    },
    startInstall: function () { renderInstall(); },
    // 深链（站点上的「在 XShell 中安装」/ `--url`）：壳已校验过，这里只负责预填 + 自动拉取。
    // 注意仍然是「预填」：权限要用户逐项批准，深链不是授权通道。
    onExternalInstall: function (url) {
      renderInstall();
      var el = document.getElementById('url');
      if (el) {
        el.value = url || '';
        el.focus();
      }
      toastInfo('已收到安装链接，正在获取应用信息…');
      doFetch();
    },
    // 托盘「关于 XShell」/ 面板「更多 → 关于」：壳打开面板后推整份信息过来。
    showAbout: function (info) { renderAbout(info); },
    // 回包只认当前这次拉取：重叠请求 / 取消后迟到的结果一律丢掉，别让卡片跟 URL 框对不上。
    onManifest: function (m) {
      if (state.view !== 'install') { return; }
      var req = (m && m.req) || '';
      if (req && req !== state.fetchReq) { return; }
      if (!req && !state.fetchReq) { return; }
      state.fetchReq = '';
      installBusy(false, '');
      renderManifest(m);
    },
    onInstallError: function (info) {
      if (state.view !== 'install') { return; }
      var req = (info && info.req) || '';
      if (req && req !== state.fetchReq) { return; }
      var msg = (typeof info === 'string') ? info : ((info && info.message) || '拉取 manifest 失败');
      state.fetchReq = '';
      // 失败时这次拉取没有任何可安装的东西：旧卡片必须一起清掉，
      // 否则用户会对着「上一个应用」点安装。
      var detail = document.getElementById('instDetail');
      if (detail) { detail.innerHTML = ''; }
      installBusy(false, '<div class="banner err">' + esc(msg) + '</div>');
    },
    // 安装 / 更新提交成功：壳对两者都用 onInstalled，面板按「是不是已装应用」分开收尾。
    onInstalled: function (appId) {
      setCheckBusy(false);
      if (!appLabel(appId)) { renderList(); refresh(); toastInfo('应用已安装。'); return; }
      finishCheck(appId, 'updated');
      if (state.batch && state.batch.results[appId]) { state.batch.results[appId] = 'updated'; }
      delete state.review[appId];
      var back = state.updateFrom === 'updates' || state.view === 'updates';
      state.updateFrom = '';
      if (!back) { flashTile(appId, 'ok'); }
      refresh();
      if (back) { renderUpdates(); resumeBatch(); }
      else { renderList(); }
      toastInfo('「' + appLabel(appId) + '」已更新。');
    },
    // 有更新要重新审批。单个手动检查 → 直接进审批页；批量 → 停在该行等「审阅」；
    // 后台检查 → 只亮磁贴上的点，绝不把用户从当前页面顶走。
    onUpdateAvailable: function (m, appId, currentGrants) {
      setCheckBusy(false);
      var manual = !!state.manual[appId];
      var inBatch = finishCheck(appId, 'review');
      if (!appId) { return; }
      var label = appLabel(appId);
      state.review[appId] = { manifest: m, grants: currentGrants || [] };
      if (inBatch || state.view === 'updates') {
        // 批量视图里不抢视图：这一行出现「审阅」，整批停在这里等确认。
        renderUpdates();
        return;
      }
      if (state.view === 'install' || state.view === 'about') {
        toastInfo((label ? '「' + label + '」' : '有应用') +
                  '申请了新的权限，可在应用列表右键「检查更新」确认。');
        refresh();
        return;
      }
      // 正在看另一个应用的权限页：不把人顶走，只提示（列表上有强调色点可回看）。
      if (state.view === 'perms' && state.current && state.current.app &&
          state.current.app.app_id !== appId) {
        toastInfo((label ? '「' + label + '」' : '有应用') + '有新的权限需要确认。');
        refresh();
        return;
      }
      if (manual) {
        state.updateFrom = '';
        renderUpdate(m, appId, currentGrants);
        return;
      }
      refresh();
      toastInfo((label ? '「' + label + '」' : '有应用') + '有新的权限需要确认。');
    },
    // 壳的待审批槽已被占用：这次检查只排队，不替换用户手里正在确认的那一份。
    // 若占着槽的就是这个应用（缓存里有它），直接从缓存进审阅页，不让人以为「更新没了」。
    onUpdateQueued: function (appId) {
      setCheckBusy(false);
      var manual = !!state.manual[appId];
      finishCheck(appId, 'queued');
      var rv = state.review[appId];
      var here = state.view === 'list'
        || (state.view === 'perms' && state.current && state.current.app &&
            state.current.app.app_id === appId);
      if (manual && rv && here) {
        state.updateFrom = '';
        renderUpdate(rv.manifest, appId, rv.grants);
        return;
      }
      repaint();
      toastInfo('还有一份安装/更新审批在等你处理，先处理它。');
    },
    onUpdateNone: function (appId) {
      setCheckBusy(false);
      var manual = !!state.manual[appId];
      var inBatch = finishCheck(appId, 'latest');
      if (inBatch) { renderUpdates(); nextBatch(); return; }
      // 只有用户主动点的检查才在磁贴上打 ✓；后台 24h 检查不闪（静默更新）。
      if (manual && appId) { flashTile(appId, 'ok'); }
      if (state.view === 'updates') { renderUpdates(); return; }
      if (state.view === 'perms') { toastInfo('已是最新，权限声明没有变化。'); return; }
      repaint();
      if (manual && appId && appLabel(appId)) { toastInfo('「' + appLabel(appId) + '」已是最新。'); }
    },
    onUpdateError: function (appId, msg) {
      // 事件一定带 appId；这里兼容只有一条消息的调用形态。
      if (msg === undefined) { msg = appId; appId = ''; }
      setCheckBusy(false);
      var manual = !!state.manual[appId];
      var inBatch = appId ? finishCheck(appId, 'err') : false;
      if (inBatch) { renderUpdates(); nextBatch(); }
      else if (manual && appId) { flashTile(appId, 'err'); }
      else { repaint(); }
      toastErr({ message: msg || '检查更新失败' });
    },
    onUpdated: function (appId) {
      setCheckBusy(false);
      var manual = !!state.manual[appId];
      var inBatch = finishCheck(appId, 'updated');
      if (!inBatch && manual && appId) { flashTile(appId, 'ok'); }
      refresh();
      if (inBatch) { renderUpdates(); nextBatch(); return; }
      if (state.view === 'updates') { renderUpdates(); }
      if (state.view === 'perms' && state.current && state.current.app &&
          state.current.app.app_id === appId) { reloadPerms(appId); }
    },
    onDownloads: function () {
      if (state.view !== 'perms' || !state.current) { return; }
      host('apps.downloads', { app_id: state.current.app.app_id }).then(function (d) {
        state.current.downloads = d.downloads || [];
        renderDownloads(state.current);
      }).catch(softFail);
    },
    onTheme: function (theme) { state.theme = theme || 'auto'; applyColorScheme(); },
    onAlert: function (msg) { showAlert(msg); }
  };

  $('ver').textContent = '';
  setSide('bottom');
  refresh();
  // 告诉壳「面板已就绪」：早到的深链链接存在壳里，这里主动取走（而不是靠壳硬推）。
  host('panel.ready', {}).then(function (r) {
    if (r && r.external) { window.xshellPanel.onExternalInstall(r.external); }
  }).catch(softFail);
})();
</script>
</body>
</html>"##;

/// 面板 HTML 的可用形态：把品牌标占位换成 `src/icon.rs` 产出的那一份。
///
/// 页头 logo、关于页、托盘图标、exe 图标是**同一个设计的四个出口**；手抄第二份 SVG 迟早和
/// `src/icon.rs` 漂移，所以这里只留占位符，几何 / 配色全部来自图标模块。
pub fn panel_html() -> String {
    let svg = crate::icon::svg_markup();
    PANEL_HTML.replace("<!--brand-logo-->", &svg).replace(
        "<!--about-logo-->",
        &format!(r#"<span class="about-logo">{svg}</span>"#),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_html_has_brand_logo_inlined() {
        let html = panel_html();
        assert!(
            html.contains("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\""),
            "页头品牌标应已内联"
        );
        assert!(!html.contains("<!--brand-logo-->"), "占位符不应残留");
        assert!(!html.contains("<!--about-logo-->"), "关于页占位符不应残留");
        assert!(
            html.contains("class=\"about-logo\""),
            "关于页品牌标应已内联"
        );
    }

    /// 页头窗控与音匣标题栏同口径：最小化 / 最大化·还原 / 关闭。
    /// 最小化与关闭都只收起面板到托盘（托盘图标保留），真正退出在托盘菜单。
    #[test]
    fn panel_header_uses_window_controls() {
        let html = panel_html();
        assert!(html.contains("id=\"winMin\""), "页头应有最小化按钮");
        assert!(html.contains("id=\"winMax\""), "页头应有最大化 / 还原按钮");
        assert!(html.contains("id=\"winClose\""), "页头应有窗口关闭按钮");
        assert!(
            html.contains("host('panel.toggle_maximize'"),
            "最大化应走壳的面板窗控命令"
        );
        assert!(
            html.contains("onWindowState: function (o)"),
            "最大化状态变化要能换回「还原」图标"
        );
        assert!(
            !html.contains("id=\"btnHide\""),
            "旧的「收起」按钮不该继续占页头"
        );
        // 安装 / 壳菜单仍在：安装磁贴 + Ctrl+N，以及页脚的「更多」。
        assert!(html.contains("id=\"addTile\""));
        assert!(html.contains("id=\"btnMore\""));
        assert!(html.contains("id=\"btnMore\" type=\"button\""));
    }

    #[test]
    fn panel_update_feedback_does_not_shift_layout() {
        let html = panel_html();
        // 提示走 body 下的浮层容器，不再 insertBefore 到 main 顶部（那会把磁贴网格顶下去）。
        assert!(html.contains("<div id=\"toasts\" aria-live=\"polite\"></div>"));
        assert!(!html.contains("main.insertBefore(banner"));
        // 单个更新：磁贴图标上的进度环 + 结果徽标（不新增占位元素）。
        assert!(html.contains(".tile.working .ico::after"));
        assert!(html.contains("class=\"resmark"));
        // 批量更新：页头入口 + 独立「更新」页；壳的每个回包都带 app_id，批量才能认领。
        assert!(html.contains("id=\"btnUpdates\""));
        assert!(html.contains("function renderUpdates()"));
        assert!(html.contains("onUpdateQueued: function (appId)"));
    }

    /// 卸载默认保留配置与数据（§4.3）。这条守的是"别又退回一键全删"：
    /// 菜单必须弹带勾选框的对话框，且请求里明确带 purge_config / purge_data。
    #[test]
    fn uninstall_dialog_keeps_config_and_data_by_default() {
        let html = panel_html();
        assert!(html.contains("function openUninstallDialog(appId)"));
        assert!(html.contains("openUninstallDialog(appId);"));
        assert!(
            !html.contains("卸载该应用？将删除其权限、目录数据与本地存储分区"),
            "不得回退成一键全删的 confirm"
        );
        assert!(html.contains("data-opt=\"config\""));
        assert!(html.contains("data-opt=\"data\""));
        assert!(html.contains("purge_config: purgeConfig"));
        assert!(html.contains("purge_data: purgeData"));
        // 勾选框默认不勾：默认保留
        assert!(!html.contains("data-opt=\"config\" checked"));
        assert!(!html.contains("data-opt=\"data\" checked"));
    }

    /// 「其他数据」页：入口、视图、删除命令都得在，否则保留的残留数据就没有出口了。
    #[test]
    fn orphans_view_is_wired() {
        let html = panel_html();
        assert!(html.contains("function renderOrphans()"));
        assert!(html.contains("其他数据…"));
        assert!(html.contains("host('data.orphans', {})"));
        assert!(html.contains("host('data.orphans.remove', { app_id: id })"));
    }

    #[test]
    fn builtin_plugins_and_cos_view_are_wired() {
        let html = panel_html();
        assert!(html.contains("function renderCos()"));
        assert!(html.contains("host('builtins.list', {})"));
        assert!(html.contains("data-builtin=\"cos\""));
        assert!(html.contains("host('cos.save', {"));
        assert!(html.contains("host('backup.create', {})"));
        assert!(html.contains("id=\"cosConnectionId\""));
        assert!(html.contains("id=\"cosSecretId\""));
        assert!(html.contains("id=\"cosSecretKey\""));
        assert!(html.contains("id=\"cosCreateBucket\""));
        assert!(html.contains("host('storage.override.get', { app_id: appId })"));
        assert!(html.contains("host('storage.override.save', {"));
        assert!(html.contains("function openStorageDialog(appId)"));
        assert!(html.contains("data-app-act=\"storage\""));
        assert!(!html.contains("data-cos-save"));
    }
}
