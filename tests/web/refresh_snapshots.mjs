// Run locally with "node --test tests/web/refresh_snapshots.mjs".
// Execute the shipped script with a deterministic clock and no network.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";

const source = readFileSync(new URL("../../src/web/assets/script.rs", import.meta.url), "utf8");
const script = source.match(/pub const SCRIPT: &str = r#"([\s\S]*?)"#;/)[1];

function page(logs, result, readings = [], wide = false, diagnosis = false) {
  let now = 0, sequence = 0;
  const timers = new Map(), window = new EventTarget(), document = new EventTarget();
  const toggle = new EventTarget(), status = { setAttribute() {} };
  const state = { result, calls: [], tags: [], aborts: 0, updates: 0, redirects: [], skew: 0 };
  state.timerCount = () => timers.size;
  const navigator = { onLine: result !== "offline" };
  const emit = (target, type) => target.dispatchEvent(new Event(type));
  window.setTimeout = (fn, delay) => {
    timers.set(++sequence, { fn, at: now + delay });
    return sequence;
  };
  window.clearTimeout = id => timers.delete(id);
  window.location = { replace: url => state.redirects.push(url) };
  const flush = () => new Promise(resolve => setImmediate(resolve));
  state.advance = async ms => {
    const end = now + ms;
    await flush();
    for (;;) {
      const next = [...timers].sort((a, b) => a[1].at - b[1].at)[0];
      if (!next || next[1].at > end) break;
      now = next[1].at;
      timers.delete(next[0]);
      next[1].fn();
      await flush();
    }
    now = end;
  };
  state.hidden = hide => { document.hidden = hide; emit(document, "visibilitychange"); };
  state.cached = hide => emit(window, hide ? "pagehide" : "pageshow");
  state.online = value => { navigator.onLine = value; emit(window, value ? "online" : "offline"); };
  state.click = () => { if (!toggle.disabled) emit(toggle, "click"); };
  state.status = status;
  toggle.setAttribute = () => {};
  state.selection = { checked: true, disabled: false };
  const row = { dataset: { nodeId: "n", nodeStatus: "Running" }, closest: () => ({ before() {} }),
    querySelector: q => q === 'input[name="node_ids"]' ? state.selection : null, querySelectorAll: () => [] };
  state.row = row;
  state.fragments = [{ id: "n" }];
  window.matchMedia = () => ({ matches: !wide });
  const viewport = () => ({
    localName: "pre", scrollHeight: 240, clientHeight: 40, top: 0, scrollLeft: 0,
    get scrollTop() { return this.top; },
    set scrollTop(value) { this.top = Math.min(this.scrollHeight - this.clientHeight, value); },
    focus(opts) { if (opts) assert.equal(opts.preventScroll, true); document.activeElement = this; },
  });
  const review = (evidence = "12/WARN/same long excerpt") => {
    const row = { evidence, isEqualNode(other) { return this.evidence === other.evidence; } };
    const excerpt = { ...viewport(), closest(q) { return q === "tr" ? row : this; } };
    return {
      localName: "details", open: true, excerpt,
      summary: { focus: viewport().focus, closest() { return null; } },
      contains(element) { return element === this.summary || element === this.excerpt; },
      querySelector(q) { return q === "summary" ? this.summary : null; },
      querySelectorAll(q) { return q === ".log-excerpt" ? [this.excerpt] : []; },
    };
  };
  state.excerptFocused = () => state.review?.excerpt === document.activeElement;
  state.review = diagnosis ? review() : null;
  state.reviewFocused = () => state.review?.summary === document.activeElement;
  state.viewport = viewport();
  state.focused = () => state.viewport === document.activeElement;
  state.filters = { open: false };
  const panel = { dataset: { logNode: "n" }, childNodes: [],
    querySelector: q => q === "pre" ? state.viewport : q === ".log-diagnosis" ? state.review : null,
    replaceChildren(...body) {
      state.updates++;
      state.viewport = body.find(b => b.localName === "pre");
      state.review = body.find(b => b.localName === "details");
    } };
  const controls = { "[data-log-filtered]": state.filters, "[data-log-toggle]": toggle, "[data-log-status]": status,
    "[data-log-refresh]": { href: "http://fixture.invalid/logs" }, "[data-log-node]": panel };
  document.querySelectorAll = q => q === "[data-sample-ttl]" ? readings :
    !logs && q === "tbody tr[data-node-id]" ? [row] : [];
  document.querySelector = q => logs && controls[q] || null;
  document.getElementById = () => null;
  document.createElement = () => status;
  const fetch = async (_, { signal, headers }) => {
    state.calls.push(now);
    state.tags.push(new Headers(headers).get("If-None-Match"));
    state.signal = signal;
    if (state.result === "network") throw Error("offline");
    if (state.result === "hung") return new Promise((resolve, reject) => {
      state.complete = () => resolve(reply);
      signal.addEventListener("abort", () => { state.aborts++; reject(Error("cancelled")); });
    });
    return { ...reply, ...state.result };
  };
  const reply = { ok: true, status: 200, json: () => ({ nodes: [{ id: "n", status: "Running" }] }),
    text: () => '<section data-log-node="n"><pre>unchanged</pre></section>' };
  runInNewContext(script, { window, document, navigator, fetch, URL, AbortController,
    performance: { now: () => now }, Date: class extends Date { static now() { return now + state.skew; } },
    DOMParser: class { parseFromString() {
      const sections = state.fragments.map(({ id, nested, bodies = ["pre"], tag = "section", evidence }) => ({
        dataset: { logNode: id }, localName: tag,
        childNodes: [...(diagnosis && evidence !== null ? [review(evidence)] : []),
          ...bodies.map(localName => localName === "pre" ? viewport() : { localName })],
        querySelector(q) {
          if (q === ".log-diagnosis") return this.childNodes.find(b => b.localName === "details");
          return q === "[data-log-node]" && nested ? panel : null;
        },
        querySelectorAll(q) { return q === ":scope > pre, :scope > .empty" ?
          this.childNodes.filter(b => b.localName !== "details") : []; },
      }));
      return { body: { firstElementChild: sections[0], childElementCount: sections.length },
        querySelector: () => sections[0] };
    } } });
  return state;
}

test("appending log lines keeps focus and scroll only on the same diagnosis evidence", async () => {
  const p = page(true, {}, [], false, true);
  p.review.open = true;
  p.review.excerpt.focus();
  p.review.excerpt.scrollTop = 96;
  p.review.excerpt.scrollLeft = 7;
  p.click();
  await p.advance(0);
  const append = async evidence => {
    p.fragments = [{ id: "n", evidence }];
    p.result = { text: () => `<section data-log-node="n"><pre>${"INFO\n".repeat(p.calls.length + 1)}</pre></section>` };
    await p.advance(5000);
  };
  await append("12/WARN/same long excerpt");
  assert.equal(p.excerptFocused(), true);
  assert.equal(p.review.excerpt.scrollTop, 96);
  assert.equal(p.review.excerpt.scrollLeft, 7);
  for (const changed of ["13/WARN/same long excerpt", "13/ERROR/same long excerpt", "13/ERROR/replacement"]) {
    p.review.excerpt.focus();
    p.review.excerpt.scrollTop = 96;
    await append(changed);
    assert.equal(p.reviewFocused(), true);
    assert.equal(p.review.excerpt.scrollTop, 0);
  }
  p.review.excerpt.focus();
  await append(null);
  assert.equal(p.focused(), true);
});

test("a log diagnosis preserves the disclosure and keyboard focus only for its own node", async () => {
  const p = page(true, {}, [], false, true);
  assert.equal(p.review.open, false);
  p.review.open = true;
  p.review.summary.focus();
  const before = p.review;
  p.click();
  await p.advance(0);
  assert.notEqual(p.review, before);
  assert.equal(p.review.open, true);
  assert.equal(p.reviewFocused(), true);
  const accepted = p.review;
  p.fragments = [{ id: "elsewhere" }];
  p.result = { text: () => '<section data-log-node="elsewhere"><pre>different</pre></section>' };
  await p.advance(5000);
  assert.equal(p.review, accepted);
  assert.equal(p.reviewFocused(), true);
  assert.match(p.status.textContent, /last snapshot/);
  const desktop = page(true, {}, [], true, true);
  assert.equal(desktop.review.open, true);
  desktop.review.open = false;
  desktop.click();
  await desktop.advance(0);
  assert.equal(desktop.review.open, false);
  assert.equal(desktop.reviewFocused(), false);
});

test("logs start at the latest line and keep a focused reader's place on refresh", async () => {
  const p = page(true, {});
  assert.equal(p.viewport.scrollTop, 200);
  assert.equal(p.filters.open, false);
  p.filters.open = true;
  p.viewport.scrollTop = 43;
  p.viewport.scrollLeft = 71;
  p.viewport.focus();
  p.click();
  await p.advance(0);
  assert.equal(p.viewport.scrollTop, 43);
  assert.equal(p.viewport.scrollLeft, 71);
  assert.equal(p.focused(), true);
  p.hidden(true);
  p.hidden(false);
  assert.equal(p.filters.open, true);
  p.viewport.scrollTop = 198;
  p.result = { text: () => '<section data-log-node="n"><pre>more</pre></section>' };
  await p.advance(5000);
  assert.equal(p.viewport.scrollTop, 200);
  assert.equal(p.viewport.scrollLeft, 71);
  const previous = p.viewport;
  p.result = "network";
  await p.advance(5000);
  assert.equal(p.viewport, previous);
  assert.equal(p.focused(), true);
  const wide = page(true, {}, [], true);
  assert.equal(wide.filters.open, true);
  assert.equal(wide.calls.length, 0);
  wide.filters.open = false;
  wide.cached(true);
  wide.cached(false);
  assert.equal(wide.filters.open, false);
});

test("a process snapshot validates every ID before changing status or controls", async () => {
  for (const id of ["n", 42, "bad id", "x".repeat(129)]) {
    const p = page(false, { json: () => ({ nodes: [
      { id: "n", status: "Error" }, { id, status: "Stopped" },
    ] }) });
    await p.advance(5000);
    assert.equal(p.row.dataset.nodeStatus, "Running");
    assert.deepEqual(p.selection, { checked: true, disabled: false });
    assert.match(p.status.textContent, /last snapshot/);
    p.result = { json: () => ({ nodes: [] }) };
    await p.advance(9999);
    assert.equal(p.calls.length, 1);
    await p.advance(1);
    assert.equal(p.row.dataset.nodeStatus, "Unavailable");
    assert.deepEqual(p.selection, { checked: false, disabled: true });
  }
});

test("log fragments must have a single matching stream, including on recovery", async () => {
  for (const fragments of [
    [{ id: "n" }, { id: "other" }], [{ id: "n" }, { id: "n" }], [{ id: "n", nested: true }],
    [{ id: "other" }], [{ id: "n", tag: "div" }], [{ id: "n", bodies: [] }],
    [{ id: "n", bodies: ["pre", "pre"] }],
  ]) {
    const p = page(true, 200);
    p.click();
    await p.advance(0);
    assert.equal(p.updates, 1);
    p.fragments = fragments;
    p.result = { text: () => '<section data-log-node="n"><div class="empty"></div></section>' };
    await p.advance(5000);
    assert.equal(p.updates, 1);
    assert.match(p.status.textContent, /last snapshot/);
    p.fragments = [{ id: "n", bodies: ["div"] }]; // The empty-log state.
    await p.advance(9999);
    assert.equal(p.calls.length, 2);
    await p.advance(1);
    assert.equal(p.updates, 2);
    assert.doesNotMatch(p.status.textContent, /failed/);
  }
});

const tagA = '"' + "a".repeat(64) + '"';
const tagB = '"' + "b".repeat(64) + '"';
function logReply(status, tag, extra = {}) {
  const headers = new Headers(extra);
  if (tag) headers.set("ETag", tag);
  return { status, headers };
}

test("only a validated log panel supplies a validator and accepts a matching 304", async () => {
  const p = page(true, logReply(200, tagA));
  p.click();
  await p.advance(0);
  const cached = logReply(304, tagA);
  cached.text = () => assert.fail("a 304 has no body to decode");
  p.result = cached;
  await p.advance(5000);
  assert.deepEqual(p.tags, [null, tagA]);
  assert.equal(p.updates, 1);
  assert.match(p.status.textContent, /^Checked /);
  p.hidden(true);
  await p.advance(12000);
  p.hidden(false);
  await p.advance(0);
  assert.deepEqual(p.tags, [null, tagA, tagA]);
  assert.equal(p.updates, 1);
  p.result = { ...logReply(200, tagB), text: () => '<section data-log-node="n"><pre>new</pre></section>' };
  await p.advance(5000);
  assert.equal(p.updates, 2);
  p.result = logReply(304, tagB);
  await p.advance(5000);
  assert.equal(p.tags.at(-1), tagB);
  assert.match(p.status.textContent, /^Checked /);
  assert.equal(p.updates, 2);
  const fresh = page(true, cached);
  fresh.click();
  await fresh.advance(0);
  assert.deepEqual(fresh.tags, [null]);
  assert.match(fresh.status.textContent, /last snapshot/);
});

test("log errors preserve the panel, clear the validator and keep the backoff", async () => {
  for (const invalid of [
    logReply(304, tagB), logReply(304), logReply(304, "W/" + tagA),
    logReply(304, tagA, { "Content-Range": "" }),
    { ...logReply(304, tagA), redirected: true, url: "http://fixture.invalid/other" },
    logReply(404, tagA), logReply(503, tagA), "network",
    { ...logReply(200, tagB), text: () => "<section>partial" },
  ]) {
    const p = page(true, logReply(200, tagA));
    p.click();
    await p.advance(0);
    p.result = invalid;
    await p.advance(5000);
    assert.deepEqual(p.tags, [null, tagA]);
    assert.equal(p.updates, 1);
    assert.match(p.status.textContent, /last snapshot/);
    p.result = logReply(200, tagB);
    await p.advance(9999);
    assert.equal(p.tags.length, 2);
    await p.advance(1);
    assert.deepEqual(p.tags, [null, tagA, null]);
    assert.doesNotMatch(p.status.textContent, /failed/);
  }
});

test("old services, malformed tags and fleet responses stay unconditional", async () => {
  for (const tag of [null, "W/" + tagA, '"short"', tagA + ", " + tagB]) {
    const p = page(true, logReply(200, tag));
    p.click();
    await p.advance(5000);
    assert.equal(p.updates, 1);
    assert.deepEqual(p.tags, [null, null]);
  }
  const fleet = page(false, logReply(200, tagA));
  await fleet.advance(5000);
  fleet.result = logReply(304, tagA);
  await fleet.advance(5000);
  assert.deepEqual(fleet.tags, [null, null]);
  assert.match(fleet.status.textContent, /last snapshot/);
});

test("a truncated log panel is not completed by HTML error recovery", async () => {
  const p = page(true, { text: () => '<section data-log-node="n"><pre>partial' });
  p.click();
  await p.advance(0);
  assert.equal(p.updates, 0);
  assert.match(p.status.textContent, /last snapshot/);
});

test("an earlier comparison expires before the current sample on the same timer", async () => {
  const reading = (seconds, earlier) => ({
    dataset: { sampleTtl: String(seconds) }, textContent: "active",
    hasAttribute: name => name === "data-sample-ttl" || (earlier && name === "data-earlier-reading"),
  });
  const current = reading(90, false), earlier = reading(30, true);
  const p = page(true, 200, [current, earlier]);
  assert.equal(p.timerCount(), 1);
  await p.advance(10_000);
  assert.equal(earlier.textContent, "active");
  await p.advance(25_000);
  assert.match(earlier.textContent, /The earlier reading has expired/);
  assert.equal(current.textContent, "active");
  assert.equal(p.timerCount(), 1);
  await p.advance(60_000);
  assert.match(current.textContent, /This sample has expired/);
  assert.equal(p.timerCount(), 0);
  assert.deepEqual(p.calls, []);
});

const limited = seconds => ({ ok: false, status: 429, headers: { get: () => seconds } });
for (const logs of [false, true]) {
  const surface = logs ? "logs" : "fleet";
  async function first(result) {
    const p = page(logs, result);
    if (logs) {
      await p.advance(60_000);
      assert.equal(p.calls.length, 0);
      p.click();
    }
    await p.advance(logs ? 0 : result === "offline" ? 30_000 : 5_000);
    assert.equal(p.calls.length, 1);
    return p;
  }

  test(surface + " retains the last snapshot on incomplete successes, then recovers", async () => {
    const invalid = [
      { status: 201 }, { status: 206 },
      { headers: new Headers({ "Content-Range": "items 0-2/3" }) },
      { headers: new Headers({ "Content-Range": "" }) },
      { status: 403 }, { status: 429 }, { status: 500 }, { status: 503, ok: false },
      { redirected: true, url: "http://fixture.invalid/other" },
    ];
    if (!logs) invalid.push({ headers: new Headers({ "Content-Type": "application/json, TEXT/HTML" }) });
    for (const reply of invalid) {
      const p = await first(200);
      let parsed = false;
      p.result = { ...reply, json() { parsed = true; return { nodes: [] }; }, text() { parsed = true; return "changed"; } };
      await p.advance(5000);
      assert.equal(parsed, false, JSON.stringify(reply));
      assert.equal(p.signal.aborted, true, JSON.stringify(reply));
      assert.match(p.status.textContent, /last snapshot/);
      p.result = 200;
      await p.advance(9999);
      assert.equal(p.calls.length, 2);
      await p.advance(1);
      assert.equal(p.calls.length, 3);
      assert.equal(p.signal.aborted, false);
      assert.doesNotMatch(p.status.textContent, /failed/);
      assert.equal(p.updates, logs ? 1 : 0);
    }
  });

  test(surface + " keeps cadence through hidden tabs and the back/forward cache", async () => {
    for (const event of ["hidden", "cached"]) {
      for (const [result, expected] of [
        [200, 2], ["network", 1], [{ ok: false, status: 503 }, 1],
        [limited("1"), 1], [limited("90"), 1], ["offline", 1], ["hung", 2],
      ]) {
        const p = await first(result);
        for (let i = 0; i < 18; i++) {
          p[event](true);
          await p.advance(500);
          p[event](false);
          await p.advance(0);
        }
        assert.equal(p.calls.length, expected, event + " " + JSON.stringify(result));
        if (result === "hung") assert.equal(p.aborts, 2);
        if (logs && result === 200) assert.equal(p.updates, 1);
      }
    }
  });

  test(surface + " resumes overdue reads and honors server delays across clock changes", async () => {
    const p = await first(limited("90"));
    assert.equal(p.signal.aborted, true);
    p.hidden(true);
    p.skew = -600_000;
    await p.advance(89_999);
    p.result = 200;
    p.online(false);
    p.online(true);
    p.hidden(false);
    assert.equal(p.calls.length, 1);
    await p.advance(1);
    assert.equal(p.calls.length, 2);
    p.online(true);
    await p.advance(0);
    assert.equal(p.calls.length, 2);
    p.cached(true);
    await p.advance(50_000);
    p.cached(false);
    await p.advance(0);
    assert.equal(p.calls.length, 3);
    p.online(false);
    p.online(true);
    await p.advance(0);
    assert.equal(p.calls.length, 4);
  });

  test(surface + " permits the first recovery without polling on each network flap", async () => {
    for (const [result, expected] of [
      [200, 3], ["network", 2], [{ ok: false, status: 503 }, 2], [limited("1"), 2], [limited("90"), 1],
    ]) {
      const p = await first(result);
      for (let i = 0; i < 18; i++) {
        p.online(false);
        await p.advance(250);
        p.online(true);
        await p.advance(250);
      }
      assert.equal(p.calls.length, expected, JSON.stringify(result));
    }
  });

  test(surface + " times out once and resumes after the failure delay", async () => {
    const p = await first("hung");
    await p.advance(12_000);
    assert.equal(p.aborts, 1);
    p.hidden(true);
    await p.advance(9_999);
    p.hidden(false);
    assert.equal(p.calls.length, 1);
    await p.advance(1);
    assert.equal(p.calls.length, 2);
  });

  test(surface + " doubles failed intervals, caps them and resets after success", async () => {
    const p = await first("network");
    for (const delay of [10, 20, 40, 60, 60]) {
      const before = p.calls.length;
      await p.advance(delay * 1000 - 1);
      p.online(true);
      assert.equal(p.calls.length, before);
      await p.advance(1);
      assert.equal(p.calls.length, before + 1);
    }
    p.result = 200;
    await p.advance(60_000);
    const before = p.calls.length;
    await p.advance(5_000);
    assert.equal(p.calls.length, before + 1);
  });

  test(surface + " waits after a slow reply and stops after login expiry", async () => {
    const p = await first("hung");
    await p.advance(8_000);
    p.complete();
    await p.advance(0);
    p.hidden(true);
    p.hidden(false);
    p.result = { ok: false, status: 401 };
    await p.advance(4_999);
    assert.equal(p.calls.length, 1);
    await p.advance(1);
    p.hidden(true);
    p.hidden(false);
    p.click();
    await p.advance(120_000);
    assert.equal(p.calls.length, 2);
    assert.deepEqual(p.redirects, ["/login?expired=1"]);
    assert.equal(p.signal.aborted, true);
    const login = await first({ redirected: true, url: "http://fixture.invalid/login" });
    await login.advance(120_000);
    assert.equal(login.signal.aborted, true);
    assert.equal(login.calls.length, 1);
    assert.deepEqual(login.redirects, ["/login?expired=1"]);
  });
}

test("the log switch cancels in-flight work and preserves a pending wait", async () => {
  const p = page(true, "hung");
  p.click();
  await p.advance(0);
  p.click();
  p.result = limited("90");
  p.click();
  await p.advance(4_999);
  assert.equal(p.aborts, 1);
  assert.equal(p.calls.length, 1);
  await p.advance(1);
  p.click();
  p.click();
  await p.advance(89_999);
  assert.equal(p.calls.length, 2);
  p.click();
  await p.advance(60_000);
  assert.equal(p.calls.length, 2);
  p.click();
  assert.equal(p.calls.length, 3);
});
