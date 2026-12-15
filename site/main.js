// Vim demo: types a command, shows what it selects, then moves on. Without JS the static
// code in #vim-code stays as it is.
(() => {
  const pre = document.getElementById("vim-code");
  if (!pre || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const modeEl = document.getElementById("vim-mode");
  const keysEl = document.getElementById("vim-keys");
  const descEl = document.getElementById("vim-desc");

  const LINES = [
    "pub fn block_segment(line: &str, right: Option<usize>) {",
    "    let start = line.char_indices().nth(left)?.0;",
    "    let end = match right {",
    "        Some(right) => byte_of_char(line, right + 1),",
    "        None => line.len(),",
    "    };",
    "    Some(start..end.max(start))",
    "}",
  ];
  const FIRST_LINE_NO = 76;
  const col = (row, text, after = 0) => LINES[row].indexOf(text) + after;

  // Each step: where the cursor starts, the keys typed, and the result.
  const STEPS = [
    { cursor: [3, col(3, "byte")], keys: ["v", "i", "{"], mode: "VISUAL", desc: "inner block",
      sel: [[3, 0], [4, LINES[4].length - 1]] },
    { cursor: [3, col(3, "byte")], keys: ["v", "a", "{"], mode: "VISUAL", desc: "a block, braces too",
      sel: [[2, col(2, "{")], [5, col(5, "}")]] },
    { cursor: [1, col(1, "indices")], keys: ["v", "i", "w"], mode: "VISUAL", desc: "inner word",
      sel: [[1, col(1, "char_indices")], [1, col(1, "char_indices", 11)]] },
    { cursor: [3, col(3, "right +")], keys: ["c", "i", "("], mode: "INSERT", desc: "change inside parens",
      change: [3, col(3, "line, right"), col(3, "+ 1", 3)] },
    { cursor: [6, 6], keys: ["v", "i", "p"], mode: "VISUAL", desc: "inner paragraph",
      sel: [[0, 0], [7, 0]] },
  ];

  const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  const TOKEN = /\b(pub|fn|let|match|impl|mut)\b|\b(Option|Some|None|usize|str|Range)\b|\b([a-z_][a-z0-9_]*)(?=\()|\b(\d+)\b/g;
  const paint = (s) => {
    let out = "", last = 0;
    for (const m of s.matchAll(TOKEN)) {
      out += esc(s.slice(last, m.index));
      const cls = m[1] ? "k" : m[2] ? "t" : m[3] ? "f" : "n";
      out += `<span class="${cls}">${esc(m[0])}</span>`;
      last = m.index + m[0].length;
    }
    return out + esc(s.slice(last));
  };

  function render(lines, { sel, cursor } = {}) {
    pre.innerHTML = lines.map((line, row) => {
      const no = `<span class="ln">${FIRST_LINE_NO + row}</span>`;
      if (sel && row >= sel[0][0] && row <= sel[1][0]) {
        const a = row === sel[0][0] ? sel[0][1] : 0;
        const b = row === sel[1][0] ? sel[1][1] + 1 : line.length;
        const mid = line.slice(a, b) || " ";
        return no + paint(line.slice(0, a)) + `<span class="sel">${paint(mid)}</span>` + paint(line.slice(b));
      }
      if (cursor && row === cursor[0]) {
        const c = cursor[1];
        const ch = line[c] ?? " ";
        return no + paint(line.slice(0, c)) + `<span class="bc">${esc(ch)}</span>` + paint(line.slice(c + 1));
      }
      return no + paint(line);
    }).join("\n");
  }

  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  function setMode(mode) {
    modeEl.textContent = mode;
    modeEl.className = "badge " + mode.toLowerCase();
  }

  async function run() {
    for (;;) {
      for (const step of STEPS) {
        setMode("NORMAL");
        keysEl.innerHTML = "";
        descEl.textContent = "";
        render(LINES, { cursor: step.cursor });
        await sleep(900);
        for (const k of step.keys) {
          keysEl.insertAdjacentHTML("beforeend", `<b>${esc(k)}</b>`);
          await sleep(260);
        }
        setMode(step.mode);
        descEl.textContent = step.desc;
        if (step.change) {
          const [row, a, b] = step.change;
          const lines = LINES.slice();
          lines[row] = lines[row].slice(0, a) + lines[row].slice(b);
          render(lines, { cursor: [row, a] });
        } else {
          render(LINES, { sel: step.sel });
        }
        await sleep(2000);
      }
    }
  }

  // Start only once the demo scrolls into view.
  const io = new IntersectionObserver((entries) => {
    if (entries.some((e) => e.isIntersecting)) { io.disconnect(); run(); }
  });
  io.observe(pre);
})();

// Detach / attach demo: the server keeps producing output while the window is closed; reopening
// shows everything, with what arrived while away marked.
(() => {
  const root = document.getElementById("detach");
  if (!root) return;
  const $ = (id) => document.getElementById(id);
  const screen = $("dt-screen"), toggle = $("dt-toggle"), status = $("dt-status");
  const linkLabel = $("dt-link-label"), clients = $("dt-clients"), agent = $("dt-agent");
  const tests = $("dt-tests"), changes = $("dt-changes"), uptime = $("dt-uptime");

  const SCRIPT = [
    ["● Update src/engine/object.rs  +2 -2", "editing object.rs"],
    ["● Update src/engine/edit.rs  +14 -9", "editing edit.rs"],
    ["● Run cargo test -p vim", "running tests"],
    ["  test result: ok. 128 passed", "turn running"],
    ["● Update src/lib.rs  +3 -1", "editing lib.rs"],
    ["● Done. 4 files changed.", "turn finished"],
    ["› also handle it( and at(", "turn running"],
    ["● Reading src/engine/object.rs", "reading object.rs"],
  ];
  const lines = [...screen.children].map((el) => ({ html: el.innerHTML, away: false }));
  let step = 0, minutes = 134, changeCount = 4, attached = true, auto = true, timer = null;

  const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;");
  const fmt = (l) => l.startsWith("●") ? `<span class="g">●</span>${esc(l.slice(1))}` : esc(l);

  function paint(newest) {
    screen.innerHTML = lines.slice(-8).map((l, i, arr) => {
      const cls = l.away ? "away" : (newest && i === arr.length - 1 ? "fresh" : "");
      return `<div class="${cls}">${l.html}</div>`;
    }).join("");
  }

  function tick() {
    const [line, state] = SCRIPT[step++ % SCRIPT.length];
    lines.push({ html: fmt(line), away: !attached });
    agent.textContent = state;
    if (line.includes("Update")) changes.textContent = `${++changeCount} changes`;
    tests.textContent = line.includes("passed") ? "128 passed" : "watching";
    if (step % 3 === 0) {
      minutes++;
      uptime.textContent = `up ${Math.floor(minutes / 60)}h ${minutes % 60}m`;
    }
    if (attached) paint(true);
  }

  function setState(next) {
    attached = next === "attached";
    root.dataset.state = next;
    toggle.textContent = attached ? "Close the window" : "Reopen Scry";
    linkLabel.textContent = attached ? "attached" : "detached";
    clients.textContent = attached ? "1 window" : "0 windows · still running";
    if (attached) {
      const away = lines.filter((l) => l.away).length;
      paint(false);
      status.textContent = away
        ? `Attached. ${away} line${away > 1 ? "s" : ""} arrived while the window was closed: same terminal, same screen.`
        : "Attached.";
      lines.forEach((l) => (l.away = false));
    } else {
      status.textContent = "Detached. The window is gone; the agent, terminals and unsaved edits are not.";
    }
  }

  toggle.addEventListener("click", () => {
    auto = false;
    setState(attached ? "detached" : "attached");
  });

  // Run while visible; play the detach/attach cycle on its own until someone clicks.
  let autoStep = 0;
  const io = new IntersectionObserver(([e]) => {
    clearInterval(timer);
    if (!e.isIntersecting) return;
    timer = setInterval(() => {
      tick();
      if (auto && ++autoStep % 4 === 0) setState(attached ? "detached" : "attached");
    }, 1500);
  }, { threshold: 0.3 });
  io.observe(root);
})();

// Hero side pane: Explorer / Source Control tabs.
(() => {
  const side = document.getElementById("side");
  if (!side) return;
  const tabs = document.querySelectorAll(".side-tabs button");
  tabs.forEach((tab) => tab.addEventListener("click", () => {
    side.dataset.view = tab.dataset.view;
    tabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
  }));
})();

// Hero tabs: an editor tab and a split tab (editor | claude terminal).
(() => {
  const panes = document.getElementById("panes");
  if (!panes) return;
  const tabs = [...document.querySelectorAll(".app-tablist .tab")];
  const editor = panes.querySelector(".ed-editor"), term = panes.querySelector(".ed-term");
  function select(tab) {
    const layout = tab.dataset.layout;
    panes.dataset.layout = layout;
    tabs.forEach((t) => {
      t.setAttribute("aria-selected", String(t === tab));
      t.tabIndex = t === tab ? 0 : -1;
    });
    editor.classList.toggle("focus", layout === "editor");
    term.classList.toggle("focus", layout === "split");
  }
  tabs.forEach((tab, i) => {
    tab.tabIndex = tab.getAttribute("aria-selected") === "true" ? 0 : -1;
    tab.addEventListener("click", () => select(tab));
    tab.addEventListener("keydown", (e) => {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
      const next = tabs[(i + (e.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
      select(next);
      next.focus();
    });
  });
})();
