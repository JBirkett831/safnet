(function () {
  "use strict";
  if (window.top !== window) return;
  var last = window.scrollY;
  var at = 0;

  window.addEventListener(
    "scroll",
    function () {
      var now = Date.now();
      if (now - at < 100) return;
      at = now;
      var y = window.scrollY;
      var way = y > last ? "down" : y < last ? "up" : null;
      last = y;
      if (!way) return;
      try {
        var w = window.webkit;
        if (w && w.messageHandlers && w.messageHandlers.safnetScroll) {
          w.messageHandlers.safnetScroll.postMessage(way);
        }
      } catch (e) {}
    },
    { passive: true }
  );
})();
