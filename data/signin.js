(function () {
  "use strict";
  document.addEventListener(
    "submit",
    function (event) {
      try {
        var form = event.target;
        if (!form || !form.querySelectorAll) return;
        var fields = form.querySelectorAll("input[type=password]");
        var filled = Array.prototype.some.call(fields, function (f) {
          return f.value !== "";
        });
        if (!filled) return;
        var w = window.webkit;
        if (w && w.messageHandlers && w.messageHandlers.safnetSignin) {
          w.messageHandlers.safnetSignin.postMessage(
            JSON.stringify({ host: location.hostname })
          );
        }
      } catch (e) {}
    },
    true
  );
})();
