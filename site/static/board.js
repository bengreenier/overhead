// The landing page's live board: a scripted demo of overhead's canvas.
// One loop: the glance (who's working, who needs you), ⌘J flies to the
// branch that needs you, a reply goes in, it runs and finishes, the camera
// pulls back and a new fork grows. The camera is the SVG viewBox; like the
// app, far out shows dots and words, close in shows the card.
(function () {
  "use strict";
  var svg = document.getElementById("board");
  if (!svg) return;
  var NS = "http://www.w3.org/2000/svg";
  var keycap = document.getElementById("keycap");
  var needsN = document.getElementById("wb-needs-n");
  var meta = document.getElementById("wb-meta");
  var aim = document.getElementById("cmp-aim");
  var input = document.getElementById("cmp-input");

  function el(tag, attrs, parent, text) {
    var n = document.createElementNS(NS, tag);
    for (var k in attrs) n.setAttribute(k, attrs[k]);
    if (text != null) n.textContent = text;
    (parent || svg).appendChild(n);
    return n;
  }

  // --- the scene, in world units (the viewBox at fit is 1200 × 720) ------
  var FIT = { x: 0, y: 0, w: 1200, h: 720 };
  var FULL = FIT;
  // On a phone the whole swarm is a thumbnail: frame one session's tree.
  var NARROW = { x: 60, y: 96, w: 600, h: 360 };
  var area = el("g");
  el("rect", { x: 40, y: 34, width: 1120, height: 652, rx: 18, class: "b-area" }, area);
  el("text", { x: 540, y: 84, "text-anchor": "end", class: "b-area-name" }, area, "auth-rewrite");
  el("rect", { x: 556, y: 60, width: 122, height: 34, rx: 17, class: "b-chip" }, area);
  el("text", { x: 617, y: 83, "text-anchor": "middle", class: "b-chip-t" }, area, "ship by Q3");

  var far = el("g"); // overview layer: lines, dots, words
  var edges = el("g", {}, far);
  var lin = el("path", { d: "M 320 190 L 640 190", class: "b-lineage" }, edges);
  el("text", { x: 480, y: 180, "text-anchor": "middle", class: "b-lineage-t" }, edges, "started →");

  function title(x, y, text, cls) {
    var g = el("g", {}, far);
    var w = text.length * 12.6;
    el("circle", { cx: x - w / 2 - 14, cy: y - 8, r: 6.5, class: cls || "s-done" }, g);
    el("text", { x: x + 4, y: y, "text-anchor": "middle", class: "b-title" }, g, text);
    return g;
  }
  title(320, 140, "Design token refresh");
  title(640, 140, "Review auth/tokens");
  title(960, 140, "Migrate stored sessions");

  var nodes = {};
  function node(id, x, y, name, state, word, parent) {
    if (parent) {
      var p = nodes[parent];
      el("path", { d: "M " + p.x + " " + p.y + " L " + x + " " + y, class: "b-edge" }, edges);
    }
    var g = el("g", {}, far);
    var ring = el("circle", { cx: x, cy: y, r: 11, class: "b-ring", opacity: 0 }, g);
    var dot = el("circle", { cx: x, cy: y, r: 6, class: "s-" + state }, g);
    var n = name ? el("text", { x: x, y: y + 34, "text-anchor": "middle", class: "b-name" }, g, name) : null;
    var w = el("text", { x: x, y: name ? y + 58 : y + 34, "text-anchor": "middle", class: "b-word s-" + state }, g, word);
    nodes[id] = { x: x, y: y, g: g, dot: dot, ring: ring, word: w, name: n };
    return nodes[id];
  }
  node("d", 320, 190, "auth/tokens", "done", "done");
  node("a", 175, 330, "Proposal A", "done", "done", "d");
  node("b", 320, 330, "Proposal B", "running", "running", "d");
  node("c", 465, 330, "Proposal C", "waiting", "needs input", "d");
  node("r", 640, 190, null, "done", "idle");
  node("m", 960, 190, "auth/migration", "done", "done");
  node("o", 870, 330, "Online backfill", "done", "done", "m");
  node("f", 1060, 330, "Force re-login", "done", "done", "m");
  node("i", 760, 480, "Batch by id", "done", "done", "o");
  node("k", 975, 480, "Batch by created_at", "failed", "failed", "o");

  // The fork that grows at the end of the loop.
  var forkLine = el("path", { d: "M 465 330 L 465 470", class: "b-edge", "stroke-dasharray": "140", "stroke-dashoffset": "140" }, edges);
  var fork = el("g", { opacity: 0 }, far);
  el("circle", { cx: 465, cy: 470, r: 6, class: "s-running" }, fork);
  el("text", { x: 465, y: 504, "text-anchor": "middle", class: "b-name" }, fork, "Proposal C2");
  el("text", { x: 465, y: 528, "text-anchor": "middle", class: "b-word s-running" }, fork, "running");

  // The card for Proposal C, shown close in.
  var CARD = { x: 325, y: 282, w: 280, h: 196 };
  var card = el("g", { opacity: 0 });
  var cardBox = el("rect", { x: CARD.x, y: CARD.y, width: CARD.w, height: CARD.h, rx: 10, class: "b-card waiting" }, card);
  var head = el("rect", { x: CARD.x + 1.2, y: CARD.y + 1.2, width: CARD.w - 2.4, height: 30, rx: 9, class: "b-card-head" }, card);
  var cardDot = el("circle", { cx: CARD.x + 14, cy: CARD.y + 16, r: 3.6, class: "s-waiting" }, card);
  el("text", { x: CARD.x + 24, y: CARD.y + 20.5, class: "b-card-title", "font-size": 11.5 }, card, "Proposal C · sliding sessions");
  var pill = el("rect", { x: CARD.x + CARD.w - 74, y: CARD.y + 8, width: 64, height: 16, rx: 4, class: "b-pill" }, card);
  var pillT = el("text", { x: CARD.x + CARD.w - 42, y: CARD.y + 19.5, "text-anchor": "middle", class: "b-pill-t s-waiting" }, card, "needs input");
  var L = CARD.x + 14;
  el("text", { x: L, y: CARD.y + 52, class: "b-card-faint", "font-size": 10.5 }, card, "Server extends expiry on each request;");
  el("text", { x: L, y: CARD.y + 66, class: "b-card-faint", "font-size": 10.5 }, card, "no client refresh.");
  el("text", { x: L, y: CARD.y + 88, class: "b-card-text", "font-size": 10.5 }, card, "Needs backend changes. Waiting on a");
  el("text", { x: L, y: CARD.y + 102, class: "b-card-text", "font-size": 10.5 }, card, "human: is the API team in scope?");
  var reply = el("g", { opacity: 0 }, card);
  el("rect", { x: L - 4, y: CARD.y + 112, width: CARD.w - 20, height: 22, rx: 5, class: "b-user" }, reply);
  el("text", { x: L + 2, y: CARD.y + 127, class: "b-card-text", "font-size": 10.5 }, reply, "Yes, they're in scope. Go ahead.");
  var tool = el("text", { x: L, y: CARD.y + 152, class: "b-card-mono", "font-size": 9.5, opacity: 0 }, card, "");
  var result = el("text", { x: L, y: CARD.y + 174, class: "b-card-text", "font-size": 10.5, opacity: 0 }, card, "");

  // --- the script -------------------------------------------------------
  var C = nodes.c;
  var ZOOM = { x: 465 - 290, y: 380 - 174, w: 580, h: 348 };
  var REPLY = "Yes, they're in scope. Go ahead.";
  var TOOL = "$ edit src/auth/session.rs (+24 −6)";
  var RESULT = "Sliding expiry is in; tests pass.";
  var LOOP = 15000;

  function ease(t) { return t < 0 ? 0 : t > 1 ? 1 : t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2; }
  function span(t, a, b) { return ease((t - a) / (b - a)); }
  function lerp(a, b, k) { return a + (b - a) * k; }
  function fitNow() {
    FIT = svg.getBoundingClientRect().width < 560 ? NARROW : FULL;
  }
  fitNow();
  window.addEventListener("resize", fitNow);
  function cam(k) {
    return [lerp(FIT.x, ZOOM.x, k), lerp(FIT.y, ZOOM.y, k), lerp(FIT.w, ZOOM.w, k), lerp(FIT.h, ZOOM.h, k)].join(" ");
  }
  function setState(n, state, word) {
    n.dot.setAttribute("class", "s-" + state);
    n.word.setAttribute("class", "b-word s-" + state);
    n.word.textContent = word;
  }
  function typed(s, t, a, b) { return s.slice(0, Math.round(s.length * Math.max(0, Math.min(1, (t - a) / (b - a))))); }
  var lastInput = null;
  function composer(mode, text, ph) {
    var key = mode + "|" + text + "|" + ph;
    if (key === lastInput) return;
    lastInput = key;
    input.classList.toggle("focused", mode !== "idle");
    input.textContent = "";
    if (text) {
      input.appendChild(document.createTextNode(text));
    } else {
      var p = document.createElement("span");
      p.className = "cmp-ph";
      p.textContent = ph;
      input.appendChild(p);
    }
    if (mode === "typing") {
      var c = document.createElement("span");
      c.className = "cmp-caret";
      input.appendChild(c);
    }
  }

  function frame(t) {
    // Camera: in at 3.0–4.3s, out at 9.0–10.3s.
    var k = span(t, 3000, 4300) * (1 - span(t, 9000, 10300));
    svg.setAttribute("viewBox", cam(k));
    var close = Math.max(0, Math.min(1, (k - 0.55) / 0.35));
    far.setAttribute("opacity", 1 - close * 0.9);
    card.setAttribute("opacity", close);

    // The glance: B works, C needs you (its ring breathes).
    var breathe = 0.35 + 0.35 * Math.sin(t / 380);
    var waiting = t < 6100;
    C.ring.setAttribute("opacity", waiting ? breathe : 0);
    C.ring.setAttribute("r", 10 + 2 * Math.sin(t / 380));
    nodes.b.dot.setAttribute("r", 6 + 0.8 * Math.sin(t / 220));

    keycap.classList.toggle("on", t > 2500 && t < 6100);

    if (t < 3000) {
      aim.textContent = "Nothing selected";
      composer("idle", "", "Pick a branch on the canvas to reply to it");
    } else if (t < 6100) {
      aim.textContent = "Design token refresh › Proposal C · sliding sessions · needs input";
      var s = typed(REPLY, t, 4500, 6000);
      composer("typing", s, "Answer the question…");
    } else {
      aim.textContent = "Design token refresh › Proposal C · sliding sessions · " + (t < 8400 ? "running" : "done");
      composer("idle", "", "Reply…");
    }

    // C's state through the reply.
    if (t < 6100) {
      setState(C, "waiting", "needs input");
      cardBox.setAttribute("class", "b-card waiting");
      head.setAttribute("opacity", 1);
      cardDot.setAttribute("class", "s-waiting");
      pill.setAttribute("opacity", 1);
      pillT.setAttribute("class", "b-pill-t s-waiting");
      pillT.textContent = "needs input";
      needsN.textContent = "2 need input";
      meta.textContent = "6 sessions · 2 live · $3.46";
    } else if (t < 8400) {
      setState(C, "running", "running");
      cardBox.setAttribute("class", "b-card running");
      head.setAttribute("opacity", 0);
      cardDot.setAttribute("class", "s-running");
      pill.setAttribute("opacity", 0);
      pillT.setAttribute("class", "b-pill-t s-running");
      pillT.textContent = "running";
      needsN.textContent = "1 needs input";
      meta.textContent = "6 sessions · 3 live · $3.49";
    } else {
      setState(C, "done", "done");
      cardBox.setAttribute("class", "b-card");
      head.setAttribute("opacity", 0);
      pill.setAttribute("opacity", 0);
      cardDot.setAttribute("class", "s-done");
      pillT.setAttribute("class", "b-pill-t s-done");
      pillT.textContent = "done · just now";
      needsN.textContent = "1 needs input";
      meta.textContent = t < 10400 ? "6 sessions · 2 live · $3.52" : "6 sessions · 3 live · $3.52";
    }
    reply.setAttribute("opacity", t > 6100 ? 1 : 0);
    tool.textContent = typed(TOOL, t, 6600, 7400);
    tool.setAttribute("opacity", t > 6600 ? 1 : 0);
    result.textContent = typed(RESULT, t, 7600, 8300);
    result.setAttribute("opacity", t > 7600 ? 1 : 0);

    // The fork grows from C once the camera is back out.
    var g = span(t, 10400, 11400);
    forkLine.setAttribute("stroke-dashoffset", 140 * (1 - g));
    fork.setAttribute("opacity", span(t, 11000, 11500));

    // Fade the whole board out and back in to restart.
    svg.style.opacity = 1 - span(t, LOOP - 500, LOOP);
  }

  // #board=6500 holds the board at that moment (for checking each beat).
  var hold = /board=(\d+)/.exec(location.hash);
  if (hold) {
    frame(+hold[1]);
    return;
  }

  var reduce = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduce) {
    frame(1200); // the glance, still
    return;
  }

  var start = null, raf = null, visible = true;
  function tick(now) {
    if (start === null) start = now;
    frame((now - start) % LOOP);
    raf = visible && !document.hidden ? requestAnimationFrame(tick) : null;
  }
  function resume() {
    if (raf === null && visible && !document.hidden) {
      start = null;
      raf = requestAnimationFrame(tick);
    }
  }
  if ("IntersectionObserver" in window) {
    new IntersectionObserver(function (entries) {
      visible = entries[0].isIntersecting;
      resume();
    }).observe(svg);
  }
  document.addEventListener("visibilitychange", resume);
  frame(0);
  resume();
})();
