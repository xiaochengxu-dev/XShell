//! 壳本地页（面板 / 安装审批 / 权限详情）。§2「壳 UI 不可被伪装」：一律由壳本地渲染，
//! 绝不加载远程页。页面通过 `window.xshellHost.call(cmd, args)` 与内核通信。

/// 面板 HTML（内嵌，避免额外资源文件与本地协议注册）。
pub const PANEL_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
  :root { --bg:#1b1d21; --card:#26292e; --card2:#2f333a; --fg:#e8eaed; --dim:#9aa0a6;
          --accent:#2f6fed; --ok:#37b06b; --warn:#e0a458; --danger:#e05555; --line:#383c43; }
  * { box-sizing:border-box; -webkit-user-select:none; user-select:none; }
  html,body { margin:0; height:100%; overflow:hidden; }
  body { background:var(--bg); color:var(--fg);
         font:13px/1.45 "Segoe UI","Microsoft YaHei",system-ui,sans-serif; }
  #app { height:100%; display:flex; flex-direction:column; }
  header { padding:12px 14px 10px; border-bottom:1px solid var(--line); flex:none; }
  .row { display:flex; align-items:center; gap:8px; }
  .title { font-size:14px; font-weight:600; flex:1; }
  .muted { color:var(--dim); }
  input[type=text], input[type=search] {
    width:100%; padding:8px 10px; border-radius:8px; border:1px solid var(--line);
    background:var(--card); color:var(--fg); outline:none; -webkit-user-select:text; user-select:text;
  }
  input:focus { border-color:var(--accent); }
  button { font:inherit; color:var(--fg); background:var(--card2); border:1px solid var(--line);
           border-radius:8px; padding:7px 12px; cursor:pointer; }
  button:hover { background:#3a3f47; }
  button.primary { background:var(--accent); border-color:var(--accent); }
  button.primary:hover { background:#3b7bf5; }
  button.ghost { background:transparent; }
  button.danger { color:#ffb4b4; border-color:#5a3333; background:#3a2323; }
  button:disabled { opacity:.5; cursor:default; }
  main { flex:1; overflow-y:auto; padding:10px 12px 16px; }
  main::-webkit-scrollbar { width:8px; }
  main::-webkit-scrollbar-thumb { background:#3a3e46; border-radius:4px; }
  .grid { display:grid; grid-template-columns:repeat(3,1fr); gap:10px; }
  .tile { position:relative; background:var(--card); border:1px solid var(--line); border-radius:12px;
          padding:12px 8px 10px; text-align:center; cursor:pointer; }
  .tile:hover { background:var(--card2); }
  .tile .ico { width:44px; height:44px; margin:0 auto 6px; border-radius:10px; background:#3a3f47;
               display:flex; align-items:center; justify-content:center; overflow:hidden;
               font-size:18px; font-weight:600; color:#cfd3d8; }
  .tile .ico img { width:100%; height:100%; object-fit:cover; }
  .tile .nm { font-size:12px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .dot { position:absolute; top:8px; right:8px; width:8px; height:8px; border-radius:50%;
         background:var(--ok); box-shadow:0 0 0 2px var(--card); }
  .tile.add { border-style:dashed; color:var(--dim); }
  .tile.add .ico { background:transparent; border:1px dashed var(--line); font-size:22px; }
  .section { margin:14px 0 6px; font-size:12px; color:var(--dim); }
  .card { background:var(--card); border:1px solid var(--line); border-radius:12px; padding:12px; }
  .perm { display:flex; gap:10px; align-items:flex-start; padding:9px 0; border-bottom:1px solid var(--line); }
  .perm:last-child { border-bottom:none; }
  .perm .grow { flex:1; min-width:0; }
  .perm .pname { font-weight:600; }
  .perm .pdesc { color:var(--dim); font-size:12px; margin-top:2px; }
  .switch { flex:none; width:38px; height:22px; border-radius:11px; background:#454a52; position:relative;
            cursor:pointer; transition:background .15s; }
  .switch.on { background:var(--accent); }
  .switch.lock { background:#3a3f47; cursor:not-allowed; opacity:.7; }
  .switch::after { content:''; position:absolute; top:2px; left:2px; width:18px; height:18px; border-radius:50%;
                   background:#fff; transition:left .15s; }
  .switch.on::after { left:18px; }
  .badge { font-size:11px; padding:1px 7px; border-radius:8px; border:1px solid var(--line); color:var(--dim); }
  .badge.ok { color:#bfe9d1; border-color:#2c5a41; background:#1f3329; }
  .btnrow { display:flex; gap:8px; margin-top:12px; }
  .btnrow button { flex:1; }
  .kv { display:flex; justify-content:space-between; gap:10px; padding:5px 0; font-size:12px; }
  .kv .k { color:var(--dim); flex:none; }
  .kv .v { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .banner { border-radius:10px; padding:9px 11px; font-size:12px; margin-bottom:10px; }
  .banner.warn { background:#3a3222; border:1px solid #5c4a28; color:#f0d6a8; }
  .banner.err { background:#3a2323; border:1px solid #5a3333; color:#ffc2c2; }
  .banner.info { background:#22303f; border:1px solid #2c4159; color:#bcd6f5; }
  .spinner { width:16px; height:16px; border:2px solid #ffffff33; border-top-color:#fff; border-radius:50%;
             animation:spin .7s linear infinite; display:inline-block; vertical-align:-3px; }
  @keyframes spin { to { transform:rotate(360deg); } }
  .back { cursor:pointer; color:var(--dim); }
  .back:hover { color:var(--fg); }
  .hidden { display:none !important; }
  .menu { position:fixed; z-index:50; background:var(--card2); border:1px solid var(--line); border-radius:10px;
          padding:4px; min-width:150px; box-shadow:0 8px 24px #0008; }
  .menu div { padding:7px 10px; border-radius:6px; cursor:pointer; }
  .menu div:hover { background:#454a52; }
  .menu div.danger { color:#ffb4b4; }
  .empty { color:var(--dim); text-align:center; padding:28px 0; }
</style>
</head>
<body>
<div id="app">
  <header>
    <div class="row" id="hd">
      <div class="title" id="hdTitle">XShell</div>
      <button class="ghost hidden" id="hdBack">返回</button>
    </div>
    <div id="searchWrap" style="margin-top:10px">
      <input type="search" id="search" placeholder="搜索应用…">
    </div>
  </header>
  <main id="main"></main>
</div>

<script>
(function () {
  var state = { view: 'list', apps: [], current: null, manifest: null, q: '',
                reqDirs: [], update: null };
  var $ = function (id) { return document.getElementById(id); };
  var esc = function (s) { return String(s == null ? '' : s).replace(/[&<>"']/g, function (c) {
    return ({ '&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;' })[c]; }); };
  function host(cmd, args) { return window.xshellHost.call(cmd, args); }
  function show(id) { $('hdTitle').textContent = id; }

  // ---------- 视图切换 ----------
  function setView(v) {
    state.view = v;
    $('hdBack').classList.toggle('hidden', v === 'list');
    $('searchWrap').classList.toggle('hidden', v !== 'list');
    closeMenu();
  }

  // ---------- 列表 ----------
  function tileHtml(a) {
    var ico = a.icon ? '<img src="' + esc(a.icon) + '" alt="">'
                     : esc((a.name || '?').slice(0, 1).toUpperCase());
    var dot = a.running ? '<div class="dot"></div>' : '';
    return '<div class="tile" data-id="' + esc(a.app_id) + '">' + dot +
             '<div class="ico">' + ico + '</div>' +
             '<div class="nm" title="' + esc(a.name) + '">' + esc(a.name) + '</div>' +
           '</div>';
  }
  function renderList() {
    setView('list');
    $('hdTitle').textContent = 'XShell';
    var q = state.q.trim().toLowerCase();
    var apps = state.apps.filter(function (a) {
      return !q || (a.name || '').toLowerCase().indexOf(q) >= 0
                || (a.origin || '').toLowerCase().indexOf(q) >= 0;
    });
    var html = '<div class="grid">';
    html += '<div class="tile add" id="addTile"><div class="ico">+</div><div class="nm">安装应用</div></div>';
    for (var i = 0; i < apps.length; i++) { html += tileHtml(apps[i]); }
    html += '</div>';
    if (state.apps.length === 0) {
      html += '<div class="empty">还没有安装任何应用<br>点击「安装应用」以 URL 添加一个 PWA</div>';
    }
    $('main').innerHTML = html;
    $('addTile').onclick = function () { renderInstall(); };
    var tiles = $('main').querySelectorAll('.tile[data-id]');
    for (var j = 0; j < tiles.length; j++) {
      (function (el) {
        el.onclick = function (e) {
          if (e.button !== 0) { return; }
          openApp(el.getAttribute('data-id'));
        };
        el.oncontextmenu = function (e) {
          e.preventDefault();
          showAppMenu(e.clientX, e.clientY, el.getAttribute('data-id'));
        };
      })(tiles[j]);
    }
  }
  function refresh() {
    host('apps.list', {}).then(function (r) {
      state.apps = r.apps || [];
      if (state.view === 'list') { renderList(); }
    }).catch(function (e) { toastErr(e); });
  }
  function openApp(appId) {
    host('apps.open', { app_id: appId }).then(function () {
      state.apps.forEach(function (a) { if (a.app_id === appId) { a.running = true; } });
    }).catch(function (e) { toastErr(e); });
  }

  // ---------- 右键菜单 ----------
  var menuEl = null;
  function closeMenu() { if (menuEl) { menuEl.remove(); menuEl = null; } }
  function showAppMenu(x, y, appId) {
    closeMenu();
    var a = state.apps.filter(function (v) { return v.app_id === appId; })[0] || {};
    var m = document.createElement('div');
    m.className = 'menu';
    m.innerHTML =
      '<div data-a="open">打开</div>' +
      '<div data-a="perms">权限详情</div>' +
      '<div data-a="update">检查更新 / 权限变更</div>' +
      (a.running ? '<div data-a="stop">结束运行</div>' : '') +
      '<div data-a="uninstall" class="danger">卸载删除</div>';
    m.style.left = Math.min(x, window.innerWidth - 160) + 'px';
    m.style.top = Math.min(y, window.innerHeight - 150) + 'px';
    document.body.appendChild(m);
    menuEl = m;
    m.onclick = function (e) {
      var act = e.target.getAttribute('data-a');
      if (!act) { return; }
      closeMenu();
      if (act === 'open') { openApp(appId); }
      else if (act === 'perms') { renderPerms(appId); }
      else if (act === 'update') {
        host('apps.check_update', { app_id: appId }).then(function () {
          toastInfo('正在检查 manifest 更新…');
        }).catch(function (e) { toastErr(e); });
      }
      else if (act === 'stop') { host('apps.stop', { app_id: appId }).then(refresh); }
      else if (act === 'uninstall') {
        if (confirm('卸载该应用？将删除其权限、目录数据与本地存储分区，且不可恢复。')) {
          host('apps.uninstall', { app_id: appId }).then(refresh).catch(function (e) { toastErr(e); });
        }
      }
    };
  }
  document.addEventListener('mousedown', function (e) { if (menuEl && !menuEl.contains(e.target)) { closeMenu(); } });
  document.addEventListener('keydown', function (e) { if (e.key === 'Escape') { closeMenu(); } });
  window.addEventListener('blur', closeMenu);

  // ---------- 安装 ----------
  function renderInstall() {
    setView('install');
    $('hdTitle').textContent = '安装应用';
    state.manifest = null;
    state.reqDirs = [];
    $('main').innerHTML =
      '<div class="card">' +
        '<div class="muted" style="margin-bottom:8px">输入 PWA 的 URL（含 Web App Manifest），壳只解析 manifest，不会执行应用代码。</div>' +
        '<input type="text" id="url" placeholder="https://example.com/app" autofocus>' +
        '<div class="btnrow">' +
          '<button class="primary" id="fetch">获取信息</button>' +
          '<button id="cancel">取消</button>' +
        '</div>' +
        '<div id="instMsg" style="margin-top:10px"></div>' +
      '</div>' +
      '<div id="instDetail"></div>';
    $('url').focus();
    $('cancel').onclick = function () { host('install.cancel', {}); renderList(); };
    $('fetch').onclick = doFetch;
    $('url').onkeydown = function (e) { if (e.key === 'Enter') { doFetch(); } };
  }
  function doFetch() {
    var url = $('url').value.trim();
    if (!url) { return; }
    $('fetch').disabled = true;
    $('instMsg').innerHTML = '<span class="spinner"></span> <span class="muted">正在拉取 manifest…</span>';
    host('install.fetch', { url: url }).catch(function (e) {
      $('fetch').disabled = false;
      $('instMsg').innerHTML = '<div class="banner err">' + esc(e.message || e.code) + '</div>';
    });
  }
  function renderManifest(m) {
    state.manifest = m;
    var container = document.getElementById('instDetail');
    if (!container) { return; }
    var html = '<div class="card" style="margin-top:12px">' +
      '<div class="row"><div class="ico" style="width:40px;height:40px;border-radius:10px;background:#3a3f47;' +
      'display:flex;align-items:center;justify-content:center;overflow:hidden">' +
      (m.icon ? '<img src="' + esc(m.icon) + '" style="width:100%;height:100%;object-fit:cover">'
              : esc((m.name || '?').slice(0, 1))) + '</div>' +
      '<div style="flex:1;min-width:0"><div style="font-weight:600">' + esc(m.name) + '</div>' +
      '<div class="muted" style="font-size:12px;overflow:hidden;text-overflow:ellipsis">' + esc(m.origin) + '</div></div>' +
      '<div class="kv"><span class="k">Manifest</span><span class="v">' + esc(m.manifest_url || '') + '</span></div>' +
      (m.min_shell_version ? '<div class="kv"><span class="k">最低壳版本</span><span class="v">' + esc(m.min_shell_version) + '</span></div>' : '') +
      '</div>';
    if (m.unknown_perms && m.unknown_perms.length) {
      html += '<div class="banner warn" style="margin-top:10px">以下权限本版壳不识别，已忽略：' +
              esc(m.unknown_perms.join('、')) + '</div>';
    }
    html += '<div class="section">申请权限（可逐项批准）</div>';
    if (!m.declared_perms || !m.declared_perms.length) {
      html += '<div class="muted">该应用未声明任何期望权限，将以基线权限运行。</div>';
    } else {
      for (var i = 0; i < m.declared_perms.length; i++) {
        var p = m.declared_perms[i];
        html += '<div class="perm"><div class="grow"><div class="pname">' + esc(p) + '</div>' +
                '<div class="pdesc">' + esc(m.descs[p] || '') + '</div></div>' +
                '<div class="switch on" data-perm="' + esc(p) + '"></div></div>';
      }
    }
    html += '</div>';
    var needsDirs = m.declared_perms && m.declared_perms.indexOf('fs.dir.request') >= 0;
    if (needsDirs) {
      html += '<div class="section">申请共享目录（可选，目录由壳在 Data Root 下创建）</div>' +
              '<div class="card"><div class="row">' +
              '<input type="text" id="reqSlug" placeholder="目录名，如 music" style="flex:1">' +
              '<button id="reqAdd">添加</button></div>' +
              '<div id="reqDirs"></div></div>';
    }
    html += '<div class="card" style="margin-top:12px"><div class="muted" style="font-size:12px">' +
            '基线权限（免审批）：渲染自己的受控窗口、读写应用私有目录、私域快存。</div></div>';
    html += '<div class="btnrow"><button class="primary" id="doInstall">安装</button>' +
            '<button id="cancel2">取消</button></div>';
    container.innerHTML = html;

    var sws = container.querySelectorAll('.switch[data-perm]');
    for (var k = 0; k < sws.length; k++) {
      (function (el) { el.onclick = function () { el.classList.toggle('on'); }; })(sws[k]);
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
      // 只有获批 fs.dir.request 时才带上申请目录（§6.5-3）。
      var dirs = approved.indexOf('fs.dir.request') >= 0 ? state.reqDirs.slice() : [];
      $('doInstall').disabled = true;
      host('install.commit', { approved: approved, dirs: dirs }).catch(function (e) {
        $('doInstall').disabled = false;
        toastErr(e);
      });
    };
    $('cancel2').onclick = function () { host('install.cancel', {}); renderList(); };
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
              '<button class="ghost" data-mode="' + i + '">' + (d.mode === 'rw' ? '改只读' : '改读写') + '</button>' +
              '<button class="ghost" data-rm="' + i + '">移除</button></div>';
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
    html += '</div>';
    html += '<div class="section">批准权限（仅可批准 manifest 已声明的）</div>';
    if (!m.declared_perms || !m.declared_perms.length) {
      html += '<div class="muted">该应用未声明任何期望权限。</div>';
    } else {
      for (var i = 0; i < m.declared_perms.length; i++) {
        var p = m.declared_perms[i];
        var on = (currentGrants || []).indexOf(p) >= 0;
        html += '<div class="perm"><div class="grow"><div class="pname">' + esc(p) + '</div>' +
                '<div class="pdesc">' + esc(m.descs[p] || '') + '</div></div>' +
                '<div class="switch' + (on ? ' on' : '') + '" data-perm="' + esc(p) + '"></div></div>';
      }
    }
    html += '<div class="btnrow"><button class="primary" id="doUpdate">应用更新</button>' +
            '<button id="cancelUpd">暂不更新</button></div>';
    $('main').innerHTML = html;

    var sws = $('main').querySelectorAll('.switch[data-perm]');
    for (var k = 0; k < sws.length; k++) {
      (function (el) { el.onclick = function () { el.classList.toggle('on'); }; })(sws[k]);
    }
    $('doUpdate').onclick = function () {
      var approved = [];
      var on = $('main').querySelectorAll('.switch[data-perm].on');
      for (var t = 0; t < on.length; t++) { approved.push(on[t].getAttribute('data-perm')); }
      $('doUpdate').disabled = true;
      host('install.commit', { approved: approved }).catch(function (e) {
        $('doUpdate').disabled = false;
        toastErr(e);
      });
    };
    $('cancelUpd').onclick = function () { host('install.cancel', {}); renderList(); };
  }

  // ---------- 权限详情 ----------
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
      html += '<div class="section">权限（declared 为上限，granted 为生效）</div><div class="card">';
      for (var i = 0; i < r.perms.length; i++) {
        var p = r.perms[i];
        var sw = p.baseline ? 'switch lock on'
                 : (p.declared ? ('switch' + (p.granted ? ' on' : '')) : 'switch lock');
        var tag = p.baseline ? '<span class="badge ok">基线</span>'
                : (p.declared ? '<span class="badge">已声明</span>' : '<span class="badge">未声明</span>');
        html += '<div class="perm"><div class="grow"><div class="pname">' + esc(p.perm) + ' ' + tag + '</div>' +
                '<div class="pdesc">' + esc(p.desc) + '</div></div>' +
                '<div class="' + sw + '" data-perm="' + esc(p.perm) + '" data-declared="' + (p.declared ? 1 : 0) +
                '" data-baseline="' + (p.baseline ? 1 : 0) + '"></div></div>';
      }
      html += '</div>';
      html += '<div class="section">目录授权（均在 Data Root 内）</div><div class="card" id="dirsBox"></div>';
      html += '<div class="btnrow"><button class="danger" id="revokeAll">一键全部撤销</button></div>';
      $('main').innerHTML = html;

      renderDirs(r.dirs);
      var sws = $('main').querySelectorAll('.switch[data-perm]');
      for (var k = 0; k < sws.length; k++) {
        (function (el) {
          if (el.getAttribute('data-baseline') === '1') { return; }
          if (el.getAttribute('data-declared') !== '1') { return; }
          el.onclick = function () {
            var perm = el.getAttribute('data-perm');
            var on = !el.classList.contains('on');
            host('apps.set_perm', { app_id: appId, perm: perm, granted: on }).then(function () {
              el.classList.toggle('on', on);
              if (perm === 'fs.dir.request') { reloadPerms(appId); }
            }).catch(function (e) { toastErr(e); });
          };
        })(sws[k]);
      }
      $('revokeAll').onclick = function () {
        if (!confirm('撤销该应用全部期望权限与申请型目录？')) { return; }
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
      var sws = $('main').querySelectorAll('.switch[data-perm]');
      for (var i = 0; i < sws.length; i++) {
        var el = sws[i];
        if (el.getAttribute('data-baseline') === '1') { continue; }
        var perm = el.getAttribute('data-perm');
        var g = null;
        for (var j = 0; j < r.perms.length; j++) { if (r.perms[j].perm === perm) { g = r.perms[j].granted; } }
        el.classList.toggle('on', !!g);
      }
    });
  }
  function renderDirs(dirs) {
    var box = document.getElementById('dirsBox');
    if (!box) { return; }
    var html = '';
    for (var i = 0; i < dirs.length; i++) {
      var d = dirs[i];
      var kind = d.source === 'own' ? '<span class="badge ok">自有</span>' : '<span class="badge">申请</span>';
      var rm = d.source === 'own' ? '' : '<button class="ghost" data-grant="' + esc(d.grant_id) + '">移除</button>';
      html += '<div class="perm"><div class="grow"><div class="pname">' + esc(d.label) + ' ' + kind +
              ' <span class="badge">' + esc(d.mode) + '</span></div>' +
              '<div class="pdesc">' + esc(d.rel_path) + '</div></div>' + rm + '</div>';
    }
    html += '<div class="row" style="margin-top:10px">' +
            '<input type="text" id="slugInput" placeholder="新目录名，如 music" style="flex:1">' +
            '<button id="addDir">添加</button></div>';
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

  // ---------- 工具 ----------
  function toastErr(e) {
    toastBanner('err', (e && (e.message || e.code)) || '操作失败');
  }
  function toastInfo(msg) { toastBanner('info', msg); }
  function toastBanner(kind, msg) {
    var banner = document.createElement('div');
    banner.className = 'banner ' + kind;
    banner.style.margin = '10px 0';
    banner.textContent = msg;
    var main = $('main');
    main.insertBefore(banner, main.firstChild);
    setTimeout(function () { banner.remove(); }, 4000);
  }

  // 安全提示（导航拦截等）：固定在面板顶部，不随视图切换丢失。
  function showAlert(msg) {
    var old = document.getElementById('alertBar');
    if (old) { old.remove(); }
    var bar = document.createElement('div');
    bar.id = 'alertBar';
    bar.className = 'banner warn';
    bar.style.cssText = 'position:fixed;left:10px;right:10px;top:10px;z-index:80;' +
                        'box-shadow:0 8px 24px #0007;';
    bar.textContent = msg;
    document.body.appendChild(bar);
    setTimeout(function () { bar.remove(); }, 8000);
  }

  $('search').oninput = function () { state.q = $('search').value; renderList(); };
  $('hdBack').onclick = function () { host('install.cancel', {}); renderList(); };

  // 内核 → 面板 的推送入口
  window.xshellPanel = {
    onShow: function () { refresh(); },
    refresh: function () { if (state.view === 'list') { refresh(); } },
    startInstall: function () { renderInstall(); },
    onManifest: function (m) {
      if (state.view === 'install') { renderManifest(m); }
    },
    onInstallError: function (msg) {
      var el = document.getElementById('instMsg');
      if (el) { el.innerHTML = '<div class="banner err">' + esc(msg) + '</div>'; }
      var f = document.getElementById('fetch');
      if (f) { f.disabled = false; }
    },
    onInstalled: function () { renderList(); refresh(); },
    onUpdateAvailable: function (m, appId, currentGrants) {
      renderUpdate(m, appId, currentGrants);
    },
    onUpdateNone: function () { renderList(); refresh(); toastInfo('已是最新 manifest，无权限变化。'); },
    onUpdateError: function (msg) { toastErr({ message: msg }); },
    onUpdated: function () { renderList(); refresh(); toastInfo('应用信息已更新。'); },
    onAlert: function (msg) { showAlert(msg); }
  };

  refresh();
})();
</script>
</body>
</html>"##;
