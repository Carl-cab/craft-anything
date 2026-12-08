// Progressive enhancement only: every form works without this file, and the server makes
// repeated submissions harmless. This just shows that a submission is under way and stops a
// second tap from sending it again.
(function () {
  "use strict";
  document.addEventListener("submit", function (event) {
    var form = event.target;
    if (form.getAttribute("data-submitting") === "1") {
      event.preventDefault();
      return;
    }
    form.setAttribute("data-submitting", "1");
    form.setAttribute("aria-busy", "true");
    var button = event.submitter;
    if (button && button.getAttribute("data-busy")) {
      button.setAttribute("data-label", button.textContent);
      button.textContent = button.getAttribute("data-busy");
    }
    var live = document.getElementById("live");
    if (live) live.textContent = "Working…";
  });
  // A page restored from the back/forward cache must accept submissions again.
  window.addEventListener("pageshow", function () {
    document.querySelectorAll("form[data-submitting]").forEach(function (form) {
      form.removeAttribute("data-submitting");
      form.removeAttribute("aria-busy");
      form.querySelectorAll("[data-label]").forEach(function (b) {
        b.textContent = b.getAttribute("data-label");
        b.removeAttribute("data-label");
      });
    });
  });
})();
