// SPDX-License-Identifier: AGPL-3.0-only
// Runs before the first paint, so a dark page never flashes white. The page's module takes over later.
(function () {
  var mode = null, root = document.documentElement;
  try { mode = localStorage.getItem("lynerrum-mode"); } catch { /* private window */ }
  if (mode !== "light" && mode !== "dark") mode = matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  root.dataset.mode = mode;
  root.style.colorScheme = mode;
  root.dataset.js = "";
})();
