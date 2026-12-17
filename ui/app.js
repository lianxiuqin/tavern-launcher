(() => {
  const STATE_LABELS = {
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

  const isAndroid = typeof window.TavernAndroidBridge !== "undefined";
  let i18n = {};

  function showBanner(msg, level = "warn") {
    const el = document.getElementById("globalBanner");
    if (!msg) {
      el.style.display = "none";
      return;
    }
    el.className = "banner " + level;
    el.textContent = msg;
    el.style.display = "block";
  }

  function applyTheme(theme) {
    document.documentElement.setAttribute("data-theme", theme);
    try { localStorage.setItem("tl_theme", theme); } catch (_) {}
  }

  async function loadI18n() {
    try {
      const resp = await fetch("i18n/zh-CN.json");
      if (resp.ok) {
        i18n = await resp.json();
        document.querySelectorAll("[data-i18n]").forEach((el) => {
          const key = el.getAttribute("data-i18n");
          if (i18n[key]) el.textContent = i18n[key];
        });
      }
    } catch (_) {}
  }

  async function api(method, path, body) {
    if (isAndroid) {
      return JSON.parse(window.TavernAndroidBridge.callApi(method, path, body ? JSON.stringify(body) : "{}"));
    }
    const resp = await fetch(path, {
      method,
      headers: { "Content-Type": "application/json" },
      body: method === "POST" ? JSON.stringify(body || {}) : undefined,
    });
    return resp.json();
  }

  function badgeClass(state) {
    if (state === "running") return "running";
    if (state === "stopped" || state === "created") return "stopped";
    if (state === "unknown") return "error";
    return "busy";
  }

  function renderEnvironments(doc) {
    const list = document.getElementById("envList");
    const envs = Object.values((doc && doc.environments) || {});
    if (envs.length === 0) {
      list.innerHTML = `<div class="card">${i18n["env.empty"] || "尚未创建环境。"}</div>`;
      return;
    }
    list.innerHTML = "";
    envs.forEach((env) => {
      const card = document.createElement("div");
      card.className = "card";
      const origin = `http://${env.local_hostname}:${env.fixed_port}`;
      const isRunning = env.state === "running";
      const isStopped = env.state === "stopped";
      card.innerHTML = `
        <div class="env-header">
          <div>
            <span class="env-title">${escapeHtml(env.display_name)}</span>
            <span class="badge ${badgeClass(env.state)}">${STATE_LABELS[env.state] || env.state}</span>
            ${env.lan_shared ? '<span class="badge running">局域网已共享</span>' : ''}
          </div>
          <div class="env-meta">ST ${escapeHtml(env.st_version)} (b${env.build_number}) · ${escapeHtml(origin)}</div>
        </div>
        <div class="env-meta">稳定 ID：${escapeHtml(env.env_id)} · 数据目录：${escapeHtml(env.data_root)}</div>
        ${env.task_stage ? `<div class="env-meta">当前阶段：${escapeHtml(env.task_stage)}</div>` : ''}
        ${env.last_failure ? `<div class="banner error" style="margin-top:10px;margin-bottom:0;">失败（${escapeHtml(env.last_failure.stage)}）：${escapeHtml(env.last_failure.message)}</div>` : ''}
        <div class="actions-row">
          ${!isRunning ? `<button class="btn primary" data-act="start" data-id="${escapeHtml(env.env_id)}">启动</button>` : ''}
          ${isRunning ? `<button class="btn primary" data-act="open" data-origin="${escapeHtml(origin)}" data-id="${escapeHtml(env.env_id)}">打开酒馆</button>` : ''}
          ${isRunning ? `<button class="btn" data-act="stop" data-id="${escapeHtml(env.env_id)}">停止</button>` : ''}
          ${isAndroid && isStopped ? `<button class="btn" data-act="import-bundle" data-id="${escapeHtml(env.env_id)}">离线导入 ST 整包</button>` : ''}
          ${!isAndroid ? `<button class="btn" data-act="share" data-id="${escapeHtml(env.env_id)}" data-next="${!env.lan_shared}">${env.lan_shared ? "关闭局域网共享" : "开启局域网共享"}</button>` : ''}
          <button class="btn" data-act="files" data-id="${escapeHtml(env.env_id)}" ${!isStopped ? "disabled title='停服后方可修改文件'" : ""}>文件管理</button>
          <button class="btn danger" data-act="delete" data-id="${escapeHtml(env.env_id)}" ${!isStopped ? "disabled title='停服后方可删除'" : ""}>删除</button>
        </div>
      `;
      list.appendChild(card);
    });
  }

  function escapeHtml(s) {
    return String(s || "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }

  async function refreshAll() {
    try {
      const envRes = await api("GET", "/api/v1/environments");
      if (!envRes.ok) {
        showBanner(envRes.error ? envRes.error.message : "无法读取后台状态", "error");
        document.getElementById("daemonStatusText").textContent = "后台暂不可达";
        return;
      }
      document.getElementById("daemonStatusText").textContent = isAndroid ? "Android 本机服务已连接" : "桌面独立后台在线";
      renderEnvironments(envRes.data);
      const envsArr = Object.values((envRes.data && envRes.data.environments) || {});
      const anyStarting = envsArr.some((e) => e.state === "starting" || e.state === "stopping");
      const bannerEl = document.getElementById("globalBanner");
      if (!anyStarting && bannerEl && bannerEl.textContent.startsWith("正在启动")) {
        showBanner("");
      }

      const faultRes = await api("GET", "/api/v1/faults");
      if (faultRes.ok && faultRes.data) {
        const faults = faultRes.data.faults || [];
        const box = document.getElementById("faultList");
        if (faults.length === 0) {
          box.textContent = "暂无故障记录。";
        } else {
          box.innerHTML = faults
            .map((f) => `<div style="margin-bottom:8px;"><strong>${escapeHtml(f.display_name)}</strong> [${escapeHtml(f.kind)}]：${escapeHtml(f.message)}</div>`)
            .join("");
        }
      }
    } catch (e) {
      document.getElementById("daemonStatusText").textContent = "后台不可达（请手动恢复）";
      showBanner(i18n["error.service_unavailable"] || "后台不可达，请手动恢复", "error");
    }
  }

  // Event wiring
  document.querySelectorAll(".nav-btn").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.querySelectorAll(".nav-btn").forEach((b) => b.classList.remove("active"));
      document.querySelectorAll(".panel").forEach((p) => p.classList.remove("active"));
      btn.classList.add("active");
      document.getElementById("panel-" + btn.getAttribute("data-tab")).classList.add("active");
    });
  });

  document.getElementById("themeSelect").addEventListener("change", (e) => applyTheme(e.target.value));
  document.getElementById("btnRefresh").addEventListener("click", refreshAll);
  document.getElementById("btnToggleCreate").addEventListener("click", () => {
    const c = document.getElementById("createCard");
    c.style.display = c.style.display === "none" ? "block" : "none";
  });
  document.getElementById("btnCancelCreate").addEventListener("click", () => {
    document.getElementById("createCard").style.display = "none";
  });

  document.getElementById("btnSubmitCreate").addEventListener("click", async () => {
    const env_id = document.getElementById("newEnvId").value.trim();
    const display_name = document.getElementById("newEnvName").value.trim();
    const fixed_port = parseInt(document.getElementById("newEnvPort").value, 10);
    const data_root = document.getElementById("newEnvDataDir").value.trim();
    const res = await api("POST", "/api/v1/environments", {
      env_id,
      display_name,
      fixed_port,
      data_root,
      program_root: data_root ? data_root + "/program" : "",
    });
    if (!res.ok) {
      showBanner(res.error ? res.error.message : "创建失败", "error");
    } else {
      showBanner("已创建空白 ST 1.19.1 环境：" + display_name, "warn");
      document.getElementById("createCard").style.display = "none";
      refreshAll();
    }
  });

  document.getElementById("envList").addEventListener("click", async (e) => {
    const btn = e.target.closest("button[data-act]");
    if (!btn) return;
    const act = btn.getAttribute("data-act");
    const id = btn.getAttribute("data-id");
    if (act === "open") {
      const origin = btn.getAttribute("data-origin");
      if (isAndroid) {
        window.TavernAndroidBridge.openTavern(id, origin);
      } else {
        await api("POST", "/ui/open-browser", { origin });
      }
      return;
    }
    if (act === "import-bundle" && isAndroid) {
      showBanner("请选择已签名的原版 ST 1.19.1 整包 (.zip) 进行离线导入…", "warn");
      window.TavernAndroidBridge.importOfflineBundle(id);
      return;
    }
    if (act === "files") {
      if (confirm(i18n["disclaimer.files"] || "修改环境文件前请确认免责声明，仅在停服后执行。")) {
        showBanner("已确认文件管理免责声明（目标环境：" + id + "，停服校验通过）", "warn");
      }
      return;
    }
    if (act === "delete") {
      if (confirm(i18n["warning.delete"] || "删除前请确认您已备份数据。")) {
        const r = await api("POST", `/api/v1/environments/${id}/delete`, {});
        if (!r.ok) showBanner(r.error ? r.error.message : "删除失败", "error");
        else { showBanner("已移除环境配置（未明确删除的数据目录已保守保留）", "warn"); refreshAll(); }
      }
      return;
    }
    if (act === "start") {
      showBanner("正在启动 " + id + "（首次启动需前端编译，请耐心等待）…", "warn");
      const r = await api("POST", `/api/v1/environments/${id}/start`, {});
      if (!r.ok) showBanner(r.error ? r.error.message : "启动失败", "error");
      else if (!isAndroid) showBanner("");
      refreshAll();
    } else if (act === "stop") {
      const r = await api("POST", `/api/v1/environments/${id}/stop`, {});
      if (!r.ok) showBanner(r.error ? r.error.message : "停止失败", "error");
      refreshAll();
    } else if (act === "share") {
      const enabled = btn.getAttribute("data-next") === "true";
      const r = await api("POST", `/api/v1/environments/${id}/toggle-lan-share`, { enabled });
      if (!r.ok) showBanner(r.error ? r.error.message : "切换共享失败", "error");
      refreshAll();
    }
  });

  document.getElementById("btnGlobalExit").addEventListener("click", async () => {
    if (!confirm("确认停止全部受管环境并退出 Tavern Launcher 后台？正在进行的远程连接将被断开。")) return;
    const r = await api("POST", "/api/v1/shutdown", {});
    if (r.ok) showBanner("已发起整体退出，后台正在安全关闭全部受管环境。", "warn");
  });

  document.getElementById("btnPreviewDiag").addEventListener("click", async () => {
    const r = await api("GET", "/api/v1/faults");
    const box = document.getElementById("diagPreview");
    box.style.display = "block";
    box.textContent = JSON.stringify({ redacted: true, auto_upload: false, data: r.data }, null, 2);
  });

  if (isAndroid) {
    const f = document.getElementById("dataDirField");
    if (f) f.style.display = "none";
  }

  try {
    const savedTheme = localStorage.getItem("tl_theme") || "system";
    document.getElementById("themeSelect").value = savedTheme;
    applyTheme(savedTheme);
  } catch (_) {}

  loadI18n().then(refreshAll);
})();
