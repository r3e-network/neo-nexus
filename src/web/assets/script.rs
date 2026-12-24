//! Progressive enhancement for the server-rendered workbench.

pub const SCRIPT: &str = r#"
(function () {
  function showLastReply() {
    var thread = document.querySelector(".assistant-thread");
    if (!thread) return;
    thread.scrollTop = thread.scrollHeight;
    var target = document.querySelector(".assistant-compose select[name=node]");
    if (!target) return;
    var original = target.querySelector("option[selected]");
    var selected = original ? original.value : "";
    function syncTarget() {
      var changed = target.value !== selected;
      thread.hidden = changed;
      var link = target.form.querySelector("[data-health-link]");
      if (link) link.hidden = changed;
      target.form.querySelector("[data-target-changed]").hidden = !changed;
    }
    target.addEventListener("change", syncTarget);
    window.addEventListener("pageshow", syncTarget);
    syncTarget();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", showLastReply);
  else showLastReply();
  document.addEventListener("change", function (event) {
    var el = event.target;
    if (el.matches && el.matches("select[data-autosubmit]")) {
      var form = el.form;
      var intent = el.getAttribute("data-autosubmit");
      var submitter = form && form.elements.namedItem(intent);
      if (!form || !submitter || submitter.type !== "submit") return;
      if (form.requestSubmit) {
        form.requestSubmit(submitter);
      } else {
        // `form.submit()` does not include a submit button's name/value. Carry
        // the intent explicitly on older engines before using that fallback.
        var flag = document.createElement("input");
        flag.type = "hidden";
        flag.name = intent;
        flag.value = submitter.value || "1";
        form.appendChild(flag);
        form.submit();
      }
    }
  });

  // One request at a time. Pause cancels both the pending timer and any
  // response in transit, including when a page enters the back/forward cache.
  function refreshSnapshots(url, parse, update, status, toggle) {
    var enabled = !toggle, shown = true, timer, request, logTag;
    var interval = 5000, retryAt = 0, offline = navigator.onLine === false;
    // Only the first manual log request starts immediately. A tab becoming
    // visible again keeps the remaining wait, even if wall time changed.
    var last = toggle ? null : performance.now(), recovering = false, recoveryAt = 0;
    function period() { return offline ? Math.max(interval, 30000) : interval; }
    function waitMs() {
      var due = last === null || recovering ? 0 : last + period();
      return Math.max(due, retryAt) - performance.now();
    }
    function settled() {
      last = performance.now();
      if (recovering) recoveryAt = last + interval;
      recovering = false;
    }
    function retryAfter(response) {
      if (response.status !== 429 && response.status !== 503) return 0;
      var value = response.headers && response.headers.get("Retry-After");
      if (!value) return 0;
      var delay = /^\d+$/.test(value) ? Number(value) * 1000 : Date.parse(value) - Date.now();
      return Number.isFinite(delay) && delay > 0 ? Math.min(delay, 300000) : 0;
    }
    function active() { return enabled && shown && !document.hidden; }
    function stop() {
      window.clearTimeout(timer);
      if (request) {
        request.abort();
        request = null;
        settled();
      }
    }
    function schedule() {
      window.clearTimeout(timer);
      if (!active() || request) return;
      var wait = waitMs();
      if (wait > 0) timer = window.setTimeout(schedule, Math.ceil(wait));
      else refresh();
    }
    function resume() {
      // Loopback can work offline. A real return online may shorten our
      // own delay, but never a server's Retry-After.
      if (offline !== (navigator.onLine === false)) {
        offline = navigator.onLine === false;
        if (offline && active()) status.textContent = "Browser offline. Checking the local service less often.";
        // Spend at most one early recovery per interval. Network flaps
        // neither reset a failed attempt's backoff nor move its deadline.
        if (!offline && active() && !request && performance.now() >= Math.max(retryAt, recoveryAt)) {
          recovering = true;
        }
      }
      if (!active()) return stop();
      schedule();
    }
    async function refresh() {
      if (!active() || request) return;
      var controller = new AbortController();
      request = controller;
      var timeout = window.setTimeout(function () { controller.abort(); }, 12000);
      try {
        // A tag belongs only to this panel and its fixed refresh URL.
        var options = {cache: "no-store", signal: controller.signal};
        if (logTag) options.headers = {"If-None-Match": logTag};
        var response = await fetch(url, options);
        if (request !== controller || !active()) return;
        if (response.status === 401 || (response.redirected && new URL(response.url).pathname === "/login")) {
          enabled = false;
          logTag = null;
          if (toggle) toggle.disabled = true;
          controller.abort();
          window.location.replace("/login?expired=1");
          return;
        }
        // A log snapshot is HTML, but the fleet must carry JSON. Neither
        // endpoint requests a range or accepts a partial representation.
        var headers = response.headers;
        var nextTag = toggle && headers && headers.get("ETag");
        if (!nextTag || !/^"[0-9a-f]{64}"$/.test(nextTag)) nextTag = null;
        var unchanged = response.status === 304 && logTag && nextTag === logTag;
        if ((!unchanged && response.status !== 200) || response.redirected ||
            (headers && (headers.get("Content-Range") != null ||
              (!toggle && /(?:^|,)\s*(?:text\/html|application\/xhtml\+xml)\s*(?:;|,|$)/i.test(headers.get("Content-Type") || ""))))) {
          retryAt = performance.now() + retryAfter(response);
          // Rejected headers are enough. Do not drain a gateway error body.
          controller.abort();
          throw new Error();
        }
        var data = unchanged ? null : await parse(response);
        if (request !== controller || !active()) return;
        if (controller.signal.aborted) throw new Error();
        var message = unchanged ? "Checked " + new Date().toLocaleTimeString() : update(data, nextTag);
        // The entire fragment must pass the update checks before it can
        // serve as the baseline for the next conditional request.
        logTag = nextTag;
        interval = 5000;
        retryAt = 0;
        if (navigator.onLine === false) message += " Browser offline. Checking locally every 30s.";
        if (status.textContent !== message) status.textContent = message;
      } catch (_) {
        if (request === controller && active()) {
          logTag = null;
          interval = Math.min(60000, interval * 2);
          var seconds = Math.ceil(Math.max(retryAt - performance.now(), period()) / 1000);
          status.textContent = (navigator.onLine === false ? "Browser offline. " : "") +
            "Refresh failed. Showing last snapshot. Retrying in " + seconds + "s.";
        }
      } finally {
        window.clearTimeout(timeout);
        if (request === controller) {
          request = null;
          settled();
          schedule();
        }
      }
    }
    document.addEventListener("visibilitychange", resume);
    window.addEventListener("online", resume);
    window.addEventListener("offline", resume);
    window.addEventListener("pagehide", function () { shown = false; stop(); });
    window.addEventListener("pageshow", function () {
      if (!shown) { shown = true; resume(); }
    });
    if (toggle) {
      toggle.hidden = false;
      toggle.addEventListener("click", function () {
        enabled = !enabled;
        toggle.setAttribute("aria-pressed", String(enabled));
        toggle.textContent = enabled ? "Pause auto-refresh" : "Auto-refresh every 5s";
        var wait = Math.ceil(waitMs() / 1000);
        status.textContent = !enabled ? "Paused" : wait > 0 ? "Next check in " + wait + "s." : "Refreshing…";
        resume();
      });
    }
    if (active() && navigator.onLine === false) status.textContent = "Browser offline. Checking the local service less often.";
    schedule();
  }

  function showProcess(element, status) {
    var dot = element.classList.contains("status-dot");
    element.className = (dot ? "status-dot " : "badge ") + status.toLowerCase();
    if (!dot) element.textContent = status;
    element.dataset.nodeStatus = status;
  }

  var fleetRows = document.querySelectorAll("tbody tr[data-node-id]");
  var drawer = document.getElementById("ec2-instance-drawer");
  var selectedRow = fleetRows[0];
  if (fleetRows.length) {
    var fleetStatus = document.createElement("p");
    fleetStatus.className = "muted fleet-refresh-status";
    fleetStatus.setAttribute("role", "status");
    (selectedRow.closest(".scroll-x") || selectedRow.closest("table")).before(fleetStatus);
    var changed = false;
    refreshSnapshots("/api/fleet?view=process", function (r) { return r.json(); }, function (data) {
      // Validate the entire snapshot before disabling any operator controls.
      if (!Array.isArray(data.nodes)) throw new Error();
      var states = new Map();
      for (var node of data.nodes) {
        if (typeof node.id !== "string" || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/.test(node.id) ||
            states.has(node.id) || !["Running", "Starting", "Stopped", "Error"].includes(node.status)) throw new Error();
        states.set(node.id, node.status);
      }
      fleetRows.forEach(function (row) {
        var status = states.get(row.dataset.nodeId) || "Unavailable";
        var old = row.dataset.nodeStatus || row.querySelector("[data-node-status]").dataset.nodeStatus;
        if (status === old) return;
        row.dataset.nodeStatus = status;
        row.querySelectorAll("[data-node-status]").forEach(function (label) { showProcess(label, status); });
        if (drawer && selectedRow === row) showProcess(drawer.querySelector("[data-drawer-status]"), status);
        // The actions were rendered for the old state. Do not repurpose a
        // button under the operator's finger when a background reply arrives.
        row.querySelectorAll("form button").forEach(function (button) { button.disabled = true; });
        var selection = row.querySelector('input[name="node_ids"]');
        if (selection) {
          selection.checked = false;
          selection.disabled = true;
        }
        row.querySelectorAll("[data-sample-ttl]").forEach(function (sample) {
          sample.removeAttribute("data-sample-ttl");
          sample.textContent = "Reload to check this process.";
        });
        changed = true;
      });
      return changed ? "Process status changed. Reload for current totals, health and controls." : "";
    }, fleetStatus);
  }

  var logToggle = document.querySelector("[data-log-toggle]");
  if (logToggle) {
    var logPanel = document.querySelector("[data-log-node]"), lastLog;
    var narrowLogs = window.matchMedia ? window.matchMedia("(max-width: 680px)") : {matches: false};
    var filters = document.querySelector("[data-log-filtered]");
    if (filters && !narrowLogs.matches) filters.open = true;
    function prepareDiagnosis(panel, previous) {
      var review = panel.querySelector(".log-diagnosis");
      if (review) review.open = previous ? previous.open : !narrowLogs.matches;
      return review;
    }
    prepareDiagnosis(logPanel);
    var initialTail = logPanel.querySelector("pre");
    if (initialTail) initialTail.scrollTop = initialTail.scrollHeight;
    var logUrl = new URL(document.querySelector("[data-log-refresh]").href);
    logUrl.searchParams.set("stream", "1");
    refreshSnapshots(logUrl, function (r) { return r.text(); }, function (text, tag) {
      if (typeof text !== "string") throw new Error();
      if (text === lastLog) {
        if (tag) lastLog = null;
        return "Checked " + new Date().toLocaleTimeString();
      }
      // DOMParser silently closes truncated fragments. A stream is one
      // section for this node, containing either log lines or an empty state.
      if (!text.trimEnd().endsWith("</section>")) throw new Error();
      var page = new DOMParser().parseFromString(text, "text/html");
      var next = page.body.firstElementChild;
      if (page.body.childElementCount !== 1 || next.localName !== "section" ||
          next.dataset.logNode !== logPanel.dataset.logNode || next.querySelector("[data-log-node]")) throw new Error();
      var bodies = next.querySelectorAll(":scope > pre, :scope > .empty");
      if (bodies.length !== 1) throw new Error();
      var previous = logPanel.querySelector("pre");
      var updated = bodies[0].localName === "pre" ? bodies[0] : null;
      var review = logPanel.querySelector(".log-diagnosis");
      var updatedReview = prepareDiagnosis(next, review);
      var reviewFocused = review && review.contains(document.activeElement);
      // A focused excerpt can survive an unrelated append. Compare only
      // its own finding (line, pattern and evidence), never the whole panel.
      var excerpt = reviewFocused && updatedReview && document.activeElement.closest(".log-excerpt");
      var match;
      if (excerpt) {
        var row = excerpt.closest("tr");
        match = Array.from(updatedReview.querySelectorAll(".log-excerpt")).find(function (candidate) {
          return row && row.isEqualNode(candidate.closest("tr"));
        });
      }
      var excerptTop = match && excerpt.scrollTop, excerptLeft = match && excerpt.scrollLeft;
      var focused = previous && document.activeElement === previous;
      var top = previous ? previous.scrollTop : 0;
      var left = previous ? previous.scrollLeft : 0;
      var atEnd = !previous || top + previous.clientHeight >= previous.scrollHeight - 4;
      logPanel.replaceChildren(...next.childNodes);
      if (updated) {
        updated.scrollTop = atEnd ? updated.scrollHeight : top;
        updated.scrollLeft = left;
      }
      if (match) {
        match.scrollTop = excerptTop;
        match.scrollLeft = excerptLeft;
        match.focus({preventScroll: true});
      } else if (reviewFocused || focused) {
        var summary = reviewFocused && updatedReview && updatedReview.querySelector("summary");
        (summary || updated || logToggle).focus({preventScroll: true});
      }
      // Bounded fallback for small panels and older services without tags.
      lastLog = tag || text.length >= 32768 ? null : text;
      return "Updated " + new Date().toLocaleTimeString();
    }, document.querySelector("[data-log-status]"), logToggle);
  }
  // Node binary inference and installed runtime quick-picker
  function inferClientFromPath(path) {
    if (!path) return null;
    var trimmed = path.trim();
    if (!trimmed) return null;
    var normalized = trimmed.replace(/\\/g, "/");
    var filename = normalized.split("/").pop().toLowerCase();
    var stem = filename.replace(/\.(exe|dll)$/, "");
    if (stem.indexOf("neox-geth") !== -1 || (stem.indexOf("geth") !== -1 && stem.indexOf("reth") === -1)) {
      return { type: "neox-geth", label: "Neo X (neox-geth)" };
    }
    if (stem.indexOf("neox-rs") !== -1 || stem.indexOf("reth") !== -1) {
      return { type: "neox-rs", label: "Neo X (neox-rs)" };
    }
    if (stem.indexOf("neo-node") !== -1 || stem === "neo-rs") {
      return { type: "neo-rs", label: "Neo N3 (neo-rs)" };
    }
    if (stem.indexOf("neo-go") !== -1) {
      return { type: "neo-go", label: "Neo N3 (neo-go)" };
    }
    if (stem.indexOf("neo-cli") !== -1) {
      return { type: "neo-cli", label: "Neo N3 (neo-cli)" };
    }
    return null;
  }

  var binaryInput = document.getElementById("node_binary_path");
  var clientSelect = document.querySelector('select[name="node_type"]');
  var badge = document.getElementById("binary-inference-badge");

  if (binaryInput && clientSelect) {
    binaryInput.addEventListener("input", function () {
      var detected = inferClientFromPath(binaryInput.value);
      if (detected) {
        if (clientSelect.value !== detected.type) {
          clientSelect.value = detected.type;
        }
        if (badge) {
          badge.textContent = "✨ Auto-detected client: " + detected.label;
          badge.hidden = false;
        }
      } else {
        if (badge) badge.hidden = true;
      }
    });

    document.addEventListener("click", function (event) {
      var chip = event.target.closest(".runtime-chip");
      if (!chip) return;
      event.preventDefault();
      var binary = chip.getAttribute("data-binary");
      var version = chip.getAttribute("data-version");
      var client = chip.getAttribute("data-client");
      if (binary) binaryInput.value = binary;
      var versionInput = document.querySelector('input[name="runtime_version"]');
      if (versionInput && version) versionInput.value = version;
      if (clientSelect && client && clientSelect.value !== client) {
        clientSelect.value = client;
      }
      document.querySelectorAll(".runtime-chip").forEach(function (c) {
        c.classList.remove("runtime-chip-active");
      });
      chip.classList.add("runtime-chip-active");
      if (badge) {
        badge.textContent = "✅ Selected installed runtime: " + (client || "node") + (version ? " v" + version : "");
        badge.hidden = false;
      }
    });
  }

  // Role presets and conditional RPC service controls.
  //
  // These are reached through delegated `data-*` listeners rather than inline
  // `onchange` / `onclick` attributes. The content security policy pins
  // `script-src` to a hash of this very file and allows no `'unsafe-inline'`,
  // so the browser refuses to run an inline handler outright: the RPC toggle
  // would stop revealing its panel and the preset cards would stop filling the
  // form, with nothing on the page to say why.
  function applyRpcServiceState(enabled) {
    var configPanel = document.getElementById("rpc-config-panel");
    var disabledNotice = document.getElementById("rpc-disabled-notice");
    var statusTag = document.getElementById("rpc-status-tag");

    if (configPanel) configPanel.hidden = !enabled;
    if (disabledNotice) disabledNotice.hidden = enabled;

    if (statusTag) {
      statusTag.innerHTML = enabled
        ? '<span class="badge running">RPC Enabled</span>'
        : '<span class="badge stopped">RPC Disabled (P2P Only)</span>';
    }

    // Toggle RpcServer plugin checkbox if present
    var rpcServerCheckbox = document.querySelector('.plugin-checkbox[data-plugin="RpcServer"]');
    if (rpcServerCheckbox) {
      if (!enabled) {
        rpcServerCheckbox.checked = false;
        rpcServerCheckbox.disabled = true;
        rpcServerCheckbox.title = "RPC Server plugin requires JSON-RPC service to be enabled.";
      } else {
        rpcServerCheckbox.disabled = false;
        rpcServerCheckbox.checked = true;
        rpcServerCheckbox.title = "";
      }
    }
  }

  // The RPC service toggle. Delegated so the page needs no inline script.
  document.addEventListener("change", function (event) {
    var el = event.target;
    if (!el || !el.matches) return;
    if (!el.matches('[data-rpc-toggle]')) return;
    applyRpcServiceState(el.checked);
  });

  // The role preset cards. They only write into the form; they never submit it,
  // so an operator can pick a preset and still adjust the fields before saving.
  document.addEventListener("click", function (event) {
    var button = event.target && event.target.closest ? event.target.closest("[data-role-preset]") : null;
    if (!button) return;
    event.preventDefault();
    var role = button.getAttribute("data-role");
    var rpcFlag = button.getAttribute("data-rpc") === "1";
    var pluginsStr = button.getAttribute("data-plugins") || "";
    var storage = button.getAttribute("data-storage");

    // Update active highlight
    document.querySelectorAll(".role-preset-card").forEach(function (btn) {
      btn.classList.remove("active");
    });
    button.classList.add("active");

    // Update hidden role input
    var roleInput = document.getElementById("f-role");
    if (roleInput) roleInput.value = role;

    // Update RPC checkbox and panel
    var rpcCheckbox = document.getElementById("f-enable_rpc");
    if (rpcCheckbox) {
      rpcCheckbox.checked = rpcFlag;
      applyRpcServiceState(rpcFlag);
    }

    // Update recommended storage engine if selectable
    var storageSelect = document.querySelector('select[name="storage_engine"]');
    if (storageSelect && storage) {
      for (var i = 0; i < storageSelect.options.length; i++) {
        if (storageSelect.options[i].value.toLowerCase() === storage.toLowerCase()) {
          storageSelect.selectedIndex = i;
          break;
        }
      }
    }

    // Update plugin checkboxes
    var targetPlugins = pluginsStr ? pluginsStr.split(",") : [];
    document.querySelectorAll(".plugin-checkbox").forEach(function (cb) {
      var pluginId = cb.getAttribute("data-plugin");
      cb.checked = targetPlugins.indexOf(pluginId) !== -1;
    });
  });

  // Health is a snapshot. Expire it locally, even if this tab spent its
  // entire lifetime in the background. No polling or new RPC request.
  function expireSnapshots(readings) {
    if (!readings.length) return;
    var timer, start = Date.now() - performance.now();
    var pending = Array.from(readings, function (element) {
      var ttl = Number(element.dataset.sampleTtl) * 1000;
      return {element: element, ttl: Number.isFinite(ttl) ? ttl : 0};
    }).sort(function (a, b) { return b.ttl - a.ttl; });
    function check() {
      window.clearTimeout(timer);
      var elapsed = Math.max(performance.now(), Date.now() - start);
      while (pending.length && pending[pending.length - 1].ttl <= elapsed) {
        var element = pending.pop().element;
        if (element.hasAttribute("data-sample-ttl")) {
          element.textContent = element.hasAttribute("data-earlier-reading")
            ? "The earlier reading has expired. Compare again after a fresh sample."
            : "This sample has expired. Reload the page for a fresh sample.";
        }
      }
      if (!pending.length) {
        document.removeEventListener("visibilitychange", check);
        window.removeEventListener("pageshow", check);
      } else if (!document.hidden) {
        timer = window.setTimeout(check, Math.min(2147483647, pending[pending.length - 1].ttl - elapsed));
      }
    }
    document.addEventListener("visibilitychange", check);
    window.addEventListener("pageshow", check);
    check();
  }
  expireSnapshots(document.querySelectorAll("[data-sample-ttl]"));

  // The server selects the initial panel. Keep reload on the selected node
  // and drop one-shot query parameters such as Networking's live probe.
  var nodeTabs = document.querySelector(".aws-tab-container[data-node-path]");
  function revealNodeTab(tab, initial) {
    var bar = tab.parentElement;
    var rect = tab.getBoundingClientRect();
    var left = bar.getBoundingClientRect().left + bar.clientLeft;
    if (initial || rect.left < left || rect.right > left + bar.clientWidth) {
      bar.scrollLeft += rect.left - left - (bar.clientWidth - rect.width) / 2;
    }
  }
  if (nodeTabs) {
    var operations = document.querySelector(".node-operations");
    if (operations && window.matchMedia("(max-width: 680px)").matches) operations.open = false;
    var initial = nodeTabs.querySelector('[role="tab"][aria-selected="true"]');
    if (initial) {
      revealNodeTab(initial, true);
      if (new URL(location.href).searchParams.has("probe")) {
        window.history.replaceState(null, "", nodeTabs.dataset.nodePath + "?tab=" + initial.dataset.tabTarget);
      }
    }
    nodeTabs.querySelectorAll('[role="tab"][aria-selected="false"]').forEach(function (btn) { btn.tabIndex = -1; });
    nodeTabs.addEventListener("keydown", function (event) {
      if (!event.target.matches('[role="tab"]')) return;
      var tabs = Array.from(nodeTabs.querySelectorAll('[role="tab"]'));
      var i = tabs.indexOf(event.target);
      if (event.key === " ") {
        event.preventDefault();
        event.target.click();
        return;
      }
      if (event.key === "ArrowRight") i = (i + 1) % tabs.length;
      else if (event.key === "ArrowLeft") i = (i + tabs.length - 1) % tabs.length;
      else if (event.key === "Home") i = 0;
      else if (event.key === "End") i = tabs.length - 1;
      else return;
      event.preventDefault();
      tabs[i].focus({preventScroll: true});
      tabs[i].click();
    });
  }
  document.addEventListener("click", function (event) {
    var tabBtn = event.target && event.target.closest ? event.target.closest("[data-tab-target]") : null;
    if (!tabBtn) return;
    var targetId = tabBtn.getAttribute("data-tab-target");
    var container = tabBtn.closest(".aws-tab-container");
    if (!container || event.defaultPrevented || event.button !== 0 ||
        event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    container.querySelectorAll("[data-tab-target]").forEach(function (btn) {
      var isMatch = btn === tabBtn;
      btn.tabIndex = isMatch ? 0 : -1;
      btn.classList.toggle("active", isMatch);
      btn.setAttribute("aria-selected", isMatch ? "true" : "false");
    });
    container.querySelectorAll("[data-tab-panel]").forEach(function (panel) {
      var isMatch = panel.getAttribute("data-tab-panel") === targetId;
      panel.classList.toggle("active", isMatch);
    });
    if (container.dataset.nodePath) {
      revealNodeTab(tabBtn, false);
      window.history.replaceState(null, "", container.dataset.nodePath + "?tab=" + encodeURIComponent(targetId));
    }
  });

  // CSP-safe bulk toggle all nodes
  document.addEventListener("click", function (event) {
    var btn = event.target && event.target.closest ? event.target.closest('[data-action="toggle-all-nodes"]') : null;
    if (!btn) return;
    var cbs = document.querySelectorAll('input[name="node_ids"]:enabled');
    var allChecked = Array.from(cbs).every(function (c) { return c.checked; });
    cbs.forEach(function (c) { c.checked = !allChecked; });
  });

  // Global search shortcut (press / when not inside an input)
  document.addEventListener("keydown", function (event) {
    if (event.key === "/" && document.activeElement && !document.activeElement.matches("input, textarea, select")) {
      var searchInput = document.getElementById("global-resource-search") || document.querySelector('input[name="q"]');
      if (searchInput) {
        event.preventDefault();
        searchInput.focus();
        searchInput.select();
      }
    }
  });

  // Progressive clipboard copy for elements with data-copy-target attribute
  document.addEventListener("click", function (event) {
    var btn = event.target && event.target.closest ? event.target.closest("[data-copy-target]") : null;
    if (!btn) return;
    var targetId = btn.getAttribute("data-copy-target");
    var target = document.getElementById(targetId);
    if (!target) return;
    var text = target.value || target.textContent || "";
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(function () {
        var original = btn.textContent;
        btn.textContent = "✓ Copied!";
        setTimeout(function () {
          btn.textContent = original;
        }, 1500);
      });
    }
  });

  // Progressive confirmation prompt for forms with data-confirm attribute (CSP compliant)
  document.addEventListener("submit", function (event) {
    var form = event.target;
    var msg = form && form.getAttribute ? form.getAttribute("data-confirm") : null;
    if (msg && !window.confirm(msg)) {
      event.preventDefault();
    }
  });

  // Progressive Node Master-Detail Row Selection
  document.addEventListener("click", function (event) {
    var row = event.target && event.target.closest ? event.target.closest("tbody tr[data-node-id]") : null;
    if (!row || !drawer) return;
    if (event.target.closest("input, button, a, form, select, label")) return;
    document.querySelectorAll("tbody tr[data-node-id]").forEach(function (r) {
      r.classList.remove("aws-row-selected");
      r.removeAttribute("aria-selected");
    });
    row.classList.add("aws-row-selected");
    row.setAttribute("aria-selected", "true");
    selectedRow = row;
    var name = row.getAttribute("data-node-name");
    var id = row.getAttribute("data-node-id");
    var type = row.getAttribute("data-node-type");
    var net = row.getAttribute("data-node-net");
    var ver = row.getAttribute("data-node-ver");
    var rpc = row.getAttribute("data-node-rpc-port");
    var p2p = row.getAttribute("data-node-p2p-port");
    var role = row.getAttribute("data-node-role");
    var signer = row.getAttribute("data-node-signer");
    var status = row.getAttribute("data-node-status");
    if (name) {
      var nameEl = drawer.querySelector("[data-drawer-name]");
      if (nameEl) nameEl.textContent = name;
    }
    if (id) {
      var idEl = drawer.querySelector("[data-drawer-id]");
      if (idEl) idEl.textContent = "(" + id + ")";
      var studioLink = drawer.querySelector("[data-drawer-studio-link]");
      if (studioLink) studioLink.href = "/nodes/" + encodeURIComponent(id);
      var logLink = drawer.querySelector("[data-drawer-log-link]");
      if (logLink) logLink.href = "/logs?node=" + encodeURIComponent(id);
    }
    if (type) {
      var typeEl = drawer.querySelector("[data-drawer-type]");
      if (typeEl) typeEl.textContent = type;
    }
    if (ver) {
      var verEl = drawer.querySelector("[data-drawer-ami]");
      if (verEl) verEl.textContent = ver;
    }
    if (net) {
      var netEl = drawer.querySelector("[data-drawer-net]");
      if (netEl) netEl.textContent = net;
    }
    if (rpc) {
      var rpcEl = drawer.querySelector("[data-drawer-rpc]");
      if (rpcEl) rpcEl.textContent = rpc === "0" ? "off" : ":" + rpc;
    }
    if (p2p) {
      var p2pEl = drawer.querySelector("[data-drawer-p2p]");
      if (p2pEl) p2pEl.textContent = p2p === "0" ? "off" : ":" + p2p;
    }
    if (signer) {
      var signerEl = drawer.querySelector("[data-drawer-signer]");
      if (signerEl) signerEl.textContent = signer;
    }
    if (role) {
      var roleEl = drawer.querySelector("[data-drawer-role]");
      if (roleEl) roleEl.textContent = role;
    }
    if (status) {
      var statusEl = drawer.querySelector("[data-drawer-status]");
      if (statusEl) showProcess(statusEl, status);
    }
  });

  // A file download leaves the review page open. Clear the operator token
  // once the browser has copied the form data for this single-use request.
  document.addEventListener("formdata", function (event) {
    var form = event.target;
    if (!form || form.getAttribute("action") !== "/assistant/sign") return;
    var token = form.querySelector("input[name=token]");
    if (token) token.value = "";
  });

  // A form that takes a while leaves the operator staring at a page that has
  // not changed. The marker beside the button says the click registered.
  //
  // The listener never calls `preventDefault`, so the form submits exactly as
  // it would without this script — the marker is an addition, not a gate. A
  // browser with scripting disabled sees a page that behaves identically.
  document.addEventListener("submit", function (event) {
    var form = event.target;
    if (!form || !form.querySelector) return;
    if (!form.querySelector("[data-pending]")) return;
    form.setAttribute("data-pending-state", "running");
  });

})();
"#;
