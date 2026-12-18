(() => {
  "use strict";
  const android = window.TavernAndroidBridge;
  const base = "/api/v1/environments";
  const states = {
    created: "已创建",
    preparing: "准备中",
    stopped: "已停止",
    starting: "启动中",
    running: "运行中",
    stopping: "停止中",
    updating: "更新中",
    restoring: "恢复中",
    unknown: "需要检查",
  };
  let messages = {},
    envs = [],
    selectedId,
    toastTimer,
    revision = 0;

  const shapes = {
    power: "M12 2v10M6.5 5a9 9 0 1 0 11 0",
    home: "M3 4h7v7H3zM14 4h7v7h-7zM3 15h7v6H3zM14 15h7v6h-7z",
    devices:
      "M11 17H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h13a2 2 0 0 1 2 2v2M5 21h6m-2-4v4M15 10h6q1 0 1 1v9q0 1-1 1h-6q-1 0-1-1v-9q0-1 1-1M17.5 18h1",
    pulse: "M2 12h5l3-9 4 18 3-9h5",
    settings:
      "M9 4l1-2h4l1 2 2 1 2-.2 2 3.5-1.3 2v3.4l1.3 2-2 3.5-2-.2-2 1-1 2h-4l-1-2-2-1-2 .2-2-3.5 1.3-2v-3.4L3 8.3l2-3.5 2 .2zM15.5 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0",
    system: "M4 3h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2M12 17v4M8 21h8",
    light:
      "M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0M12 1v2m0 18v2M1 12h2m18 0h2M4.2 4.2l1.5 1.5m12.6 12.6 1.5 1.5M4.2 19.8l1.5-1.5M18.3 5.7l1.5-1.5",
    dark: "M20.9 13A9 9 0 0 1 11 3a9 9 0 1 0 9.9 10Z",
    refresh: "M20 5v5h-5M4 19v-5h5m11-4a8.3 8.3 0 0 0-15-3M4 14a8.3 8.3 0 0 0 15 3",
    plus: "M5 12h14M12 5v14",
    close: "M6 6l12 12M6 18 18 6",
    more: "M5 12h.05m6.95 0h.05m6.95 0h.05",
    port: "M4 4h16v13H4zM8 8v3m4-3v3m4-3v3M12 17v4M8 21h8",
    layers: "M2 7l10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5",
    open: "M14 3h7v7M21 3 11 13M18 14v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h5",
    stop: "M6 5h12q1 0 1 1v12q0 1-1 1H6q-1 0-1-1V6q0-1 1-1Z",
    play: "M6 4q0-1 1-.5l13 8q1 .5 0 1l-13 8q-1 .5-1-.5Z",
    next: "M9 6l6 6-6 6",
    check: "M5 12l4 4L19 6",
    shield: "M12 2q4 3 9 3v6q0 7-9 11-9-4-9-11V5q5 0 9-3M8 12l3 3 5-6",
    trash: "M3 6h18M9 6V3h6v3m-10 0 1 15h12l1-15M10 10v7m4-7v7",
    edit: "M4 16 17 3l4 4-13 13-5 1zM14 6l4 4",
    file: "M6 3h8l5 5v13H5V3zM14 3v6h5M9 13h6m-6 4h5",
    qr: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h3v3h-3zM18 18h3v3h-3zM14 20h2m4-6h1",
    back: "M15 18l-6-6 6-6",
  };
  const $ = (s) => document.querySelector(s);
  const icon = (k) =>
    '<svg aria-hidden="true" viewBox="0 0 24 24"><path ' +
    (k === "more"
      ? 'style="stroke-width:3.5"'
      : k === "play" || k === "stop"
        ? 'fill="currentColor" style="stroke-width:1"'
        : "") +
    ' d="' +
    shapes[k] +
    '"/></svg>';
  const esc = (v) =>
    String(v)
      .replaceAll("&", "&amp;")
      .replaceAll("<", "&lt;")
      .replaceAll(">", "&gt;")
      .replaceAll('"', "&quot;");
  const pages = { environments: "环境", devices: "设备", faults: "诊断", settings: "设置" };
  const modes = { system: "跟随系统", light: "浅色", dark: "深色" };
  const openModes = { webview: "内置视图", browser: "系统浏览器" };
  const openModeControl = () =>
    '<div class="theme" role="group" aria-label="默认打开方式">' +
    Object.entries(openModes)
      .map(
        ([v, n]) =>
          '<button data-open-mode="' + v + '" aria-label="' + n + '" title="' + n + '"><span>' + n + "</span></button>",
      )
      .join("") +
    "</div>";
  let androidOpenMode = "webview";
  function applyOpenMode(v) {
    if (!Object.prototype.hasOwnProperty.call(openModes, v)) v = "webview";
    androidOpenMode = v;
    document
      .querySelectorAll("[data-open-mode]")
      .forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.openMode === v)));
  }
  const media = matchMedia("(prefers-color-scheme: dark)"),
    root = document.documentElement;
  const theme = () =>
    '<div class="theme" role="group" aria-label="界面主题">' +
    Object.entries(modes)
      .map(
        ([v, n]) =>
          '<button data-theme-choice="' +
          v +
          '" aria-label="' +
          n +
          '" title="' +
          n +
          '">' +
          icon(v) +
          "<span>" +
          n +
          "</span></button>",
      )
      .join("") +
    "</div>";
  function applyTheme(v) {
    if (!Object.prototype.hasOwnProperty.call(modes, v)) v = "system";
    root.dataset.theme = v;
    const dark = android?.isSystemDark ? android.isSystemDark() : media.matches;
    root.dataset.tone = v === "system" ? (dark ? "dark" : "light") : v;
    document
      .querySelectorAll("[data-theme-choice]")
      .forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.themeChoice === v)));
    paint($("#hills"));
  }
  media.addEventListener("change", () => applyTheme(root.dataset.theme));
  window.addEventListener("systemthemechange", () => applyTheme(root.dataset.theme));
  $("#appearance").innerHTML = theme();
  $("#themeSelect").innerHTML = theme();
  $("#desktopSettings").hidden = !!android;
  if ($("#androidSettings")) {
    $("#androidSettings").hidden = !android;
    $("#openModeSelect").innerHTML = openModeControl();
    let savedOpenMode = "webview";
    try {
      savedOpenMode = localStorage.getItem("tl_open_mode") || savedOpenMode;
    } catch {}
    applyOpenMode(savedOpenMode);
  }
  for (const el of document.querySelectorAll("[data-icon]"))
    el.insertAdjacentHTML("afterbegin", icon(el.dataset.icon));
  let saved = "system";
  try {
    saved = localStorage.getItem("tl_theme") || saved;
  } catch {}
  applyTheme(saved);
  $(".tabs").innerHTML = Object.entries(pages)
    .map(
      ([k, n]) =>
        '<button class="nav-btn" data-tab="' +
        k +
        '">' +
        icon({ environments: "home", faults: "pulse" }[k] || k) +
        n +
        "</button>",
    )
    .join("");
  const modal = $("#modal");
  const btn = (a, t, i = "", cls = "secondary") =>
    '<button data-act="' + a + '" class="' + cls + '">' + (i ? icon(i) : "") + t + "</button>";
  const tool = (a, i, t) =>
    '<button data-act="' +
    a +
    '" class="icon" title="' +
    esc(t) +
    '" aria-label="' +
    esc(t) +
    '">' +
    icon(i) +
    "</button>";
  const line = (name, v) =>
    '<div class="line"><span>' + name + '</span><span class="end">' + v + "</span></div>";
  function notice(text) {
    clearTimeout(toastTimer);
    $("#toast").textContent = text;
    toastTimer = setTimeout(() => ($("#toast").textContent = ""), 2500);
  }
  function popup(t, html) {
    modal.innerHTML =
      '<div class="split"><h2 id="modalTitle">' +
      esc(t) +
      "</h2>" +
      tool("cancel", "close", "关闭") +
      "</div>" +
      html +
      '<p id="modalError" role="alert"></p>';
    if (!modal.open) modal.showModal();
  }
  function confirmBox(t, msg, a, label, style = "primary") {
    popup(
      t,
      "<p>" +
        msg +
        '</p><div class="row">' +
        btn("cancel", "取消") +
        btn(a, label, "", style) +
        "</div>",
    );
  }

  function banner(msg = "") {
    const el = $("#globalBanner");
    el.hidden = !msg;
    el.textContent = msg;
  }
  let apiSeq = 1;
  const apiPending = new Map();
  window.__tlResolveApi = (id, raw) => {
    const slot = apiPending.get(id);
    if (!slot) return;
    apiPending.delete(id);
    try {
      slot.resolve(JSON.parse(raw));
    } catch (err) {
      slot.reject(err);
    }
  };
  function callAndroidApi(method, path, body) {
    if (android.callApiAsync) {
      return new Promise((resolve, reject) => {
        const id = apiSeq++;
        apiPending.set(id, { resolve, reject });
        android.callApiAsync(id, method, path, JSON.stringify(body));
      });
    }
    return Promise.resolve(JSON.parse(android.callApi(method, path, JSON.stringify(body))));
  }
  async function request(method, path, body = {}) {
    let response;
    try {
      response = android
        ? await callAndroidApi(method, path, body)
        : await (
            await fetch(path, {
              method,
              headers: { "Content-Type": "application/json" },
              body: method === "POST" ? JSON.stringify(body) : undefined,
            })
          ).json();
    } catch {
      throw Error(
        android
          ? "本机服务暂不可用，请稍后刷新。"
          : messages["error.service_unavailable"] || "无法连接管理后台，请稍后刷新。",
      );
    }
    if (!response.ok) throw Error(response.error?.message || "操作失败，请刷新后重试。");
    return response.data;
  }
  const originFor = (e) => "http://" + e.local_hostname + ":" + e.fixed_port;
  const idle = (e) => e.state === "stopped" || e.state === "created";
  const changing = (e) =>
    ["starting", "preparing", "stopping", "updating", "restoring"].includes(e.state);

  function card(e) {
    const active = e.state === "running";
    const work = installing(e);
    const needs = idle(e) && e.installed === false;
    const label = work
      ? "安装中"
      : needs
        ? "待安装"
        : messages["state." + e.state] || states[e.state] || states.unknown;
    const name = esc(e.display_name),
      id = esc(e.env_id);
    let actions;
    if (work) {
      actions = "";
    } else if (needs) {
      actions = btn("install", "安装酒馆", "layers", "primary");
    } else if (active) {
      actions =
        '<button class="primary" data-act="open" data-id="' +
        id +
        '" data-origin="' +
        esc(originFor(e)) +
        '">' +
        icon("open") +
        "打开酒馆</button>" +
        btn("stop", "停止", "stop");
    } else if (idle(e)) {
      const secondary = envs.some((other) => other.state === "running");
      actions =
        '<button class="' +
        (secondary ? "outline" : "primary") +
        '" data-act="start" data-id="' +
        id +
        '">' +
        icon("play") +
        "启动酒馆</button>";
    } else {
      actions = changing(e)
        ? "<button disabled>" + esc(label) + "…</button>"
        : btn("info", "查看详情", "file");
    }
    const last = installer.job;
    const note = work
      ? ""
      : needs && last?.env_id === e.env_id && last?.error
        ? last.error
        : changing(e)
          ? android
            ? e.task_stage
            : ""
          : e.last_failure?.message;
    return (
      '<article class="panel" data-env="' +
      id +
      '"><div class="cover"><canvas aria-hidden="true" width="256" height="96"></canvas><span class="tag ' +
      (active ? "on" : "") +
      '">' +
      esc(label) +
      "</span></div>" +
      '<div class="details"><div class="split"><h2>' +
      name +
      "</h2>" +
      tool("more", "more", e.display_name + " 的更多操作") +
      "</div>" +
      '<div class="meta">' +
      icon("layers") +
      "SillyTavern " +
      esc(e.st_version) +
      "<i></i>" +
      icon("port") +
      "端口 " +
      esc(e.fixed_port) +
      (e.lan_shared ? '<span class="shared">已共享</span>' : "") +
      "</div>" +
      (note ? '<div class="failure">' + esc(note) + "</div>" : "") +
      (work ? installProgress(installer.job) : '<div class="actions">' + actions + "</div>") +
      "</div></article>"
    );
  }
  const empty = (i, title, note, ok = false) =>
    '<div class="empty"><div class="big ' +
    (ok ? "ok" : "") +
    '">' +
    icon(i) +
    "</div><h2>" +
    title +
    "</h2><p>" +
    note +
    "</p></div>";

  const landscapes = [];
  function renderEnvironments() {
    $("#envCount").textContent = envs.length;
    const list = $("#envList");
    list.innerHTML = envs.length
      ? envs.map(card).join("")
      : '<div class="panel">' +
        empty("layers", "还没有环境", "点击「新建环境」创建你的第一间酒馆。") +
        "</div>";
    // Draw each landscape once, even when the Android service sends frequent state updates.
    list.querySelectorAll("canvas").forEach((canvas, i) => {
      const variant = i % 2;
      if (!landscapes[variant]) {
        landscapes[variant] = canvas.cloneNode();
        paint(landscapes[variant], variant === 1);
      }
      canvas.getContext("2d").drawImage(landscapes[variant], 0, 0);
    });
  }
  function showMenu(e) {
    let items = btn("info", "环境详情", "layers", "line");
    if (installing(e)) {
      popup(e.display_name, items + "<p>正在安装，请等待任务完成。</p>");
      return;
    }
    if (idle(e) && e.installed !== true) {
      items +=
        btn("install", "安装酒馆", "layers", "line") +
        btn("import-bundle", "离线导入 ST 整包", "file", "line");
    }
    if (android) {
      if (e.state === "stopped") items += btn("delete", "删除环境", "trash", "line danger");
      else items += '<p class="note">停止运行后可导入整包或删除环境。</p>';
    } else {
      items +=
        btn("rename", "重命名", "edit", "line") +
        btn("share", e.lan_shared ? "关闭局域网共享" : "开启局域网共享", "devices", "line");
      if (e.state === "stopped") items += btn("delete", "删除环境", "trash", "line danger");
    }
    popup(e.display_name, items);
  }
  function details(e) {
    popup(
      e.display_name,
      line("环境 ID", esc(e.env_id)) +
        line("版本", esc(e.st_version) + " (b" + esc(e.build_number) + ")") +
        line("本机地址", esc(originFor(e))) +
        line("数据目录", esc(e.data_root)) +
        (!android
          ? line("程序目录", esc(e.program_root)) +
            line("局域网共享", e.lan_shared ? "已开启" : "已关闭")
          : "") +
        (e.task_stage ? line("当前阶段", esc(e.task_stage)) : "") +
        (e.last_failure ? line("上次失败", esc(e.last_failure.message)) : ""),
    );
  }

  async function refreshAll() {
    const version = ++revision;
    try {
      await checkInstall();
      const data = await request("GET", base);
      if (version !== revision) return;
      envs = Object.values(data.environments);
      renderEnvironments();
      $("#daemonStatusText").textContent = android ? "本机服务已连接" : "管理后台已连接";
      banner();
      if (!$("#panel-faults").hidden) await showFaults();
    } catch (err) {
      if (version !== revision) return;
      $("#daemonStatusText").textContent = "服务连接异常";
      if (!android) {
        const el = $("#globalBanner");
        el.hidden = false;
        el.innerHTML =
          esc(err.message) +
          ' <button type="button" class="secondary" data-act="start-daemon" style="margin-left:10px;padding:4px 10px;font-size:13px;">手动启动/恢复后台</button>';
      } else {
        banner(err.message);
      }
    }
  }
  let desktopPairingState = null,
    desktopDevicePoll = null,
    qrCountdownTimer = null,
    qrPollTimer = null,
    activeQrInviteId = null,
    qrKnownPendingIds = new Set(),
    qrModalSession = 0,
    remoteHostsData = { device: null, hosts: [] },
    activeRemoteHostId = null;

  function stopQrTimers() {
    qrModalSession++;
    clearInterval(qrCountdownTimer);
    qrCountdownTimer = null;
    clearInterval(qrPollTimer);
    qrPollTimer = null;
    activeQrInviteId = null;
  }

  function stopDeviceTimers() {
    clearInterval(desktopDevicePoll);
    desktopDevicePoll = null;
    stopQrTimers();
  }

  modal.addEventListener("close", stopQrTimers);

  function renderDesktopDevices() {
    const data = desktopPairingState;
    if (!data) return;
    const pendingBox = $("#devicePendingBox");
    const pending = data.pending_requests || [];
    if (pending.length) {
      pendingBox.hidden = false;
      pendingBox.innerHTML =
        '<div class="panel pending-box"><div class="pending-head">收到 ' +
        pending.length +
        " 条手机配对申请，请核对指纹后确认</div>" +
        pending
          .map((r) => {
            const mfp = (r.claim?.machine_fingerprint || "").slice(0, 16) || "未提供";
            return (
              '<div class="device-item"><div class="device-main"><div class="device-title">' +
              esc(r.claim?.device_name || "Android 设备") +
              '<span class="pill pending">待确认</span></div><div class="device-sub">公钥指纹 ' +
              esc(r.device_fingerprint) +
              " · 机器码 " +
              esc(mfp) +
              '</div></div><div class="device-ops">' +
              '<button class="primary" data-act="approve-prompt" data-req="' +
              esc(r.request_id) +
              '">审批</button>' +
              '<button class="secondary danger" data-act="reject-pending" data-req="' +
              esc(r.request_id) +
              '">拒绝</button></div></div>'
            );
          })
          .join("") +
        "</div>";
    } else {
      pendingBox.hidden = true;
      pendingBox.innerHTML = "";
    }

    const list = $("#deviceList");
    const devices = Object.values(data.devices || {}).filter((d) => !d.revoked);
    list.innerHTML = devices.length
      ? devices
          .map((d) => {
            const isAdmin = String(d.role).toLowerCase() === "admin";
            const allowedCount = (d.allowed_env_ids || []).length;
            const mfp = (d.machine_fingerprint || "").slice(0, 16);
            return (
              '<div class="device-item"><div class="device-main"><div class="device-title">' +
              esc(d.device_name) +
              '<span class="pill ' +
              (isAdmin ? "online" : "") +
              '">' +
              (isAdmin ? "管理员" : "普通设备") +
              '</span></div><div class="device-sub">指纹 ' +
              esc(d.fingerprint) +
              (mfp ? " · 机器码 " + esc(mfp) : "") +
              " · " +
              (isAdmin ? "可启停并直连全部酒馆" : "已授权 " + allowedCount + " 个共享环境") +
              '</div></div><div class="device-ops">' +
              '<button class="secondary" data-act="edit-device" data-dev="' +
              esc(d.device_id) +
              '">权限</button>' +
              '<button class="secondary danger" data-act="unpair-device" data-dev="' +
              esc(d.device_id) +
              '">撤销解绑</button></div></div>'
            );
          })
          .join("")
      : empty("devices", "还没有配对设备", "点击右上角「生成配对二维码」，使用手机端扫码配对。");
  }

  function maybeTransitionQrToApprove() {
    if (!activeQrInviteId || !modal.open) return;
    const pending = desktopPairingState?.pending_requests || [];
    const matched =
      pending.find((r) => r.invite_id === activeQrInviteId) ||
      pending.find((r) => !qrKnownPendingIds.has(r.request_id));
    if (!matched) return;
    stopQrTimers();
    modal.close();
    notice("已收到手机扫码配对请求，请确认授权");
    openApproveModal(matched.request_id);
  }

  async function loadDesktopDevices(silent = false) {
    if (!silent) $("#deviceList").textContent = "正在读取设备…";
    try {
      desktopPairingState = await request("GET", "/api/v1/pairing/devices");
      renderDesktopDevices();
      maybeTransitionQrToApprove();
    } catch (err) {
      if (!silent) $("#deviceList").textContent = err.message;
    }
  }

  async function openQrModal(preferredAddr = "") {
    stopQrTimers();
    const session = qrModalSession;
    try {
      const invite = await request(
        "POST",
        "/api/v1/pairing/invite",
        preferredAddr ? { lan_addr: preferredAddr, ttl_secs: 180 } : { ttl_secs: 180 },
      );
      if (session !== qrModalSession) return;
      await loadDesktopDevices(true);
      if (session !== qrModalSession) return;
      qrKnownPendingIds = new Set((desktopPairingState?.pending_requests || []).map((r) => r.request_id));
      const payload = JSON.stringify(invite);
      const candidates = desktopPairingState?.lan_candidates || [];
      const selector =
        candidates.length > 1
          ? '<label>本机局域网 / 热点地址（可切换）<select id="qrAddrSelect">' +
            candidates
              .map(
                (c) =>
                  '<option value="' +
                  esc(c.addr) +
                  '"' +
                  (c.addr === invite.lan_addr ? " selected" : "") +
                  ">" +
                  esc(c.addr) +
                  " · " +
                  esc(c.adapter_name) +
                  (c.is_hotspot ? " [热点]" : "") +
                  "</option>",
              )
              .join("") +
            "</select></label>"
          : "";
      const svg = typeof qrSvg === "function" ? qrSvg(payload) : "<p>二维码渲染器未就绪</p>";
      popup(
        "扫码连接此电脑",
        '<div class="qr-wrap">' +
          svg +
          '<div class="pill pending" id="qrCountdown">等待扫码 · 剩余 180 秒</div></div>' +
          line("首选地址", esc(invite.lan_addr)) +
          line("主机指纹", esc(invite.host_fingerprint)) +
          selector +
          '<p class="note">手机与电脑处于同一热点或局域网即可扫码配对；手机扫码后将自动关闭此窗口并弹出授权确认。若手机连热点无法连通，请在 Windows 防火墙中允许 Tavern Launcher 通过公用网络。</p>' +
          '<div class="row">' +
          '<button class="secondary" type="button" id="btnCopyPairCode">复制配对码</button>' +
          '<button class="secondary" type="button" id="btnRefreshQr">刷新二维码</button>' +
          btn("cancel", "关闭", "", "primary") +
          "</div>",
      );
      activeQrInviteId = invite.invite_id;
      const exp = invite.expires_at_unix;
      const tick = () => {
        const left = exp - Math.floor(Date.now() / 1000);
        const el = $("#qrCountdown");
        if (!el || !modal.open || session !== qrModalSession) {
          clearInterval(qrCountdownTimer);
          qrCountdownTimer = null;
          return;
        }
        if (left <= 0) {
          el.textContent = "二维码已过期，请点击刷新";
          el.className = "pill revoked";
          clearInterval(qrCountdownTimer);
          qrCountdownTimer = null;
        } else {
          el.textContent = "等待扫码 · 剩余 " + left + " 秒";
        }
      };
      tick();
      qrCountdownTimer = setInterval(tick, 1000);
      let qrPollBusy = false;
      qrPollTimer = setInterval(async () => {
        if (qrPollBusy || session !== qrModalSession || !modal.open) {
          if (session !== qrModalSession || !modal.open) {
            clearInterval(qrPollTimer);
            qrPollTimer = null;
          }
          return;
        }
        qrPollBusy = true;
        try {
          await loadDesktopDevices(true);
        } finally {
          qrPollBusy = false;
        }
      }, 1000);
      $("#qrAddrSelect")?.addEventListener("change", (ev) => openQrModal(ev.target.value));
      $("#btnRefreshQr")?.addEventListener("click", () =>
        openQrModal($("#qrAddrSelect")?.value || invite.lan_addr),
      );
      $("#btnCopyPairCode")?.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(payload);
          notice("已复制配对码文本");
        } catch {
          popup("手动复制配对码", '<textarea class="code-box" readonly>' + esc(payload) + "</textarea>");
        }
      });
    } catch (err) {
      banner(err.message);
    }
  }

  function openApproveModal(requestId) {
    const req = (desktopPairingState?.pending_requests || []).find((r) => r.request_id === requestId);
    if (!req) return;
    const mfp = (req.claim?.machine_fingerprint || "").slice(0, 16) || "未提供";
    const envChecks = envs.length
      ? envs
          .map(
            (e) =>
              '<label class="check-row"><input type="checkbox" name="allowEnv" value="' +
              esc(e.env_id) +
              '"' +
              (e.lan_shared ? " checked" : "") +
              " /><span>" +
              esc(e.display_name) +
              (e.lan_shared ? ' <span class="shared">(已开启共享)</span>' : " (未开启共享)") +
              "</span></label>",
          )
          .join("")
      : '<p class="note">当前尚未创建酒馆环境。</p>';
    popup(
      "确认配对设备",
      line("设备名称", esc(req.claim?.device_name || "Android 手机")) +
        line("公钥指纹", esc(req.device_fingerprint)) +
        line("机器码指纹", esc(mfp)) +
        '<label class="check-row"><input type="checkbox" id="approveGrantAdmin" /><span><strong>授予管理员权限 (Admin)</strong></span></label>' +
        '<p class="note">默认普通设备仅可查看并连接已开启局域网共享且获授权的运行中酒馆；管理员可查看、启动/停止并直连全部酒馆。无论角色均不开放下载与删除。</p>' +
        '<div id="approveEnvWrap"><h3>普通设备可访问的环境</h3>' +
        envChecks +
        "</div>" +
        '<div class="row">' +
        btn("cancel", "取消") +
        '<button type="button" class="secondary danger" id="btnRejectApprove">拒绝</button>' +
        '<button type="button" class="primary" id="btnConfirmApprove">同意配对</button></div>',
    );
    const toggleWrap = () => {
      const wrap = $("#approveEnvWrap");
      if (wrap) wrap.hidden = $("#approveGrantAdmin").checked;
    };
    $("#approveGrantAdmin").addEventListener("change", toggleWrap);
    toggleWrap();
    $("#btnRejectApprove").addEventListener("click", (ev) =>
      perform(ev.currentTarget, async () => {
        await request("POST", "/api/v1/pairing/pending/" + encodeURIComponent(requestId) + "/reject");
        modal.close();
        notice("已拒绝配对请求");
        await loadDesktopDevices(true);
      }),
    );
    $("#btnConfirmApprove").addEventListener("click", (ev) =>
      perform(ev.currentTarget, async () => {
        const grant_admin = $("#approveGrantAdmin").checked;
        const allowed_env_ids = Array.from(modal.querySelectorAll('input[name="allowEnv"]:checked')).map(
          (i) => i.value,
        );
        await request("POST", "/api/v1/pairing/pending/" + encodeURIComponent(requestId) + "/approve", {
          grant_admin,
          allowed_env_ids,
        });
        modal.close();
        notice("已同意设备配对");
        await loadDesktopDevices(true);
      }),
    );
  }

  function openEditDeviceModal(deviceId) {
    const dev = desktopPairingState?.devices?.[deviceId];
    if (!dev) return;
    const isAdmin = String(dev.role).toLowerCase() === "admin";
    const allowedSet = new Set(dev.allowed_env_ids || []);
    const envChecks = envs.length
      ? envs
          .map(
            (e) =>
              '<label class="check-row"><input type="checkbox" name="editAllowEnv" value="' +
              esc(e.env_id) +
              '"' +
              (allowedSet.has(e.env_id) ? " checked" : "") +
              " /><span>" +
              esc(e.display_name) +
              (e.lan_shared ? ' <span class="shared">(已共享)</span>' : " (未共享)") +
              "</span></label>",
          )
          .join("")
      : '<p class="note">暂无环境。</p>';
    popup(
      "管理设备权限 · " + dev.device_name,
      line("公钥指纹", esc(dev.fingerprint)) +
        '<label class="check-row"><input type="checkbox" id="editGrantAdmin"' +
        (isAdmin ? " checked" : "") +
        " /><span><strong>管理员权限 (Admin)</strong>（可启停并直连全部酒馆）</span></label>" +
        '<div id="editEnvWrap"><h3>普通设备授权环境</h3>' +
        envChecks +
        "</div>" +
        '<div class="row">' +
        btn("cancel", "取消") +
        '<button type="button" class="primary" id="btnSaveDevicePerm">保存权限</button></div>',
    );
    const toggleWrap = () => {
      const wrap = $("#editEnvWrap");
      if (wrap) wrap.hidden = $("#editGrantAdmin").checked;
    };
    $("#editGrantAdmin").addEventListener("change", toggleWrap);
    toggleWrap();
    $("#btnSaveDevicePerm").addEventListener("click", (ev) =>
      perform(ev.currentTarget, async () => {
        const nextAdmin = $("#editGrantAdmin").checked;
        await request("POST", "/api/v1/pairing/devices/" + encodeURIComponent(deviceId) + "/role", {
          role: nextAdmin ? "admin" : "standard",
        });
        if (!nextAdmin) {
          const nextChecked = new Set(
            Array.from(modal.querySelectorAll('input[name="editAllowEnv"]:checked')).map((i) => i.value),
          );
          for (const e of envs) {
            const had = allowedSet.has(e.env_id);
            const has = nextChecked.has(e.env_id);
            if (!had && has) {
              await request(
                "POST",
                "/api/v1/pairing/devices/" + encodeURIComponent(deviceId) + "/grant-env",
                { env_id: e.env_id },
              );
            } else if (had && !has) {
              await request(
                "POST",
                "/api/v1/pairing/devices/" + encodeURIComponent(deviceId) + "/revoke-env",
                { env_id: e.env_id },
              );
            }
          }
        }
        modal.close();
        notice("已更新设备权限");
        await loadDesktopDevices(true);
      }),
    );
  }

  function renderAndroidHosts() {
    const list = $("#deviceList");
    const dev = remoteHostsData.device;
    $("#sharingNote").textContent = dev
      ? "本机：" +
        dev.device_name +
        " · 指纹 " +
        dev.fingerprint +
        " · 机器码 " +
        dev.machine_fingerprint_short +
        "（电脑端审批时可核对此指纹）。手机本地酒馆与电脑远程酒馆可同时运行。"
      : "扫码连接同一热点或局域网内的电脑，通过软件内置加密路由直接访问电脑酒馆。";
    const hosts = remoteHostsData.hosts || [];
    if (!hosts.length) {
      list.innerHTML = empty(
        "devices",
        "还没有已配对的电脑",
        "点击右上角「扫码连接电脑」，扫描电脑端「设备与局域网」页面的配对二维码。",
      );
      return;
    }
    list.innerHTML = hosts
      .map((h) => {
        const st = h.status || "not_paired";
        const online = !!h.online;
        let pillCls = "",
          pillText = "未配对",
          ops = "";
        if (st === "paired" && online) {
          pillCls = "online";
          pillText = "已配对 · 在线";
          ops =
            '<button class="primary" data-act="open-remote-pc" data-host="' +
            esc(h.host_id) +
            '">进入酒馆</button>' +
            '<button class="secondary danger" data-act="remove-remote-host" data-host="' +
            esc(h.host_id) +
            '">移除</button>';
        } else if (st === "paired" && !online) {
          pillCls = "";
          pillText = "已配对 · 离线";
          ops =
            '<button class="secondary" data-act="refresh-remote-hosts">重试</button>' +
            '<button class="secondary danger" data-act="remove-remote-host" data-host="' +
            esc(h.host_id) +
            '">移除</button>';
        } else if (st === "pending") {
          pillCls = "pending";
          pillText = "待确认";
          ops =
            '<button class="secondary" data-act="refresh-remote-hosts">刷新状态</button>' +
            '<button class="secondary danger" data-act="remove-remote-host" data-host="' +
            esc(h.host_id) +
            '">移除</button>';
        } else {
          pillCls = "revoked";
          pillText = "已撤销 / 未配对";
          ops =
            '<button class="primary" data-act="scan-qr">重新配对</button>' +
            '<button class="secondary danger" data-act="remove-remote-host" data-host="' +
            esc(h.host_id) +
            '">移除</button>';
        }
        const roleTag =
          st === "paired" && h.role
            ? '<span class="pill">' + (h.role === "admin" ? "管理员" : "普通设备") + "</span>"
            : "";
        const sub =
          st === "pending"
            ? "等待电脑端点击同意配对 · " + esc(h.selected_addr || "")
            : "地址 " + esc(h.selected_addr || "未知") + " · 指纹 " + esc(h.host_fingerprint || "");
        return (
          '<div class="device-item"><div class="device-main"' +
          (st === "paired" && online
            ? ' data-open-host="' + esc(h.host_id) + '" style="cursor:pointer"'
            : "") +
          '><div class="device-title">' +
          esc(h.host_name || "Windows 电脑") +
          '<span class="pill ' +
          pillCls +
          '">' +
          pillText +
          "</span>" +
          roleTag +
          '</div><div class="device-sub">' +
          sub +
          '</div></div><div class="device-ops">' +
          ops +
          "</div></div>"
        );
      })
      .join("");
  }

  async function loadAndroidHosts(doRefresh = false) {
    try {
      remoteHostsData = await request(
        doRefresh ? "POST" : "GET",
        doRefresh ? "/api/v1/remote/hosts/refresh" : "/api/v1/remote/hosts",
      );
      renderAndroidHosts();
    } catch (err) {
      $("#deviceList").textContent = err.message;
    }
  }

  async function openRemotePc(hostId) {
    activeRemoteHostId = hostId;
    $("#deviceMainView").hidden = true;
    const view = $("#remotePcView");
    view.hidden = false;
    view.innerHTML =
      '<div class="top split"><button class="secondary" data-act="back-to-devices">' +
      icon("back") +
      '返回设备</button></div><div class="panel"><div class="empty"><p>正在通过加密通道读取电脑酒馆环境…</p></div></div>';
    try {
      const data = await request(
        "GET",
        "/api/v1/remote/hosts/" + encodeURIComponent(hostId) + "/environments",
      );
      const host = data.host || {};
      const role = String(data.role || "standard").toLowerCase();
      const isAdmin = role === "admin";
      const reachable = host.reachable_addrs || [];
      const remoteEnvs = Object.values(data.environments || {});

      const addrBar =
        reachable.length > 1
          ? '<div class="panel addr-bar"><span>可联通地址（可切换）</span><select id="remoteAddrSwitch">' +
            reachable
              .map(
                (a) =>
                  '<option value="' +
                  esc(a) +
                  '"' +
                  (a === host.selected_addr ? " selected" : "") +
                  ">" +
                  esc(a) +
                  "</option>",
              )
              .join("") +
            "</select></div>"
          : '<div class="panel addr-bar"><span class="device-sub">已通过加密路由直连 ' +
            esc(host.selected_addr || "") +
            '</span><span class="pill online">加密通道</span></div>';

      const cardsHtml = remoteEnvs.length
        ? '<div class="panel">' +
          remoteEnvs
            .map((e) => {
              const running = e.state === "running";
              const isIdle = e.state === "stopped" || e.state === "created";
              const stateText = states[e.state] || states.unknown;
              let btns = "";
              if (running) {
                btns =
                  '<button class="primary" data-act="connect-remote-env" data-host="' +
                  esc(hostId) +
                  '" data-env="' +
                  esc(e.env_id) +
                  '" data-title="' +
                  esc((host.host_name || "电脑") + " · " + e.display_name) +
                  '">' +
                  icon("open") +
                  "连接酒馆</button>";
                if (isAdmin) {
                  btns +=
                    '<button class="secondary" data-act="stop-remote-env" data-host="' +
                    esc(hostId) +
                    '" data-env="' +
                    esc(e.env_id) +
                    '">' +
                    icon("stop") +
                    "停止</button>";
                }
              } else if (isIdle) {
                if (isAdmin) {
                  btns =
                    e.installed === false
                      ? '<span class="device-sub">电脑端尚未安装此酒馆（手机端不开放下载安装）</span>'
                      : '<button class="primary" data-act="start-remote-env" data-host="' +
                        esc(hostId) +
                        '" data-env="' +
                        esc(e.env_id) +
                        '">' +
                        icon("play") +
                        "启动酒馆</button>";
                } else {
                  btns = '<span class="device-sub">已停止（仅管理员可远程启动）</span>';
                }
              } else {
                btns = "<button disabled>" + esc(stateText) + "…</button>";
              }
              return (
                '<div class="remote-card"><div class="split"><div><h2>' +
                esc(e.display_name) +
                '</h2><div class="meta" style="margin:6px 0 0">' +
                icon("layers") +
                "SillyTavern " +
                esc(e.st_version || "1.19.1") +
                "<i></i>" +
                icon("port") +
                "端口 " +
                esc(e.fixed_port) +
                (e.lan_shared ? '<span class="shared">已共享</span>' : "") +
                '</div></div><span class="pill ' +
                (running ? "online" : "") +
                '">' +
                esc(stateText) +
                '</span></div><div class="actions">' +
                btns +
                "</div></div>"
              );
            })
            .join("") +
          "</div>"
        : '<div class="panel">' +
          empty(
            "layers",
            "暂无可访问的酒馆环境",
            isAdmin
              ? "电脑端尚未创建酒馆环境。"
              : "电脑端尚未对本设备授权并开启局域网共享的酒馆环境。",
          ) +
          "</div>";

      view.innerHTML =
        '<div class="top split"><div class="row"><button class="secondary" data-act="back-to-devices">' +
        icon("back") +
        "返回</button><h1>" +
        esc(host.host_name || "电脑酒馆") +
        '</h1><span class="pill ' +
        (isAdmin ? "online" : "") +
        '">' +
        (isAdmin ? "管理员" : "普通设备") +
        '</span></div><button class="icon" data-act="reload-remote-pc" aria-label="刷新">' +
        icon("refresh") +
        "</button></div>" +
        addrBar +
        cardsHtml +
        '<p class="note">仅展示电脑端的 SillyTavern 环境；点击「连接酒馆」将通过软件内置路由直接在应用内打开，不影响手机本地酒馆运行。</p>';

      $("#remoteAddrSwitch")?.addEventListener("change", async (ev) => {
        try {
          await request("POST", "/api/v1/remote/hosts/" + encodeURIComponent(hostId) + "/select-addr", {
            addr: ev.target.value,
          });
          notice("已切换连接地址：" + ev.target.value);
          await openRemotePc(hostId);
        } catch (err) {
          banner(err.message);
        }
      });
    } catch (err) {
      view.innerHTML =
        '<div class="top split"><button class="secondary" data-act="back-to-devices">' +
        icon("back") +
        '返回设备</button><button class="secondary" data-act="reload-remote-pc">重试</button></div><div class="panel">' +
        empty("devices", "无法读取电脑酒馆", esc(err.message)) +
        "</div>";
    }
  }

  function openManualPairModal() {
    popup(
      "粘贴电脑配对码",
      '<p>如果暂时无法使用摄像头，可复制电脑端二维码弹窗中的配对码文本粘贴到此处。</p>' +
        '<textarea id="manualPairInput" class="code-box" placeholder="粘贴配对码 JSON…"></textarea>' +
        '<div class="row">' +
        btn("cancel", "取消") +
        '<button type="button" class="primary" id="btnSubmitManualPair">发起配对</button></div>',
    );
    $("#btnSubmitManualPair").addEventListener("click", (ev) =>
      perform(ev.currentTarget, async () => {
        const payload = $("#manualPairInput").value.trim();
        if (!payload) throw Error("请先粘贴配对码内容。");
        await submitScannedPayload(payload);
        modal.close();
      }),
    );
  }

  async function submitScannedPayload(payload) {
    banner("正在探测电脑局域网地址并建立加密配对申请…");
    try {
      const host = await request("POST", "/api/v1/remote/pair", { payload });
      banner();
      notice("已发送配对申请到「" + (host.host_name || "电脑") + "」，请在电脑端点击同意");
      activeRemoteHostId = null;
      selectTab("devices");
    } catch (err) {
      banner(err.message);
      throw err;
    }
  }

  window.__tlOnQrScanned = (payload) => {
    submitScannedPayload(payload).catch(() => {});
  };

  async function showDevices() {
    stopDeviceTimers();
    $("#deviceMainView").hidden = false;
    $("#remotePcView").hidden = true;
    activeRemoteHostId = null;

    if (android) {
      $("#devicesTitle").textContent = "设备与电脑";
      $("#devicePendingBox").hidden = true;
      $("#deviceActions").innerHTML =
        '<button class="icon" data-act="refresh-remote-hosts" aria-label="刷新状态" title="刷新状态">' +
        icon("refresh") +
        "</button>" +
        '<button class="secondary" data-act="manual-pair">粘贴码</button>' +
        '<button class="primary" data-act="scan-qr">' +
        icon("qr") +
        "扫码连接电脑</button>";
      await loadAndroidHosts(true);
      return;
    }

    $("#devicesTitle").textContent = "设备与局域网";
    $("#sharingNote").textContent =
      "局域网共享默认关闭。点击环境卡片右上角的更多按钮可单独开关共享；首次扫码配对需在此页确认授权。";
    $("#deviceActions").innerHTML =
      '<button class="icon" data-act="refresh-desktop-devices" aria-label="刷新" title="刷新">' +
      icon("refresh") +
      "</button>" +
      '<button class="primary" data-act="show-qr">' +
      icon("qr") +
      "生成配对二维码</button>";
    await loadDesktopDevices(false);
    desktopDevicePoll = setInterval(() => {
      if (!$("#panel-devices").hidden) loadDesktopDevices(true);
    }, 3500);
  }
  async function showFaults() {
    const list = $("#faultList");
    try {
      const data = await request("GET", "/api/v1/faults");
      const rows = android
        ? envs
            .filter((e) => e.last_failure)
            .map((e) => ({ display_name: e.display_name, ...e.last_failure }))
        : data.faults;
      list.innerHTML = rows.length
        ? rows.map((f) => line(esc(f.display_name || f.kind || "故障"), esc(f.message))).join("")
        : empty("shield", android ? "当前环境暂无故障" : "暂无故障记录", "可预览本机诊断信息。", true);
    } catch (err) {
      list.textContent = err.message;
    }
  }
  function selectTab(tab) {
    if (tab !== "devices") stopDeviceTimers();
    for (const b of document.querySelectorAll("[data-tab]")) {
      const current = b.dataset.tab === tab;
      if (current) b.setAttribute("aria-current", "page");
      else b.removeAttribute("aria-current");
      $("#panel-" + b.dataset.tab).hidden = !current;
    }
    if (tab === "devices") showDevices();
    if (tab === "faults") showFaults();
    window.scrollTo(0, 0);
  }

  let installer = {},
    poll,
    watched = false;
  function installing(e) {
    return installer.job?.busy && installer.job.env_id === e.env_id;
  }
  function installProgress(j) {
    const labels = {
      checking: "正在检查缓存",
      connecting: "连接下载源",
      retrying: "稍后重试",
      downloading: "正在下载",
      verifying: "校验完整性",
      dependencies: "下载并校验运行依赖",
      extracting: "正在解压",
      unpacking: "安装依赖",
      importing: "读取本地整包",
    };
    const counted =
      ["downloading", "importing", "dependencies", "unpacking"].includes(j.phase) && j.total;
    let message = labels[j.phase] || "准备安装";
    if (j.provider && ["downloading", "connecting"].includes(j.phase)) message += " · " + j.provider;
    if (j.attempt > 1 && ["downloading", "connecting"].includes(j.phase))
      message += " · 第 " + j.attempt + " 次";
    let detail = "";
    const mb = (v) => (v / 1048576).toFixed(1);
    if (counted) {
      const deps = ["dependencies", "unpacking"].includes(j.phase);
      const rate = j.phase === "dependencies" ? j.rate / 1000 : j.rate;
      detail = deps
        ? j.received + " / " + j.total + " 个包"
        : mb(j.received) + " / " + mb(j.total) + " MB";
      if (rate > 0) {
        const seconds = Math.ceil((j.total - j.received) / rate);
        detail +=
          " · " +
          (deps ? rate.toFixed(1) + " 包/秒" : mb(rate) + " MB/s") +
          " · 约 " +
          (seconds > 60 ? Math.ceil(seconds / 60) + " 分钟" : seconds + " 秒");
      }
    }
    return (
      '<div class="install-progress"><div class="split">' +
      esc(message) +
      (counted ? "<b>" + Math.floor((100 * j.received) / j.total) + "%</b>" : "") +
      '</div><progress aria-label="安装进度" ' +
      (counted ? 'max="' + j.total + '" value="' + j.received + '"' : "") +
      "></progress><p>" +
      esc(detail) +
      "</p>" +
      (j.notice ? '<p class="install-notice">' + esc(j.notice) + "</p>" : "") +
      "</div>"
    );
  }
  async function checkInstall() {
    clearTimeout(poll);
    const previous = installer.job;
    installer = await request("GET", "/api/v1/installer");
    const j = installer.job;
    if (j?.busy) {
      watched = true;
      poll = setTimeout(async () => {
        try {
          await checkInstall();
          const area = $("#envList .install-progress");
          if (installer.job?.busy && area) area.outerHTML = installProgress(installer.job);
          else await refreshAll();
        } catch (err) {
          banner(err.message + " 点击刷新重新查看安装状态。");
        }
      }, 750);
    } else if (watched && previous?.busy) {
      watched = false;
      notice(j?.error ? "安装失败，请在环境卡片中重试。" : "已安装 SillyTavern 1.19.1");
    }
  }

  function installForm(existing) {
    popup(existing ? "安装 SillyTavern" : "新建环境", $("#createCard").innerHTML);
    const create = !existing;
    $("#fields").hidden = !create;
    $("#fields").disabled = !create;
    $("#dataDirField").hidden = !!android;
    $("#newEnvDataDir").disabled = !!android;
    $("#blankOption").disabled = !create;
    $("#blankOption").hidden = !create;
    const mode = $("#installMode");
    const presets = installer.urls || [];
    $("#primaryUrl").value = presets[0] || "";
    $("#mirrorUrl").value = presets[1] || "";
    let port = 8000;
    while (envs.some((e) => e.fixed_port === port)) port++;
    $("#newEnvPort").value = port;
    const hints = {
      online:
        installer.cache || installer.source_cache
          ? "已找到缓存，将优先校验并复用。"
          : "自动获取原版 1.19.1 源码和运行依赖，首次安装建议使用 Wi-Fi 并预留 1 GB 空间。",
      offline: "选择配套的 ST 1.19.1 b1 整包 ZIP，无需解压。GitHub 的纯源码 ZIP 请使用在线安装。",
      custom: "仅支持与内置签名清单一致的 ST 1.19.1 b1 整包直链。支持 HTTP 本机回环测试。",
      blank: "只创建环境，稍后可在环境卡片中安装。",
    };
    mode.onchange = () => {
      const v = mode.value;
      $("#sourceBox").hidden = v !== "online";
      $("#customUrls").disabled = $("#customUrls").hidden = v !== "custom";
      $("#createTip").textContent =
        hints[v] +
        (v === "online" ? " 连接失败或速率偏低时将自动顺延切换加速镜像与官方源。" : "");
      $("#btnSubmitCreate").textContent =
        v === "blank"
          ? "仅创建"
          : v === "offline"
            ? create
              ? "创建并选包"
              : "选择 ZIP"
            : create
              ? "创建并安装"
              : "开始安装";
    };
    $("#sourceChoice").onchange = mode.onchange;
    mode.onchange();
    $("#modal form").onsubmit = (event) => {
      event.preventDefault();
      perform($("#btnSubmitCreate"), async () => {
        const env_id = existing?.env_id || $("#newEnvId").value.trim();
        const method = mode.value;
        const options =
          method === "custom"
            ? { urls: [$("#primaryUrl").value.trim(), $("#mirrorUrl").value.trim()].filter(Boolean) }
            : { source: true, mirror: $("#sourceChoice").value === "mirror" };
        if (method === "custom" && !options.urls.length) throw Error("请填写整包地址。");
        if (installer.job?.busy && method !== "blank") throw Error("请先等待当前安装完成。");
        if (create) {
          const display_name = $("#newEnvName").value.trim();
          const fixed_port = Number($("#newEnvPort").value),
            data_root = $("#newEnvDataDir").value.trim();
          if (!display_name) throw Error("请输入环境名称。");
          if (envs.some((e) => e.fixed_port === fixed_port)) throw Error("端口已被其他环境使用。");
          await request("POST", base, {
            env_id,
            display_name,
            fixed_port,
            data_root,
            program_root: data_root ? data_root + "/program" : "",
          });
        }
        modal.close();
        await refreshAll();
        if (method === "blank") {
          notice("已创建空白环境");
          return;
        }
        if (method === "offline") {
          await offlineInstall(env_id);
          return;
        }
        await startInstall(env_id, options);
      });
    };
  }
  async function startInstall(id, options) {
    await request("POST", base + "/" + id + "/install", options);
    await refreshAll();
    const card = Array.from(document.querySelectorAll("article")).find((el) => el.dataset.env === id);
    card?.scrollIntoView({ block: "nearest" });
  }
  async function offlineInstall(id) {
    if (android) {
      android.importOfflineBundle(id);
      return;
    }
    const file = await request("POST", "/ui/select-bundle");
    if (file) await startInstall(id, { file });
  }

  async function perform(button, operation) {
    button.disabled = true;
    try {
      if (modal.open) $("#modalError").textContent = "";
      await operation();
    } catch (err) {
      if (modal.open) $("#modalError").textContent = err.message;
      else banner(err.message);
    } finally {
      button.disabled = false;
    }
  }
  async function handleAction(act, button) {
    const e = envs.find((item) => item.env_id === selectedId);
    const path = e ? base + "/" + e.env_id + "/" : "";
    const name = esc(e?.display_name);
    const active = envs.find((item) => item.state === "running");
    switch (act) {
      case "cancel":
        stopQrTimers();
        modal.close();
        return;
      case "show-qr":
        await openQrModal();
        return;
      case "refresh-desktop-devices":
        await loadDesktopDevices(false);
        notice("已刷新设备列表");
        return;
      case "approve-prompt":
        openApproveModal(button?.dataset.req);
        return;
      case "reject-pending":
        await request(
          "POST",
          "/api/v1/pairing/pending/" + encodeURIComponent(button?.dataset.req || "") + "/reject",
        );
        notice("已拒绝配对请求");
        await loadDesktopDevices(true);
        return;
      case "edit-device":
        openEditDeviceModal(button?.dataset.dev);
        return;
      case "unpair-device": {
        const devId = button?.dataset.dev;
        if (!devId) return;
        await request("POST", "/api/v1/pairing/devices/" + encodeURIComponent(devId) + "/unpair");
        notice("已撤销设备授权并断开连接");
        await loadDesktopDevices(true);
        return;
      }
      case "scan-qr":
        if (android?.startQrScan) android.startQrScan();
        else openManualPairModal();
        return;
      case "manual-pair":
        openManualPairModal();
        return;
      case "refresh-remote-hosts":
        await loadAndroidHosts(true);
        notice("已刷新电脑状态");
        return;
      case "remove-remote-host": {
        const hid = button?.dataset.host;
        if (!hid) return;
        await request("POST", "/api/v1/remote/hosts/" + encodeURIComponent(hid) + "/delete");
        notice("已移除电脑记录");
        await loadAndroidHosts(false);
        return;
      }
      case "open-remote-pc":
        await openRemotePc(button?.dataset.host);
        return;
      case "back-to-devices":
        await showDevices();
        return;
      case "reload-remote-pc":
        if (activeRemoteHostId) await openRemotePc(activeRemoteHostId);
        return;
      case "start-remote-env": {
        const hid = button?.dataset.host,
          eid = button?.dataset.env;
        banner("正在请求电脑启动酒馆，首次编译可能需要 30–60 秒，请稍候…");
        await request(
          "POST",
          "/api/v1/remote/hosts/" + encodeURIComponent(hid) + "/environments/" + encodeURIComponent(eid) + "/start",
        );
        banner();
        notice("电脑酒馆已启动");
        await openRemotePc(hid);
        return;
      }
      case "stop-remote-env": {
        const hid = button?.dataset.host,
          eid = button?.dataset.env;
        await request(
          "POST",
          "/api/v1/remote/hosts/" + encodeURIComponent(hid) + "/environments/" + encodeURIComponent(eid) + "/stop",
        );
        notice("已停止电脑酒馆");
        await openRemotePc(hid);
        return;
      }
      case "connect-remote-env": {
        const hid = button?.dataset.host,
          eid = button?.dataset.env,
          title = button?.dataset.title || "电脑酒馆";
        const route = await request(
          "POST",
          "/api/v1/remote/hosts/" + encodeURIComponent(hid) + "/environments/" + encodeURIComponent(eid) + "/route",
        );
        if (android) {
          if (androidOpenMode === "browser" && android.openExternalBrowser) {
            android.openExternalBrowser(route.origin + "/");
          } else if (android.openRemoteTavern) {
            android.openRemoteTavern(title, route.origin);
          }
        } else {
          notice("远程路由已就绪：" + route.origin);
        }
        return;
      }
      case "start-daemon":
        await request("POST", "/ui/start-daemon");
        notice("已手动启动管理后台");
        await refreshAll();
        return;
      case "exit":
        await request("POST", "/api/v1/shutdown");
        modal.close();
        $("#daemonStatusText").textContent = "正在退出";
        banner("已请求停止全部环境并退出，等待后台安全关闭。");
        return;
      case "report": {
        const report = android
          ? await request("GET", "/api/v1/faults")
          : await request("GET", "/api/v1/diagnostics/preview");
        popup(
          "诊断报告预览",
          "<p>" +
            (android ? "本机服务返回的故障记录不包含环境卡片上的临时错误。" : "仅在本机预览脱敏信息。") +
            "</p><pre>" +
            esc(JSON.stringify(report, null, 2)) +
            "</pre>",
        );
        return;
      }
    }
    if (!e) throw Error("环境已变更，请刷新后重试。");
    switch (act) {
      case "more":
        showMenu(e);
        return;
      case "info":
        details(e);
        return;
      case "open":
        if (android) {
          if (androidOpenMode === "browser" && android.openExternalBrowser) {
            android.openExternalBrowser(originFor(e) + "/");
          } else {
            android.openTavern(e.env_id, originFor(e));
          }
        } else await request("POST", "/ui/open-browser", { origin: originFor(e) });
        return;
      case "start":
        if (android && active) {
          confirmBox(
            "切换运行环境？",
            "Android 同时只能运行一个本地环境。将停止「" +
              esc(active.display_name) +
              "」，再启动「" +
              name +
              "」。",
            "run",
            "切换并启动",
          );
          return;
        }
        break;
      case "stop":
        confirmBox("停止酒馆？", "将停止「" + name + "」并断开当前连接。", "halt", "确认停止");
        return;
      case "delete":
        confirmBox(
          "删除环境？",
          "将移除「" + name + "」的配置和程序目录，保留数据目录。请先备份重要数据。",
          "remove",
          "确认删除",
          "secondary danger",
        );
        return;
      case "install":
        installForm(e);
        return;
      case "import-bundle":
        if (e.state !== "stopped") throw Error("请先停止环境。");
        modal.close();
        await offlineInstall(e.env_id);
        return;
      case "rename":
        popup(
          "重命名环境",
          '<label>显示名称<input id="rename" value="' +
            name +
            '"></label><div class="row">' +
            btn("cancel", "取消") +
            btn("save", "保存", "", "primary") +
            "</div>",
        );
        return;
      case "share":
        confirmBox(
          e.lan_shared ? "关闭局域网共享？" : "开启局域网共享？",
          e.lan_shared ? "远程设备将不能访问此环境。" : "允许已授权的局域网设备访问「" + name + "」。",
          e.lan_shared ? "unshare" : "enable",
          "确认",
        );
        return;
    }
    switch (act) {
      case "start":
      case "run":
        if (!idle(e) || (android && envs.some(changing))) throw Error("环境状态正在变化，请稍后重试。");
        modal.close();
        banner("正在启动 " + e.display_name + "，首次启动可能需要编译，请稍候。");
        await request("POST", path + "start");
        break;
      case "halt":
        if (e.state !== "running") throw Error("环境已不在运行。");
        await request("POST", path + "stop");
        break;
      case "remove":
        if (e.state !== "stopped") throw Error("仅可移除已停止的环境。");
        await request("POST", path + "delete");
        notice("已移除环境，数据目录已保留。");
        break;
      case "save": {
        const display_name = $("#rename").value.trim();
        if (!display_name) throw Error("请输入显示名称。");
        await request("POST", path + "rename", { display_name });
        break;
      }
      case "enable":
      case "unshare":
        await request("POST", path + "toggle-lan-share", { enabled: act === "enable" });
        break;
      default:
        return;
    }
    modal.close();
    await refreshAll();
  }

  document.addEventListener("click", (event) => {
    const b = event.target.closest("button");
    if (!b) {
      const hostEl = event.target.closest("[data-open-host]");
      if (hostEl) openRemotePc(hostEl.dataset.openHost);
      return;
    }
    const { tab, themeChoice, openMode, act } = b.dataset;
    if (tab) {
      selectTab(tab);
      return;
    }
    if (openMode) {
      applyOpenMode(openMode);
      try {
        localStorage.setItem("tl_open_mode", openMode);
      } catch {}
      notice("酒馆打开方式已切换为" + openModes[openMode]);
      return;
    }
    if (themeChoice) {
      applyTheme(themeChoice);
      try {
        localStorage.setItem("tl_theme", themeChoice);
      } catch {}
      if (innerWidth <= 1020 && b.closest("header")) notice("主题已切换为" + modes[themeChoice]);
      return;
    }
    const card = b.closest("article");
    if (card) selectedId = card.dataset.env;
    if (act) perform(b, () => handleAction(act, b));
  });
  // MainActivity clicks this same control after imports and service state changes.
  $("#btnRefresh").addEventListener("click", (event) => {
    refreshAll();
    if (event.isTrusted) notice("正在刷新状态…");
  });
  $("#btnToggleCreate").onclick = () => installForm(null);
  $("#btnPreviewDiag").dataset.act = "report";
  $("#btnGlobalExit").onclick = () =>
    confirmBox(
      "停止全部环境并退出？",
      "所有正在进行的远程连接都会断开。",
      "exit",
      "确认退出",
      "secondary danger",
    );
  selectTab("environments");
  fetch("i18n/zh-CN.json")
    .then((response) => response.json())
    .then((data) => {
      messages = data;
    })
    .catch(() => {})
    .finally(refreshAll);
})();
