(function () {
  "use strict";
  var sent = new Set();

  function kindOfInitiator(t) {
    switch (t) {
      case "css":
      case "link":
        return "stylesheet";
      case "img":
        return "image";
      case "iframe":
        return "sub_frame";
      case "script":
        return "script";
      default:
        return "other";
    }
  }

  function collect() {
    var found = [];
    function add(url, kind) {
      if (url && !sent.has(url)) {
        sent.add(url);
        found.push([url, kind]);
      }
    }
    function scan(selector, attr, kind) {
      document.querySelectorAll(selector).forEach(function (el) {
        var u = el[attr];
        if (typeof u === "string") add(u, kind);
      });
    }
    scan("script[src]", "src", "script");
    scan("img[src]", "src", "image");
    scan("iframe[src]", "src", "sub_frame");
    scan("link[rel~=stylesheet][href]", "href", "stylesheet");
    performance.getEntriesByType("resource").forEach(function (e) {
      add(e.name, kindOfInitiator(e.initiatorType));
    });
    return found;
  }

  function report() {
    try {
      var items = collect();
      if (items.length === 0) return;
      var w = window.webkit;
      if (w && w.messageHandlers && w.messageHandlers.safnetResources) {
        w.messageHandlers.safnetResources.postMessage(
          JSON.stringify({ page: location.href, items: items })
        );
      }
    } catch (e) {}
  }

  if (window.top !== window) return;
  report();
  window.addEventListener("load", function () {
    setTimeout(report, 2000);
  });
})();
