(function () {
  "use strict";
  // A sign-in is a password form the person submitted themselves: a trusted
  // submit, right after their own input, with a password field they can see.
  var lastInput = 0;
  function input(event) {
    if (event.isTrusted) lastInput = Date.now();
  }
  ["keydown", "pointerdown", "click"].forEach(function (type) {
    document.addEventListener(type, input, true);
  });
  function userActive() {
    var ua = navigator.userActivation;
    if (ua && ua.isActive) return true;
    return Date.now() - lastInput < 5000;
  }
  function visible(f) {
    if (f.offsetWidth <= 0 || f.offsetHeight <= 0) return false;
    if (f.getClientRects().length === 0) return false;
    var style = getComputedStyle(f);
    return style.visibility !== "hidden" && parseFloat(style.opacity) > 0;
  }
  document.addEventListener(
    "submit",
    function (event) {
      try {
        if (!event.isTrusted || !userActive()) return;
        var form = event.target;
        if (!form || !form.querySelectorAll) return;
        var fields = form.querySelectorAll("input[type=password]");
        var filled = Array.prototype.some.call(fields, function (f) {
          return f.value !== "" && visible(f);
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
