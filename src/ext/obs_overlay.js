(function () {
  "use strict";
  var q = new URLSearchParams(location.search);
  var modelo = q.get("modelo") === "barra" ? "barra" : "cartao";
  document.body.className = "m-" + modelo + (q.get("tema") === "claro" ? " claro" : "");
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
    np.className = on ? "on" + (d.state === "paused" ? " pausa" : "") : "";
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
