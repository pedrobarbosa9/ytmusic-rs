(function () {
  "use strict";
  var q = new URLSearchParams(location.search);
  var modelo = q.get("modelo") === "barra" ? "barra" : "cartao";
  var claro = q.get("tema") === "claro";
  document.body.className = "m-" + modelo + (claro ? " claro" : "");
  // v2.0: &autohide=N some depois de N s pausado (volta com fade ao tocar);
  // &cores=capa usa fundo/destaque da capa (cores já com contraste, vindas do app).
  var hideAfter = Math.min(600, Math.max(0, parseInt(q.get("autohide"), 10) || 0));
  var coverColors = q.get("cores") === "capa";
  var pausedSince = 0;
  var hexOk = /^#[0-9a-f]{6}$/i;
  function alpha(hex, a) {
    var n = parseInt(hex.slice(1), 16);
    return "rgba(" + (n >> 16) + "," + ((n >> 8) & 255) + "," + (n & 255) + "," + a + ")";
  }
  function paint(d) {
    var s = document.body.style;
    var c = coverColors && d && d.colors && d.colors[claro ? "light" : "dark"];
    if (c && hexOk.test(c.bg)) { s.setProperty("--bg", alpha(c.bg, claro ? 0.9 : 0.86)); } else { s.removeProperty("--bg"); }
    if (c && hexOk.test(c.accent || "")) {
      s.setProperty("--accent", c.accent);
      s.setProperty("--pill", alpha(c.accent, 0.22));
    } else {
      s.removeProperty("--accent");
      s.removeProperty("--pill");
    }
  }
  function $(id) { return document.getElementById(id); }
  var np = $("np"), cover = $("cover"), title = $("title"), artist = $("artist"), req = $("req");
  var bar = $("bar"), cur = $("cur"), tot = $("tot");
  var st = null, at = 0, lastId = null;
  function fmt(s) {
    s = Math.max(0, Math.floor(s));
    var h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60;
    var mm = h > 0 ? (m < 10 ? "0" : "") + m : String(m);
    return (h > 0 ? h + ":" : "") + mm + ":" + (x < 10 ? "0" : "") + x;
  }
  function apply(d) {
    var on = d && d.state && d.state !== "stopped" && d.title;
    if (on && d.state === "paused") { if (!pausedSince) { pausedSince = Date.now(); } } else { pausedSince = 0; }
    var hidden = on && hideAfter > 0 && pausedSince > 0 && Date.now() - pausedSince >= hideAfter * 1000;
    np.className = on && !hidden ? "on" + (d.state === "paused" ? " pausa" : "") : "";
    paint(on ? d : null);
    if (!on) { st = null; lastId = null; return; }
    st = d;
    at = Date.now();
    if (d.video_id !== lastId) {
      lastId = d.video_id;
      title.textContent = d.title || "";
      artist.textContent = d.artist || "";
      req.textContent = d.requested_by ? "Pedido por " + d.requested_by : "";
      cover.className = "";
      cover.src = "/cover.jpg?v=" + encodeURIComponent(d.video_id || "");
      np.classList.add("troca");
      setTimeout(function () { np.classList.remove("troca"); }, 600);
    }
  }
  cover.onerror = function () { cover.className = "sem"; };
  function tick() {
    if (st && st.duration > 0) {
      var p = st.position + (st.state === "playing" ? (Date.now() - at) / 1000 : 0);
      p = Math.min(Math.max(p, 0), st.duration);
      bar.style.transform = "scaleX(" + (p / st.duration).toFixed(4) + ")";
      cur.textContent = fmt(p);
      tot.textContent = fmt(st.duration);
    } else {
      bar.style.transform = "scaleX(0)";
      cur.textContent = "";
      tot.textContent = "";
    }
    requestAnimationFrame(tick);
  }
  function poll() {
    fetch("/status.json", { cache: "no-store" })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(apply, function () { apply(null); })
      .then(function () { setTimeout(poll, 1000); });
  }
  requestAnimationFrame(tick);
  poll();
})();
